//! Authenticated Unix-socket server.
//!
//! Conventions the clients (s1-09) rely on:
//!
//! - The first frame is a bare `Hello`; the reply is `HelloOk`. Wrong token or version
//!   gets an error, then the daemon closes the connection.
//! - Errors that cannot be tied to a request (bad hello, bad frame) are a `Response` with
//!   `id` 0 and an `error`, followed by a close, so clients must number requests from 1.
//! - Results: `session.create`, `session.get`, `session.stop` return the `SessionInfo`;
//!   `session.list` returns `{"sessions": [SessionInfo]}`; `terminal.subscribe` returns
//!   `{"replay_from", "next_seq"}`; every other request returns `{}`.
//! - Responses carry the request's `id` and are matched by it. A `terminal.write` is
//!   answered once its bytes reached the PTY: one session's writes are answered in
//!   order, but later requests are not held behind a write the child has not read.
//! - After `events.subscribe` the connection receives `session.updated` for every state
//!   change and `session.exited` when a process ends.
//! - After `terminal.subscribe` the connection receives kind-1 frames: the retained output
//!   first (starting at `replay_from`), then live output, `seq` being the byte offset of
//!   each frame's first byte. A subscriber that falls behind gets `terminal.lagged` and
//!   must subscribe again. With `flow: true` the retained output is also paced by the
//!   256 KiB window: each piece waits until `terminal.ack` covers it.
//! - One writer task per connection puts responses, events, and output frames on the
//!   socket, so frames never interleave.

use crate::auth::{Caller, Token};
use crate::net;
use crate::paths::Paths;
use crate::pty::{PtyError, PtyProcess, Snapshot, StreamItem, FLOW_WINDOW};
use crate::session::{CreateSpec, SessionError, SessionManager};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bots::capability::{BotCaller, CallerScope};
use bots::service::{
    BotService, DispatchOutcome, WorkerFollowUp, WorkerStart, WorkerWhat, WorkerWho,
};
use protocol::bot::{Author, BotCreate, BotUpdate};
use protocol::frame::{self, Frame, FrameError, FrameKind, MAX_FRAME_PAYLOAD, PAINT_SEQ};
use protocol::message::{
    ErrorCode, Event, Hello, HelloOk, ProtoError, Request, Response, ResponseOutcome,
};
use protocol::session::{SessionId, SessionInfo, SessionState};
use protocol::team::{TeamDispatchOutcome, TeamTarget, TeamWorkerAction, TeamWorkerStartInput};
use protocol::PROTOCOL_VERSION;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{debug, warn};

/// Encoded frames waiting for a connection's writer task.
const OUTGOING_QUEUE: usize = 64;
/// Queued writes per session; a child that stops reading must not grow memory without bound.
const INPUT_QUEUE: usize = 256;
/// Retained output goes out in frames of at most this many bytes.
const SNAPSHOT_PIECE: usize = 64 * 1024;
/// How long a new connection has to send its hello before it is closed, so a
/// client that connects and says nothing does not hold a socket for good.
const HELLO_TIMEOUT: Duration = Duration::from_secs(3);

struct State {
    token: Token,
    started: Instant,
    sessions: Arc<SessionManager>,
    /// The bot service, or `None` when `bot.db` could not be opened.
    bots: Option<Arc<BotService>>,
    shutdown: mpsc::UnboundedSender<()>,
}

/// Bind the daemon's transport (`daemon.sock` on Unix, its named pipe on
/// Windows). The caller must hold the instance lock, which proves no live
/// daemon owns the old endpoint.
pub fn bind(paths: &Paths) -> io::Result<net::Listener> {
    net::Listener::bind(paths)
}

/// Accept clients until `shutdown` completes. Open connections are dropped on return;
/// the sessions keep running until the caller shuts the manager down.
pub async fn serve(
    mut listener: net::Listener,
    token: Token,
    sessions: Arc<SessionManager>,
    bots: Option<Arc<BotService>>,
    shutdown_tx: mpsc::UnboundedSender<()>,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    let state = Arc::new(State {
        token,
        started: Instant::now(),
        sessions,
        bots,
        shutdown: shutdown_tx,
    });
    let mut connections = JoinSet::new();
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            () = &mut shutdown => return Ok(()),
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    connections.spawn(handle(stream, Arc::clone(&state)));
                }
                Err(error) => {
                    warn!("could not accept a connection: {error}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn handle(stream: net::Stream, state: Arc<State>) {
    if let Err(error) = connection(stream, &state).await {
        match error.kind() {
            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => {
                debug!("client went away: {error}");
            }
            _ => warn!("connection failed: {error}"),
        }
    }
}

async fn connection(mut stream: net::Stream, state: &State) -> io::Result<()> {
    let first = match tokio::time::timeout(HELLO_TIMEOUT, next_control(&mut stream)).await {
        Ok(first) => first?,
        Err(_) => {
            let message = format!("no hello within {} s", HELLO_TIMEOUT.as_secs());
            let reply = error_response(0, ErrorCode::Malformed, message);
            return send_final(&mut stream, Some(reply)).await;
        }
    };
    let payload = match first {
        Next::Payload(payload) => payload,
        Next::Finished(reply) => return send_final(&mut stream, reply).await,
    };
    let hello = match serde_json::from_slice::<Hello>(&payload) {
        Ok(hello) => hello,
        Err(error) => {
            let message = format!("the first frame must be a hello: {error}");
            let reply = error_response(0, ErrorCode::Malformed, message);
            return send_final(&mut stream, Some(reply)).await;
        }
    };
    let caller = if state.token.verify(&hello.token) {
        Caller::Owner
    } else if let Some(caller) = state
        .bots
        .as_ref()
        .and_then(|bots| bots.authenticate(&hello.token))
    {
        Caller::Bot(caller)
    } else {
        let reply = error_response(0, ErrorCode::AuthFailed, "wrong token");
        return send_final(&mut stream, Some(reply)).await;
    };
    if hello.protocol_version != PROTOCOL_VERSION {
        let message = format!(
            "protocol version {} is not supported; this daemon speaks {PROTOCOL_VERSION}",
            hello.protocol_version
        );
        let reply = error_response(0, ErrorCode::VersionUnsupported, message);
        return send_final(&mut stream, Some(reply)).await;
    }
    let hello_ok = HelloOk {
        daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    stream.write_all(&encode_control(&hello_ok)?).await?;

    let (mut reader, writer) = tokio::io::split(stream);
    let (outgoing, queued) = mpsc::channel(OUTGOING_QUEUE);
    let writer = tokio::spawn(write_frames(writer, queued));
    let mut client = Client {
        state,
        caller,
        bot_token: hello.token.clone(),
        outgoing,
        events: None,
        bot_events: None,
        terminals: HashMap::new(),
        writers: HashMap::new(),
    };
    let served = client.serve(&mut reader).await;
    // Stop the subscription tasks and drop our sender so the writer flushes what is
    // queued (including a final error) and ends.
    drop(client);
    let written = writer.await.map_err(io::Error::other)?;
    if matches!(&served, Ok(true)) {
        let _ = state.shutdown.send(());
    }
    served.map(|_| ()).and(written)
}

/// One authenticated connection: its outgoing queue and its subscriptions.
struct Client<'a> {
    state: &'a State,
    caller: Caller,
    /// The hello token, re-checked on every request of a bot connection.
    bot_token: String,
    outgoing: mpsc::Sender<Vec<u8>>,
    events: Option<JoinHandle<()>>,
    /// Bot events, subscribed only when `events.subscribe` asked for `"bots"`.
    bot_events: Option<JoinHandle<()>>,
    terminals: HashMap<SessionId, JoinHandle<()>>,
    /// Each session's input queue. A session's writes go out in order on its
    /// own task, so input a child does not read never holds up the requests
    /// behind it on this connection.
    writers: HashMap<SessionId, InputWriter>,
}

/// The queue of `(request id, bytes)` one session's writer task answers.
struct InputWriter {
    queue: mpsc::Sender<(u64, Vec<u8>)>,
    task: JoinHandle<()>,
}

impl Drop for Client<'_> {
    /// A disconnect ends the subscriptions and never touches a session.
    fn drop(&mut self) {
        let writers = self.writers.values().map(|writer| &writer.task);
        for task in self
            .events
            .iter()
            .chain(self.bot_events.iter())
            .chain(self.terminals.values())
            .chain(writers)
        {
            task.abort();
        }
    }
}

/// A `terminal.subscribe` whose output has not started streaming yet.
struct Output {
    session_id: SessionId,
    snapshot: Snapshot,
    /// A paint subscription only: the first paint, sent before anything else
    /// as frames marked `PAINT_SEQ`.
    paint: Vec<u8>,
    receiver: mpsc::Receiver<StreamItem>,
    /// Flow subscriptions only: the session's acknowledged offset, watched so
    /// replay pieces wait for credit.
    credit: Option<watch::Receiver<u64>>,
}

impl Client<'_> {
    async fn serve(&mut self, reader: &mut (impl AsyncRead + Unpin)) -> io::Result<bool> {
        loop {
            match next_control(reader).await? {
                Next::Payload(payload) => {
                    if self.handle(&payload).await? {
                        return Ok(true);
                    }
                }
                Next::Finished(reply) => {
                    if let Some(reply) = reply {
                        self.send(&reply).await?;
                    }
                    return Ok(false);
                }
            }
        }
    }

    async fn handle(&mut self, payload: &[u8]) -> io::Result<bool> {
        let value = match serde_json::from_slice::<Value>(payload) {
            Ok(value) => value,
            Err(error) => {
                let message = format!("invalid JSON: {error}");
                self.send(&error_response(0, ErrorCode::Malformed, message))
                    .await?;
                return Ok(false);
            }
        };
        let id = value.get("id").and_then(Value::as_u64).unwrap_or(0);
        let request = match serde_json::from_value::<Request>(value) {
            Ok(request) => request,
            Err(error) => {
                let message = format!("invalid request: {error}");
                self.send(&error_response(id, ErrorCode::Malformed, message))
                    .await?;
                return Ok(false);
            }
        };
        if !self.caller.is_owner() {
            // A capability can expire or be revoked while the connection is held.
            let fresh = self
                .state
                .bots
                .as_ref()
                .and_then(|bots| bots.authenticate(&self.bot_token));
            let Some(caller) = fresh else {
                self.send(&error_response(
                    id,
                    ErrorCode::AuthFailed,
                    "the bot capability is no longer valid",
                ))
                .await?;
                return Ok(false);
            };
            self.caller = Caller::Bot(caller);
        }
        if let Caller::Bot(caller) = &self.caller {
            let refusal = if !scope_allows(&caller.scope, &request) {
                Some("the bot capability cannot send this request")
            } else {
                match request_bot_id(&request) {
                    Some(bot_id) if !bot_id.is_empty() && bot_id != caller.bot_id => {
                        Some("the capability belongs to another bot")
                    }
                    _ => None,
                }
            };
            if let Some(message) = refusal {
                self.send(&error_response(id, ErrorCode::InvalidArgument, message))
                    .await?;
                return Ok(false);
            }
        }

        let (outcome, output, shutdown) = self.dispatch(request).await;
        // `None`: a queued write, answered by its session's writer task.
        if let Some(outcome) = outcome {
            let outcome = match outcome {
                Ok(result) => ResponseOutcome::Result { result },
                Err(error) => ResponseOutcome::Error { error },
            };
            send_queued(&self.outgoing, response_frame(id, outcome)).await?;
        }
        // The response goes first: the client learns `next_seq` before any frame arrives.
        if let Some(output) = output {
            let session_id = output.session_id;
            let task = tokio::spawn(stream_output(self.outgoing.clone(), output));
            self.terminals.insert(session_id, task);
        }
        Ok(shutdown)
    }

    async fn dispatch(
        &mut self,
        request: Request,
    ) -> (Option<Result<Value, ProtoError>>, Option<Output>, bool) {
        let sessions = &self.state.sessions;
        let shutdown = matches!(&request, Request::SystemShutdown { .. });
        let author = if self.caller.is_owner() {
            Author::Owner
        } else {
            Author::Bot
        };
        let outcome = match request {
            Request::SystemShutdown { .. } => Ok(json!({})),
            Request::SystemHealth { .. } => Ok(json!({
                "status": "ok",
                "uptime_seconds": self.state.started.elapsed().as_secs(),
            })),
            Request::SystemVersion { .. } => Ok(json!({
                "daemon_version": env!("CARGO_PKG_VERSION"),
                "protocol_version": PROTOCOL_VERSION,
            })),
            Request::EventsSubscribe { features, .. } => {
                self.subscribe_events(&features);
                Ok(json!({}))
            }
            Request::BotList { .. } => self.bots().and_then(|bots| {
                bots.list()
                    .map(|bots| json!({ "bots": bots }))
                    .map_err(Into::into)
            }),
            Request::BotCreate {
                name,
                purpose,
                agent,
                extra_args,
                permission_mode,
                model,
                effort,
                ..
            } => self.bots().and_then(|bots| {
                bots.create(BotCreate {
                    name,
                    purpose,
                    agent,
                    extra_args,
                    permission_mode,
                    model,
                    effort,
                })
                .map(|bot| json!(bot))
                .map_err(Into::into)
            }),
            Request::BotUpdate {
                bot_id,
                name,
                purpose,
                agent,
                extra_args,
                permission_mode,
                paused,
                model,
                effort,
                ..
            } => self.bots().and_then(|bots| {
                bots.update(BotUpdate {
                    bot_id,
                    name,
                    purpose,
                    agent,
                    extra_args,
                    permission_mode,
                    paused,
                    model,
                    effort,
                })
                .map(|bot| json!(bot))
                .map_err(Into::into)
            }),
            Request::BotAgentOptions { id, agent, refresh } => match self.bots() {
                Ok(bots) => {
                    // A probe can run for a minute. Keep processing other owner requests.
                    let outgoing = self.outgoing.clone();
                    tokio::spawn(async move {
                        let outcome = match bots.agent_options(agent, refresh).await {
                            Ok(options) => ResponseOutcome::Result {
                                result: json!(options),
                            },
                            Err(error) => ResponseOutcome::Error {
                                error: error.into(),
                            },
                        };
                        let _ = send_queued(&outgoing, response_frame(id, outcome)).await;
                    });
                    return (None, None, false);
                }
                Err(error) => Err(error),
            },
            Request::BotDelete {
                id,
                bot_id,
                delete_home,
            } => match self.bots() {
                Ok(bots) => {
                    spawn_reply(self.outgoing.clone(), id, async move {
                        bots.delete(&bot_id, delete_home)
                            .await
                            .map(|()| json!({}))
                            .map_err(Into::into)
                    });
                    return (None, None, false);
                }
                Err(error) => Err(error),
            },
            Request::BotChatOpen { bot_id, .. } => self.bots().and_then(|bots| {
                bots.chat_open(&bot_id)
                    .map(|chat| json!(chat))
                    .map_err(Into::into)
            }),
            Request::BotProjectRunStart { id, input } => match self.bots() {
                Ok(bots) => {
                    let outgoing = self.outgoing.clone();
                    tokio::spawn(async move {
                        let outcome = match bots.start_project_run(input).await {
                            Ok(run) => ResponseOutcome::Result { result: json!(run) },
                            Err(error) => ResponseOutcome::Error {
                                error: error.into(),
                            },
                        };
                        let _ = send_queued(&outgoing, response_frame(id, outcome)).await;
                    });
                    return (None, None, false);
                }
                Err(error) => Err(error),
            },
            Request::BotProjectRunList { bot_id, .. } => self.bots().and_then(|bots| {
                bots.project_runs(&bot_id)
                    .map(|runs| json!({ "runs": runs }))
                    .map_err(Into::into)
            }),
            Request::BotProjectRunOpen { bot_id, run_id, .. } => self.bots().and_then(|bots| {
                bots.project_run(&bot_id, &run_id)
                    .map(|detail| json!(detail))
                    .map_err(Into::into)
            }),
            Request::BotTeamRunStart { id, input } => match self.bots() {
                Ok(bots) => {
                    spawn_reply(self.outgoing.clone(), id, async move {
                        bots.start_team_run(input)
                            .await
                            .map(|run| json!(run))
                            .map_err(Into::into)
                    });
                    return (None, None, false);
                }
                Err(error) => Err(error),
            },
            Request::BotTeamRunList { before, .. } => self
                .bots()
                .and_then(|bots| bots.team_runs(before).map_err(Into::into)),
            Request::BotTeamRunOpen {
                run_id,
                attempt_id,
                before_seq,
                check_index,
                diff,
                ..
            } => self.bots().and_then(|bots| {
                bots.team_run(
                    &run_id,
                    attempt_id.as_deref(),
                    before_seq,
                    check_index,
                    diff,
                )
                .map_err(Into::into)
            }),
            Request::BotTeamRunAct {
                id,
                request_id,
                run_id,
                revision,
                action,
            } => match self.bots() {
                Ok(bots) => {
                    spawn_reply(self.outgoing.clone(), id, async move {
                        bots.act_on_team_run(request_id, run_id, revision, action)
                            .await
                            .map(|run| json!(run))
                            .map_err(Into::into)
                    });
                    return (None, None, false);
                }
                Err(error) => Err(error),
            },
            Request::BotTeamPresetList { before, .. } => self
                .bots()
                .and_then(|bots| bots.team_presets(before).map_err(Into::into)),
            Request::BotTeamPresetAct { id, action } => match self.bots() {
                Ok(bots) => {
                    spawn_reply(self.outgoing.clone(), id, async move {
                        bots.act_on_team_preset(*action).await.map_err(Into::into)
                    });
                    return (None, None, false);
                }
                Err(error) => Err(error),
            },
            Request::BotTeamThreadList {
                team_id, before, ..
            } => self
                .bots()
                .and_then(|bots| bots.team_threads(&team_id, before).map_err(Into::into)),
            Request::BotTeamThreadOpen {
                thread_id,
                before_seq,
                ..
            } => self.bots().and_then(|bots| {
                bots.team_thread(&thread_id, before_seq)
                    .map(|detail| json!(detail))
                    .map_err(Into::into)
            }),
            Request::BotTeamThreadPost {
                team_id,
                thread_id,
                message_id,
                text,
                project_id,
                project_skills_disabled,
                ..
            } => self.bots().and_then(|bots| {
                bots.team_thread_post(
                    &team_id,
                    thread_id.as_deref(),
                    &message_id,
                    &text,
                    project_id.as_deref(),
                    project_skills_disabled,
                )
                .map_err(Into::into)
            }),
            Request::BotSkillProjectsList {
                bot_id, project_id, ..
            } => self.bots().and_then(|bots| {
                bots.skill_projects(&bot_id, project_id.as_deref())
                    .map(|view| json!(view))
                    .map_err(Into::into)
            }),
            Request::BotSkillProjectsSet {
                bot_id,
                project_id,
                linked,
                ..
            } => self.bots().and_then(|bots| {
                bots.set_skill_project(&bot_id, &project_id, linked)
                    .map(|view| json!(view))
                    .map_err(Into::into)
            }),
            Request::BotTeamThreadPreviewSkillProject { project_id, .. } => {
                self.bots().and_then(|bots| {
                    bots.preview_thread_skill_project(&project_id)
                        .map(|project| json!(project))
                        .map_err(Into::into)
                })
            }
            Request::BotTeamThreadSetProjectSkills {
                thread_id,
                enabled,
                ..
            } => self.bots().and_then(|bots| {
                bots.team_thread_set_project_skills(&thread_id, enabled)
                    .map(|thread| json!(thread))
                    .map_err(Into::into)
            }),
            Request::BotTeamThreadStop { thread_id, .. } => self.bots().and_then(|bots| {
                bots.team_thread_stop(&thread_id)
                    .map(|()| json!({}))
                    .map_err(Into::into)
            }),
            Request::BotTeamThreadSetTarget {
                team_id,
                thread_id,
                project_id,
                base_ref,
                checks,
                trust,
                ..
            } => self.bots().and_then(|bots| {
                let target = TeamTarget {
                    project_id,
                    base_ref,
                    checks,
                };
                bots.team_thread_set_target(&team_id, &thread_id, &target, trust)
                    .map(|detail| json!(detail))
                    .map_err(Into::into)
            }),
            Request::BotTeamThreadStartSettings {
                team_id,
                project_id,
                ..
            } => self.bots().and_then(|bots| {
                bots.team_thread_start_settings(&team_id, project_id.as_deref())
                    .map_err(Into::into)
            }),
            Request::BotChatHistory {
                bot_id,
                chat_id,
                before_seq,
                limit,
                ..
            } => self.bots().and_then(|bots| {
                bots.chat_history(&bot_id, &chat_id, before_seq, limit)
                    .map(|history| json!(history))
                    .map_err(Into::into)
            }),
            Request::BotChatSend {
                bot_id,
                chat_id,
                text,
                ..
            } => self.bots().and_then(|bots| {
                bots.chat_send(&bot_id, &chat_id, &text)
                    .map(|turn_id| json!({ "turn_id": turn_id }))
                    .map_err(Into::into)
            }),
            Request::BotChatCancel {
                bot_id, chat_id, ..
            } => self.bots().and_then(|bots| {
                bots.chat_cancel(&bot_id, &chat_id)
                    .map(|()| json!({}))
                    .map_err(Into::into)
            }),
            Request::BotPermissionAnswer {
                bot_id,
                chat_id,
                request_id,
                option_id,
                for_worker,
                ..
            } => self.bots().and_then(|bots| {
                bots.permission_answer(
                    &bot_id,
                    &chat_id,
                    &request_id,
                    option_id.as_deref(),
                    for_worker,
                )
                .map(|()| json!({}))
                .map_err(Into::into)
            }),
            Request::BotItemList {
                bot_id,
                include_closed,
                ..
            } => {
                let bot_id = self.resolve_bot_id(bot_id);
                self.bots().and_then(|bots| {
                    bots.items(&bot_id, include_closed)
                        .map(|items| json!({ "items": items }))
                        .map_err(Into::into)
                })
            }
            Request::BotItemGet { bot_id, number, .. } => {
                let bot_id = self.resolve_bot_id(bot_id);
                self.bots().and_then(|bots| {
                    bots.item_detail(&bot_id, number)
                        .map(|detail| json!(detail))
                        .map_err(Into::into)
                })
            }
            Request::BotItemAdd {
                bot_id,
                title,
                description,
                done_means,
                ..
            } => {
                let bot_id = self.resolve_bot_id(bot_id);
                self.bots().and_then(|bots| {
                    bots.add_item(
                        &bot_id,
                        &title,
                        description.as_deref(),
                        done_means.as_deref(),
                        author,
                    )
                    .map(|item| json!(item))
                    .map_err(Into::into)
                })
            }
            Request::BotItemSet {
                bot_id,
                number,
                status,
                comment,
                ..
            } => {
                let bot_id = self.resolve_bot_id(bot_id);
                self.bots().and_then(|bots| {
                    bots.set_item(&bot_id, number, status, comment.as_deref(), author)
                        .map(|item| json!(item))
                        .map_err(Into::into)
                })
            }
            Request::BotItemComment {
                bot_id,
                number,
                text,
                ..
            } => {
                let bot_id = self.resolve_bot_id(bot_id);
                self.bots().and_then(|bots| {
                    bots.comment_item(&bot_id, number, &text, author)
                        .map(|item| json!(item))
                        .map_err(Into::into)
                })
            }
            Request::BotMemoryList { bot_id, .. } => {
                let bot_id = self.resolve_bot_id(bot_id);
                self.bots().and_then(|bots| {
                    bots.memory_list(&bot_id)
                        .map(|text| json!({ "text": text }))
                        .map_err(Into::into)
                })
            }
            Request::BotMemoryForget { bot_id, fact, .. } => {
                let bot_id = self.resolve_bot_id(bot_id);
                self.bots().and_then(|bots| {
                    bots.memory_forget(&bot_id, &fact)
                        .map(|removed| json!({ "removed": removed }))
                        .map_err(Into::into)
                })
            }
            Request::BotCliStatus { .. } => match &self.caller {
                Caller::Bot(caller) => self.bots().and_then(|bots| {
                    bots.cli_status(caller)
                        .map(|status| json!(status))
                        .map_err(Into::into)
                }),
                Caller::Owner => Err(proto_error(
                    ErrorCode::InvalidArgument,
                    "only a bot turn can ask for bot.cli.status",
                )),
            },
            Request::BotRequestSend {
                to, purpose, text, ..
            } => match &self.caller {
                Caller::Bot(caller) => self.bots().and_then(|bots| {
                    bots.request_send(caller, &to, purpose, &text)
                        .map(|receipt| json!(receipt))
                        .map_err(Into::into)
                }),
                Caller::Owner => Err(proto_error(
                    ErrorCode::InvalidArgument,
                    "only a bot turn can send a bot request",
                )),
            },
            Request::BotCliList { .. } => match &self.caller {
                Caller::Bot(_) => self.bots().and_then(|bots| {
                    bots.cli_roster()
                        .map(|roster| json!(roster))
                        .map_err(Into::into)
                }),
                Caller::Owner => Err(proto_error(
                    ErrorCode::InvalidArgument,
                    "only a bot turn can ask for bot.cli.list",
                )),
            },
            Request::BotTeamTaskCreate {
                title,
                spec,
                depends_on,
                ..
            } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_task_create(&thread, &title, &spec, &depends_on)
                    .map(|task| json!(task))
                    .map_err(Into::into)
            }),
            Request::BotTeamTaskList { .. } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_task_list(&thread)
                    .map(|tasks| json!(tasks))
                    .map_err(Into::into)
            }),
            Request::BotTeamTaskShow { task_id, .. } => {
                self.lead_thread().and_then(|(bots, thread)| {
                    bots.team_task_show(&thread, &task_id)
                        .map(|task| json!(task))
                        .map_err(Into::into)
                })
            }
            Request::BotTeamTaskUpdate {
                task_id,
                block_reason,
                ..
            } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_task_update(&thread, &task_id, block_reason)
                    .map(|task| json!(task))
                    .map_err(Into::into)
            }),
            Request::BotTeamGateCreate {
                task_id,
                question,
                options,
                ..
            } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_gate_create(&thread, &task_id, &question, &options)
                    .map(|gate| json!(gate))
                    .map_err(Into::into)
            }),
            Request::BotTeamGateResolve {
                thread_id,
                gate_id,
                resolution,
                ..
            } => self
                .lead_or_owner_thread(thread_id)
                .and_then(|(bots, thread)| {
                    let owner = self.caller.is_owner();
                    bots.team_gate_resolve(&thread, &gate_id, &resolution)
                        .map(|gate| {
                            if owner {
                                bots.wake_lead_for_task(&thread, &gate.task_id);
                            }
                            json!(gate)
                        })
                        .map_err(Into::into)
                }),
            Request::BotTeamWorkerStart { start, .. } => self.lead_worker_start(start).await,
            Request::BotTeamWorkerList { .. } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_worker_list(&thread)
                    .map(|workers| json!(workers))
                    .map_err(Into::into)
            }),
            Request::BotTeamWorkerShow { worker_id, .. } => {
                self.lead_thread().and_then(|(bots, thread)| {
                    bots.team_worker_show(&thread, &worker_id)
                        .map(|(worker, dispatches)| {
                            json!({ "worker": worker, "dispatches": dispatches })
                        })
                        .map_err(Into::into)
                })
            }
            Request::BotTeamWorkerRead { worker_id, .. } => {
                self.lead_thread().and_then(|(bots, thread)| {
                    bots.team_worker_read(&thread, &worker_id)
                        .map(|text| json!({ "text": text }))
                        .map_err(Into::into)
                })
            }
            Request::BotTeamWorkerFollowUp {
                worker_id,
                message,
                request_id,
                ..
            } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_worker_follow_up(&thread, &worker_id, &message, &request_id)
                    .map(|follow_up| match follow_up {
                        WorkerFollowUp::Queued(worker) => {
                            json!({ "queued": true, "worker": worker })
                        }
                        WorkerFollowUp::Started(receipt) => {
                            json!({ "queued": false, "worker": receipt.worker, "dispatch": receipt.dispatch })
                        }
                    })
                    .map_err(Into::into)
            }),
            Request::BotTeamWorkerSend {
                to,
                message,
                request_id,
                ..
            } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_worker_send(&thread, &to, &message, &request_id)
                    .map(|workers| json!({ "workers": workers }))
                    .map_err(Into::into)
            }),
            Request::BotTeamWorkerStop { worker_id, .. } => {
                self.lead_thread().and_then(|(bots, thread)| {
                    bots.team_worker_stop(&thread, &worker_id)
                        .map(|worker| json!(worker))
                        .map_err(Into::into)
                })
            }
            Request::BotTeamWorkerAbandon { worker_id, .. } => {
                self.lead_thread().and_then(|(bots, thread)| {
                    bots.team_worker_abandon(&thread, &worker_id)
                        .map(|worker| json!(worker))
                        .map_err(Into::into)
                })
            }
            Request::BotTeamWorkerVerify { worker_id, .. } => {
                self.lead_thread().and_then(|(bots, thread)| {
                    bots.team_worker_verify(&thread, &worker_id)
                        .map(|receipt| json!(receipt))
                        .map_err(Into::into)
                })
            }
            Request::BotTeamWorkerApprove {
                worker_id,
                prompt_id,
                reason,
                ..
            } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_worker_permission_answer(&thread, &worker_id, &prompt_id, true, &reason)
                    .map(|()| json!({}))
                    .map_err(Into::into)
            }),
            Request::BotTeamWorkerDeny {
                worker_id,
                prompt_id,
                reason,
                ..
            } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_worker_permission_answer(&thread, &worker_id, &prompt_id, false, &reason)
                    .map(|()| json!({}))
                    .map_err(Into::into)
            }),
            Request::BotTeamWorkerOpen {
                thread_id,
                worker_id,
                before_seq,
                diff,
                ..
            } => self.owner_thread(thread_id).and_then(|(bots, thread)| {
                bots.team_worker_open(&thread, &worker_id, before_seq, diff)
                    .map(|open| json!(open))
                    .map_err(Into::into)
            }),
            Request::BotTeamWorkerAct {
                thread_id,
                worker_id,
                action,
                ..
            } => self.owner_thread(thread_id).and_then(|(bots, thread)| {
                owner_worker_act(bots, &thread, &worker_id, action)
            }),
            Request::BotTeamWorkerReply {
                question_id, body, ..
            } => self.lead_thread().and_then(|(bots, thread)| {
                bots.team_question_worker(&thread, &question_id)
                    .and_then(|worker| bots.team_worker_reply(&thread, &worker, &body))
                    .map(|dispatch| json!(dispatch))
                    .map_err(Into::into)
            }),
            Request::BotTeamDispatchDone {
                outcome, summary, ..
            } => self.worker_dispatch().and_then(|(bots, thread, dispatch)| {
                let outcome = match outcome {
                    TeamDispatchOutcome::Succeeded => DispatchOutcome::Succeeded,
                    TeamDispatchOutcome::Failed => DispatchOutcome::Failed,
                };
                bots.team_dispatch_done(&thread, &dispatch, outcome, &summary)
                    .map(|dispatch| json!(dispatch))
                    .map_err(Into::into)
            }),
            Request::BotTeamDispatchAsk {
                question, options, ..
            } => self.worker_dispatch().and_then(|(bots, thread, dispatch)| {
                bots.team_dispatch_ask(&thread, &dispatch, &question, &options)
                    .map(|dispatch| json!(dispatch))
                    .map_err(Into::into)
            }),
            Request::SessionCreate {
                argv,
                cwd,
                cols,
                rows,
                title,
                ..
            } => sessions
                .create(CreateSpec {
                    argv,
                    cwd,
                    cols,
                    rows,
                    title,
                })
                .map(|info| json!(info))
                .map_err(session_error),
            Request::SessionList { .. } => Ok(json!({ "sessions": sessions.list() })),
            Request::SessionOutput { .. } => Ok(json!({ "sessions": sessions.output() })),
            Request::SessionGet { session_id, .. } => sessions
                .get(session_id)
                .map(|info| json!(info))
                .map_err(session_error),
            Request::SessionStop {
                session_id, force, ..
            } => sessions
                .stop(session_id, force)
                .map(|info| json!(info))
                .map_err(session_error),
            Request::SessionDelete { session_id, .. } => {
                let deleted = sessions
                    .delete(session_id)
                    .map(|()| json!({}))
                    .map_err(session_error);
                if deleted.is_ok() {
                    if let Some(task) = self.terminals.remove(&session_id) {
                        task.abort();
                        let _ = task.await;
                    }
                    // Closing the queue lets the writer answer what is left (the
                    // process has exited, so each write fails at once) and end.
                    self.writers.remove(&session_id);
                }
                deleted
            }
            Request::TerminalWrite {
                id,
                session_id,
                data_b64,
            } => {
                return match self.queue_write(id, session_id, &data_b64) {
                    Ok(()) => (None, None, false),
                    Err(error) => (Some(Err(error)), None, false),
                };
            }
            Request::TerminalResize {
                session_id,
                cols,
                rows,
                ..
            } => self.live_pty(session_id).and_then(|pty| {
                pty.resize(cols, rows).map_err(pty_error)?;
                Ok(json!({}))
            }),
            Request::TerminalSubscribe {
                session_id,
                flow,
                paint,
                ..
            } => {
                return match self.terminal_subscribe(session_id, flow, paint).await {
                    Ok((result, output)) => (Some(Ok(result)), Some(output), false),
                    Err(error) => (Some(Err(error)), None, false),
                };
            }
            Request::TerminalUnsubscribe { session_id, .. } => {
                if let Some(task) = self.terminals.remove(&session_id) {
                    // Wait for the task to stop so no frame follows the response.
                    task.abort();
                    let _ = task.await;
                }
                Ok(json!({}))
            }
            Request::TerminalAck {
                session_id,
                upto_seq,
                ..
            } => sessions
                .pty(session_id)
                .map(|pty| {
                    pty.ack(upto_seq);
                    json!({})
                })
                .map_err(session_error),
        };
        (Some(outcome), None, shutdown)
    }

    fn subscribe_events(&mut self, features: &[String]) {
        if self.events.is_none() {
            let receiver = self.state.sessions.subscribe_events();
            let sessions = Arc::clone(&self.state.sessions);
            self.events = Some(tokio::spawn(forward_events(
                self.outgoing.clone(),
                sessions,
                receiver,
            )));
        }
        if features.iter().any(|feature| feature == "bots") && self.bot_events.is_none() {
            if let Some(bots) = &self.state.bots {
                self.bot_events = Some(tokio::spawn(forward_bot_events(
                    self.outgoing.clone(),
                    Arc::clone(bots),
                    bots.events().subscribe(),
                )));
            }
        }
    }

    /// The bot service, or the `internal` error an unavailable `bot.db` gets.
    fn bots(&self) -> Result<Arc<BotService>, ProtoError> {
        self.state.bots.clone().ok_or_else(|| ProtoError {
            code: ErrorCode::Internal,
            message: "bots are unavailable".into(),
            hint: Some("see daemon.log for the bot database error".into()),
        })
    }

    /// The bots and thread of a team lead turn; the thread comes from the capability only.
    fn lead_thread(&self) -> Result<(Arc<BotService>, String), ProtoError> {
        match &self.caller {
            Caller::Bot(BotCaller {
                scope: CallerScope::TeamLead { thread_id },
                ..
            }) => Ok((self.bots()?, thread_id.clone())),
            _ => Err(proto_error(
                ErrorCode::InvalidArgument,
                "only a team lead turn can use this request",
            )),
        }
    }

    /// The thread an owner names, for owner-only requests. A bot capability never
    /// reaches these.
    fn owner_thread(
        &self,
        thread_id: Option<String>,
    ) -> Result<(Arc<BotService>, String), ProtoError> {
        if !self.caller.is_owner() {
            return Err(proto_error(
                ErrorCode::InvalidArgument,
                "only the owner can use this request",
            ));
        }
        let thread_id = thread_id
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| proto_error(ErrorCode::InvalidArgument, "thread_id is required"))?;
        Ok((self.bots()?, thread_id))
    }

    /// The lead's thread from its capability, or the thread an owner names.
    fn lead_or_owner_thread(
        &self,
        thread_id: Option<String>,
    ) -> Result<(Arc<BotService>, String), ProtoError> {
        match &self.caller {
            Caller::Owner => self.owner_thread(thread_id),
            Caller::Bot(BotCaller {
                scope: CallerScope::TeamLead { thread_id: scoped },
                ..
            }) => {
                if thread_id.is_some_and(|id| id != *scoped) {
                    return Err(proto_error(
                        ErrorCode::InvalidArgument,
                        "a lead capability cannot name another thread",
                    ));
                }
                Ok((self.bots()?, scoped.clone()))
            }
            _ => Err(proto_error(
                ErrorCode::InvalidArgument,
                "only a team lead turn or the owner can use this request",
            )),
        }
    }

    /// The bots, thread and dispatch of a worker turn; ids come only from the capability.
    fn worker_dispatch(&self) -> Result<(Arc<BotService>, String, String), ProtoError> {
        match &self.caller {
            Caller::Bot(BotCaller {
                scope:
                    CallerScope::Worker {
                        thread_id,
                        dispatch_id,
                        ..
                    },
                ..
            }) => Ok((self.bots()?, thread_id.clone(), dispatch_id.clone())),
            _ => Err(proto_error(
                ErrorCode::InvalidArgument,
                "only a worker turn can use this request",
            )),
        }
    }

    /// Start a worker for the lead's thread, then launch its dispatch on a blocking thread.
    async fn lead_worker_start(&self, input: TeamWorkerStartInput) -> Result<Value, ProtoError> {
        let (bots, thread_id) = self.lead_thread()?;
        let start = worker_start(thread_id, input)?;
        let receipt = bots
            .team_worker_start(start)
            .await
            .map_err(Into::<ProtoError>::into)?;
        let thread = receipt.worker.thread_id.clone();
        let worker = receipt.worker.id.clone();
        let launched =
            tokio::task::spawn_blocking(move || bots.team_worker_launch(&thread, &worker))
                .await
                .map_err(|error| {
                    proto_error(
                        ErrorCode::Internal,
                        format!("worker launch failed: {error}"),
                    )
                })?
                .map_err(Into::<ProtoError>::into)?;
        Ok(json!({ "worker": receipt.worker, "dispatch": launched }))
    }

    /// An empty `bot_id` comes from `gokoc`, which names its bot through the
    /// capability; the daemon fills it in.
    fn resolve_bot_id(&self, supplied: String) -> String {
        if !supplied.is_empty() {
            return supplied;
        }
        match &self.caller {
            Caller::Bot(caller) => caller.bot_id.clone(),
            Caller::Owner => supplied,
        }
    }

    /// Queue `data_b64` on the session's writer; its task answers request `id`
    /// once the bytes are written. A bad payload or an exited session is
    /// answered here, at once.
    fn queue_write(
        &mut self,
        id: u64,
        session_id: SessionId,
        data_b64: &str,
    ) -> Result<(), ProtoError> {
        let bytes = STANDARD.decode(data_b64).map_err(|error| {
            proto_error(
                ErrorCode::Malformed,
                format!("data_b64 is not valid base64: {error}"),
            )
        })?;
        let pty = self.live_pty(session_id)?;
        let outgoing = self.outgoing.clone();
        let writer = self.writers.entry(session_id).or_insert_with(|| {
            let (queue, jobs) = mpsc::channel(INPUT_QUEUE);
            let task = tokio::spawn(write_input(outgoing, pty, jobs));
            InputWriter { queue, task }
        });
        writer
            .queue
            .try_send((id, bytes))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    proto_error(ErrorCode::Internal, "the session's input queue is full")
                }
                mpsc::error::TrySendError::Closed(_) => {
                    proto_error(ErrorCode::Internal, "the session's input queue closed")
                }
            })
    }

    async fn terminal_subscribe(
        &mut self,
        session_id: SessionId,
        flow: bool,
        paint: bool,
    ) -> Result<(Value, Output), ProtoError> {
        let pty = self.state.sessions.pty(session_id).map_err(session_error)?;
        // A repeat subscribe (after `terminal.lagged`) replaces the old stream. Wait
        // for it to stop so none of its frames follows this response.
        if let Some(old) = self.terminals.remove(&session_id) {
            old.abort();
            let _ = old.await;
        }
        let (snapshot, painted, receiver, credit) = if paint {
            let (snapshot, painted, receiver) = pty.subscribe_paint(flow);
            let credit = flow.then(|| pty.acknowledged_offset());
            (snapshot, painted, receiver, credit)
        } else if flow {
            let (snapshot, receiver) = pty.subscribe_flow();
            (
                snapshot,
                Vec::new(),
                receiver,
                Some(pty.acknowledged_offset()),
            )
        } else {
            let (snapshot, receiver) = pty.subscribe();
            (snapshot, Vec::new(), receiver, None)
        };
        let mut result = json!({
            "replay_from": snapshot.replay_from,
            "next_seq": snapshot.next_seq,
        });
        if paint {
            result["paint"] = json!(true);
        }
        let output = Output {
            session_id,
            snapshot,
            paint: painted,
            receiver,
            credit,
        };
        Ok((result, output))
    }

    /// The process of a session that is still running, for input and resizing.
    fn live_pty(&self, session_id: SessionId) -> Result<Arc<PtyProcess>, ProtoError> {
        let info = self.state.sessions.get(session_id).map_err(session_error)?;
        if matches!(info.state, SessionState::Exited | SessionState::Failed) {
            return Err(proto_error(
                ErrorCode::InvalidArgument,
                "the session has exited",
            ));
        }
        self.state.sessions.pty(session_id).map_err(session_error)
    }

    async fn send(&self, message: &impl Serialize) -> io::Result<()> {
        send_queued(&self.outgoing, encode_control(message)?).await
    }
}

/// Push every session state change to one client; if it falls too far behind, send the
/// current state of every session instead of the missed changes.
async fn forward_events(
    outgoing: mpsc::Sender<Vec<u8>>,
    sessions: Arc<SessionManager>,
    mut events: broadcast::Receiver<SessionInfo>,
) {
    loop {
        let changed = match events.recv().await {
            Ok(info) => vec![info],
            Err(broadcast::error::RecvError::Lagged(_)) => sessions.list(),
            Err(broadcast::error::RecvError::Closed) => return,
        };
        for info in changed {
            let exited = (info.state == SessionState::Exited).then_some(Event::SessionExited {
                session_id: info.id,
                exit_code: info.exit_code,
            });
            let updated = Event::SessionUpdated { session: info };
            for event in std::iter::once(updated).chain(exited) {
                let Ok(frame) = encode_control(&event) else {
                    return;
                };
                if send_queued(&outgoing, frame).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Push bot events to one opted-in client. A lagged receiver skips the gap:
/// the app reloads `bot.list` and the open chat when it needs to.
async fn forward_bot_events(
    outgoing: mpsc::Sender<Vec<u8>>,
    bots: Arc<BotService>,
    mut events: broadcast::Receiver<Event>,
) {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        // A run started from a thread also changes that thread; a client
        // watching only the thread needs its own event.
        let thread = match &event {
            Event::BotTeamRunChanged { run_id, .. } => bots.team_run_thread_event(run_id),
            _ => None,
        };
        for event in std::iter::once(event).chain(thread) {
            // An event too large to frame is skipped; the rest still flow.
            let Ok(frame) = encode_control(&event) else {
                continue;
            };
            if send_queued(&outgoing, frame).await.is_err() {
                return;
            }
        }
    }
}

/// The worker start the lead asked for; exactly one of member/agent and task/spec.
fn worker_start(thread_id: String, input: TeamWorkerStartInput) -> Result<WorkerStart, ProtoError> {
    let invalid = |message: &str| proto_error(ErrorCode::InvalidArgument, message);
    if input.request_id.trim().is_empty() {
        return Err(invalid("request_id is required"));
    }
    let who = match (input.member, input.agent) {
        (Some(member), None) if input.model.is_none() && input.effort.is_none() => {
            WorkerWho::Member(member)
        }
        (None, Some(id)) => WorkerWho::Agent {
            id,
            model: input.model,
            effort: input.effort,
        },
        _ => {
            return Err(invalid(
                "give exactly one of member or agent; model and effort need agent",
            ))
        }
    };
    let what = match (input.task, input.spec) {
        (Some(task), None) => WorkerWhat::Task(task),
        (None, Some(spec)) => WorkerWhat::Spec(spec),
        _ => return Err(invalid("give exactly one of task or spec")),
    };
    Ok(WorkerStart {
        thread_id,
        request_id: input.request_id,
        who,
        what,
        from: input.from,
        retry_of: input.retry_of,
    })
}

/// One owner action on a worker's card.
fn owner_worker_act(
    bots: Arc<BotService>,
    thread_id: &str,
    worker_id: &str,
    action: TeamWorkerAction,
) -> Result<Value, ProtoError> {
    let worker = match action {
        TeamWorkerAction::Stop => bots.team_worker_stop(thread_id, worker_id),
        TeamWorkerAction::Abandon => bots.team_worker_abandon(thread_id, worker_id),
        TeamWorkerAction::Clear => bots.team_worker_clear(thread_id, worker_id),
        TeamWorkerAction::Verify => {
            return bots
                .team_worker_verify(thread_id, worker_id)
                .map(|receipt| json!(receipt))
                .map_err(ProtoError::from);
        }
        TeamWorkerAction::Accept { sha } => {
            return bots
                .team_worker_accept(thread_id, worker_id, &sha)
                .map(|worker| json!(worker))
                .map_err(ProtoError::from);
        }
    }
    .map_err(ProtoError::from)?;
    Ok(json!(worker))
}

/// The requests a capability of `scope` may send.
fn scope_allows(scope: &CallerScope, request: &Request) -> bool {
    match scope {
        CallerScope::Home => bot_request_allowed(request),
        CallerScope::TeamLead { .. } => matches!(
            request,
            Request::BotTeamTaskCreate { .. }
                | Request::BotTeamTaskList { .. }
                | Request::BotTeamTaskShow { .. }
                | Request::BotTeamTaskUpdate { .. }
                | Request::BotTeamGateCreate { .. }
                | Request::BotTeamGateResolve { .. }
                | Request::BotTeamWorkerStart { .. }
                | Request::BotTeamWorkerList { .. }
                | Request::BotTeamWorkerShow { .. }
                | Request::BotTeamWorkerRead { .. }
                | Request::BotTeamWorkerFollowUp { .. }
                | Request::BotTeamWorkerSend { .. }
                | Request::BotTeamWorkerReply { .. }
                | Request::BotTeamWorkerStop { .. }
                | Request::BotTeamWorkerAbandon { .. }
                | Request::BotTeamWorkerVerify { .. }
                | Request::BotTeamWorkerApprove { .. }
                | Request::BotTeamWorkerDeny { .. }
        ),
        CallerScope::Worker { .. } => matches!(
            request,
            Request::BotTeamDispatchDone { .. } | Request::BotTeamDispatchAsk { .. }
        ),
    }
}

/// The requests a Home bot capability may send.
fn bot_request_allowed(request: &Request) -> bool {
    matches!(
        request,
        Request::BotCliStatus { .. }
            | Request::BotRequestSend { .. }
            | Request::BotCliList { .. }
            | Request::BotItemList { .. }
            | Request::BotItemGet { .. }
            | Request::BotItemAdd { .. }
            | Request::BotItemSet { .. }
            | Request::BotItemComment { .. }
            | Request::BotMemoryList { .. }
            | Request::BotMemoryForget { .. }
    )
}

/// The bot id a request carries, when it carries one.
fn request_bot_id(request: &Request) -> Option<&str> {
    match request {
        Request::BotItemList { bot_id, .. }
        | Request::BotItemGet { bot_id, .. }
        | Request::BotItemAdd { bot_id, .. }
        | Request::BotItemSet { bot_id, .. }
        | Request::BotItemComment { bot_id, .. }
        | Request::BotMemoryList { bot_id, .. }
        | Request::BotMemoryForget { bot_id, .. } => Some(bot_id),
        _ => None,
    }
}

/// Write one session's queued input in order, answering each request once its
/// bytes reached the PTY, or the write failed. A write the child does not read
/// waits here, on a blocking thread, and only holds up that session's input.
async fn write_input(
    outgoing: mpsc::Sender<Vec<u8>>,
    pty: Arc<PtyProcess>,
    mut jobs: mpsc::Receiver<(u64, Vec<u8>)>,
) {
    while let Some((id, bytes)) = jobs.recv().await {
        let pty = Arc::clone(&pty);
        let outcome = match tokio::task::spawn_blocking(move || pty.write(&bytes)).await {
            Ok(Ok(())) => ResponseOutcome::Result { result: json!({}) },
            Ok(Err(error)) => ResponseOutcome::Error {
                error: pty_error(error),
            },
            Err(error) => ResponseOutcome::Error {
                error: proto_error(ErrorCode::Internal, error.to_string()),
            },
        };
        if send_queued(&outgoing, response_frame(id, outcome))
            .await
            .is_err()
        {
            return;
        }
    }
}

/// Send the retained output, then live output, as kind-1 frames until the stream ends.
/// A flow subscription paces each snapshot piece by the same window the reader
/// uses: a piece goes out only when its end offset is at most the acknowledged
/// offset plus `FLOW_WINDOW`, so replayed bytes count as unacknowledged too.
async fn stream_output(outgoing: mpsc::Sender<Vec<u8>>, mut output: Output) {
    let id = *output.session_id.as_bytes();
    // The paint is not stream bytes, so it takes no credit and no offset.
    for piece in output.paint.chunks(SNAPSHOT_PIECE) {
        if send_output(&outgoing, id, PAINT_SEQ, piece).await.is_err() {
            return;
        }
    }
    let snapshot = &output.snapshot;
    for (index, piece) in snapshot.bytes.chunks(SNAPSHOT_PIECE).enumerate() {
        let seq = snapshot.replay_from + (index * SNAPSHOT_PIECE) as u64;
        if let Some(credit) = output.credit.as_mut() {
            if !has_credit(credit, seq + piece.len() as u64).await {
                return;
            }
        }
        if send_output(&outgoing, id, seq, piece).await.is_err() {
            return;
        }
    }

    while let Some(item) = output.receiver.recv().await {
        match item {
            StreamItem::Chunk { seq, bytes } => {
                if send_output(&outgoing, id, seq, &bytes).await.is_err() {
                    return;
                }
            }
            StreamItem::Lagged => {
                let lagged = Event::TerminalLagged {
                    session_id: output.session_id,
                };
                if let Ok(frame) = encode_control(&lagged) {
                    let _ = send_queued(&outgoing, frame).await;
                }
                return;
            }
            StreamItem::Closed => return,
        }
    }
}

/// Wait until the acknowledged offset rises enough that a piece ending at
/// `piece_end` fits the window. Returns false when the producer is gone and no
/// more acks can arrive.
async fn has_credit(credit: &mut watch::Receiver<u64>, piece_end: u64) -> bool {
    loop {
        let limit = (*credit.borrow_and_update()).saturating_add(FLOW_WINDOW);
        if piece_end <= limit {
            return true;
        }
        if credit.changed().await.is_err() {
            return false;
        }
    }
}

async fn send_output(
    outgoing: &mpsc::Sender<Vec<u8>>,
    session_id: [u8; 16],
    seq: u64,
    data: &[u8],
) -> io::Result<()> {
    let payload = frame::encode_output(session_id, seq, data).map_err(io::Error::other)?;
    let bytes = frame::encode(&Frame {
        kind: FrameKind::TerminalOutput,
        payload,
    })
    .map_err(io::Error::other)?;
    send_queued(outgoing, bytes).await
}

async fn send_queued(outgoing: &mpsc::Sender<Vec<u8>>, bytes: Vec<u8>) -> io::Result<()> {
    outgoing
        .send(bytes)
        .await
        .map_err(|_| io::ErrorKind::BrokenPipe.into())
}

/// The connection's only writer: frames reach the socket whole and in queue order.
async fn write_frames(
    mut writer: impl AsyncWrite + Unpin,
    mut queued: mpsc::Receiver<Vec<u8>>,
) -> io::Result<()> {
    while let Some(bytes) = queued.recv().await {
        writer.write_all(&bytes).await?;
    }
    Ok(())
}

fn session_error(error: SessionError) -> ProtoError {
    let code = match error {
        SessionError::InvalidArgument(_) => ErrorCode::InvalidArgument,
        SessionError::NotFound(_) => ErrorCode::NotFound,
    };
    proto_error(code, error.to_string())
}

fn pty_error(error: PtyError) -> ProtoError {
    let code = match error {
        PtyError::InvalidArgument(_) => ErrorCode::InvalidArgument,
        PtyError::SpawnFailed(_) | PtyError::Io(_) => ErrorCode::Internal,
    };
    proto_error(code, error.to_string())
}

fn proto_error(code: ErrorCode, message: impl Into<String>) -> ProtoError {
    ProtoError {
        code,
        message: message.into(),
        hint: None,
    }
}

fn error_response(id: u64, code: ErrorCode, message: impl Into<String>) -> Response {
    Response {
        id,
        outcome: ResponseOutcome::Error {
            error: proto_error(code, message),
        },
    }
}

/// What the next frame from a client means.
enum Next {
    Payload(Vec<u8>),
    /// The connection is over; send the error first if there is one.
    Finished(Option<Response>),
}

/// The next control payload, or why the connection is over.
async fn next_control(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Next> {
    let error = match read_frame(reader).await? {
        Ok(Some(Frame {
            kind: FrameKind::Control,
            payload,
        })) => return Ok(Next::Payload(payload)),
        Ok(Some(_)) => FrameError::Malformed("clients may only send control frames"),
        Ok(None) => return Ok(Next::Finished(None)),
        Err(error) => error,
    };
    let code = match error {
        FrameError::FrameTooLarge(_) => ErrorCode::FrameTooLarge,
        _ => ErrorCode::Malformed,
    };
    Ok(Next::Finished(Some(error_response(
        0,
        code,
        error.to_string(),
    ))))
}

/// Read one frame. `Ok(None)` means the peer closed the connection, even mid-frame; the
/// inner `Err` is a frame the client must not send.
async fn read_frame(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Result<Option<Frame>, FrameError>> {
    let mut header = [0_u8; 5];
    if !read_exact(reader, &mut header).await? {
        return Ok(Ok(None));
    }
    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if length > MAX_FRAME_PAYLOAD {
        return Ok(Err(FrameError::FrameTooLarge(length)));
    }

    let mut bytes = vec![0_u8; header.len() + length];
    bytes[..header.len()].copy_from_slice(&header);
    if !read_exact(reader, &mut bytes[header.len()..]).await? {
        return Ok(Ok(None));
    }
    Ok(frame::decode(&bytes).map(|(frame, _)| Some(frame)))
}

/// `Ok(false)` when the peer closed before `buffer` was full.
async fn read_exact(reader: &mut (impl AsyncRead + Unpin), buffer: &mut [u8]) -> io::Result<bool> {
    match reader.read_exact(buffer).await {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

/// The response as a frame; one too large to frame becomes a `frame_too_large` error.
fn response_frame(id: u64, outcome: ResponseOutcome) -> Vec<u8> {
    encode_control(&Response { id, outcome }).unwrap_or_else(|error| {
        let reply = error_response(id, ErrorCode::FrameTooLarge, error.to_string());
        encode_control(&reply).expect("a short error response always fits a frame")
    })
}

/// Answer request `id` from a task, so a slow request does not hold up the connection.
fn spawn_reply(
    outgoing: mpsc::Sender<Vec<u8>>,
    id: u64,
    work: impl std::future::Future<Output = Result<Value, ProtoError>> + Send + 'static,
) {
    tokio::spawn(async move {
        let outcome = match work.await {
            Ok(result) => ResponseOutcome::Result { result },
            Err(error) => ResponseOutcome::Error { error },
        };
        let _ = send_queued(&outgoing, response_frame(id, outcome)).await;
    });
}

fn encode_control(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let payload = serde_json::to_vec(message).map_err(io::Error::other)?;
    frame::encode(&Frame {
        kind: FrameKind::Control,
        payload,
    })
    .map_err(io::Error::other)
}

/// Before the writer task exists: send the closing error, if any.
async fn send_final(
    stream: &mut (impl AsyncWrite + Unpin),
    reply: Option<Response>,
) -> io::Result<()> {
    match reply {
        Some(reply) => stream.write_all(&encode_control(&reply)?).await,
        None => Ok(()),
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    fn request(value: Value) -> Request {
        serde_json::from_value(value).unwrap()
    }

    fn lead() -> CallerScope {
        CallerScope::TeamLead {
            thread_id: "th1".into(),
        }
    }

    fn worker() -> CallerScope {
        CallerScope::Worker {
            thread_id: "th1".into(),
            worker_id: "w1".into(),
            dispatch_id: "d1".into(),
        }
    }

    #[test]
    fn home_keeps_its_set_and_refuses_team_requests() {
        let list = request(json!({"type": "bot.cli.list", "id": 1}));
        assert!(scope_allows(&CallerScope::Home, &list));
        let task = request(json!({"type": "bot.team_task.list", "id": 1}));
        assert!(!scope_allows(&CallerScope::Home, &task));
    }

    #[test]
    fn lead_reaches_only_its_eight_requests() {
        let task = request(json!({"type": "bot.team_task.list", "id": 1}));
        assert!(scope_allows(&lead(), &task));
        let start = request(json!({
            "type": "bot.team_worker.start", "id": 1,
            "request_id": "r1", "member": "m1", "task": "t1"
        }));
        assert!(scope_allows(&lead(), &start));
        let done = request(json!({
            "type": "bot.team_dispatch.done", "id": 1,
            "outcome": "succeeded", "summary": "ok"
        }));
        assert!(!scope_allows(&lead(), &done));
        let list = request(json!({"type": "bot.cli.list", "id": 1}));
        assert!(!scope_allows(&lead(), &list));
    }

    #[test]
    fn worker_reaches_only_done_and_ask() {
        let done = request(json!({
            "type": "bot.team_dispatch.done", "id": 1,
            "outcome": "failed", "summary": "no"
        }));
        assert!(scope_allows(&worker(), &done));
        let ask = request(json!({
            "type": "bot.team_dispatch.ask", "id": 1,
            "question": "which?", "options": ["a", "b"]
        }));
        assert!(scope_allows(&worker(), &ask));
        let task = request(json!({"type": "bot.team_task.list", "id": 1}));
        assert!(!scope_allows(&worker(), &task));
        let start = request(json!({
            "type": "bot.team_worker.start", "id": 1,
            "request_id": "r1", "member": "m1", "task": "t1"
        }));
        assert!(!scope_allows(&worker(), &start));
    }

    #[test]
    fn worker_start_needs_exactly_one_who_and_one_what() {
        let input =
            |value: Value| -> TeamWorkerStartInput { serde_json::from_value(value).unwrap() };
        let ok = input(json!({"request_id": "r1", "member": "m1", "task": "t1"}));
        assert!(worker_start("th1".into(), ok).is_ok());
        let both = input(json!({"request_id": "r1", "member": "m1", "agent": "a1", "task": "t1"}));
        assert!(worker_start("th1".into(), both).is_err());
        let no_what = input(json!({"request_id": "r1", "member": "m1"}));
        assert!(worker_start("th1".into(), no_what).is_err());
        let model_on_member =
            input(json!({"request_id": "r1", "member": "m1", "model": "x", "spec": "s"}));
        assert!(worker_start("th1".into(), model_on_member).is_err());
        let blank = input(json!({"request_id": " ", "member": "m1", "task": "t1"}));
        assert!(worker_start("th1".into(), blank).is_err());
    }
}
