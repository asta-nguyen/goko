//! Local agent adapters resolved on `PATH` at launch time.
//!
//! An adapter is just an argv0 name: `claude`, `codex`, `opencode`, `devin`, `agy`, or the user's
//! default shell, which is always available. Resolution happens when a session is
//! created, never earlier, so a binary that appears or disappears between `agent_list`
//! and Start is handled on the launch path.

use crate::accounts::{is_safe_account_id, LaunchAccount};
use crate::error::{BridgeError, Code};
use protocol::message::ErrorCode;
use serde::Serialize;
#[cfg(not(windows))]
use serde_json::json;
use serde_json::Value;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// How long launch waits for the login shell when nothing is cached yet.
#[cfg(unix)]
const FIRST_PROBE: std::time::Duration = std::time::Duration::from_secs(3);
/// How long the background refresh lets a slow rc file run.
#[cfg(unix)]
const REFRESH_PROBE: std::time::Duration = std::time::Duration::from_secs(60);

/// A Finder-launched app gets launchd's bare `PATH`, so `claude`/`codex` are not found.
/// Adopt the user's login shell `PATH`; the daemon and every session inherit it.
///
/// An interactive login shell can take many seconds to start (slow rc files), so launch
/// does not wait on it when `cache` holds the `PATH` the last launch saw: that is adopted
/// at once, and the shell is asked again in the background for the next launch. With
/// nothing cached, launch waits at most [`FIRST_PROBE`] and keeps the inherited `PATH`
/// past it. Call before any other thread starts: this sets an environment variable.
#[cfg(unix)]
pub fn adopt_login_shell_path(shell: &str, cache: Option<&Path>) {
    let cached = cache
        .and_then(|cache| fs::read_to_string(cache).ok())
        .map(|path| path.trim().to_string())
        .filter(|path| !path.is_empty());
    let probed_now = cached.is_none();
    let path = cached.or_else(|| login_shell_path(shell, FIRST_PROBE));
    if let Some(path) = &path {
        std::env::set_var("PATH", path);
    }
    let Some(cache) = cache.map(Path::to_path_buf) else {
        return;
    };
    if let (true, Some(path)) = (probed_now, &path) {
        save_login_path(&cache, path);
        return;
    }
    let shell = shell.to_string();
    let _ = std::thread::Builder::new()
        .name("goko-login-path".into())
        .spawn(move || {
            if let Some(path) = login_shell_path(&shell, REFRESH_PROBE) {
                save_login_path(&cache, &path);
            }
        });
}

/// A Windows GUI process already inherits the merged user `PATH` (there is no
/// launchd-style bare environment to repair), so this is a no-op.
#[cfg(windows)]
pub fn adopt_login_shell_path(_shell: &str, _cache: Option<&Path>) {}

#[cfg(unix)]
fn save_login_path(cache: &Path, path: &str) {
    if let Some(dir) = cache.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(cache, path);
}

/// The `PATH` an interactive login `shell` reports, or `None` when it fails or takes
/// longer than `timeout`. Markers skip any noise printed by rc files. The shell runs
/// in its own process group, so a timeout ends whatever its rc files started too.
#[cfg(unix)]
fn login_shell_path(shell: &str, timeout: std::time::Duration) -> Option<String> {
    use std::os::unix::process::CommandExt;
    let child = std::process::Command::new(shell)
        .args(["-ilc", "printf '__GOKO__%s__GOKO__' \"$PATH\""])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let group = child.id() as libc::pid_t;
    // The waiter only reads the pipe and reaps the child: it never touches the
    // environment, so the caller may still set `PATH` while it runs.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let Ok(Ok(output)) = rx.recv_timeout(timeout) else {
        // SAFETY: signals only the process group created for this probe.
        unsafe { libc::kill(-group, libc::SIGKILL) };
        return None;
    };
    String::from_utf8_lossy(&output.stdout)
        .split("__GOKO__")
        .nth(1)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AgentInfo {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub path: Option<String>,
    /// The binary looked up on `PATH`; `None` for the default shell.
    pub binary: Option<String>,
}

struct Adapter {
    id: &'static str,
    label: &'static str,
    /// The binary looked up on `PATH`; `None` for the always-available default shell.
    bin: Option<&'static str>,
}

const ADAPTERS: &[Adapter] = &[
    Adapter {
        id: "shell",
        label: "Shell",
        bin: None,
    },
    Adapter {
        id: "claude",
        label: "Claude Code",
        bin: Some("claude"),
    },
    Adapter {
        id: "codex",
        label: "Codex",
        bin: Some("codex"),
    },
    Adapter {
        id: "opencode",
        label: "OpenCode",
        bin: Some("opencode"),
    },
    Adapter {
        id: "devin",
        label: "Devin",
        bin: Some("devin"),
    },
    Adapter {
        id: "agy",
        label: "Antigravity",
        bin: Some("agy"),
    },
];

/// Every adapter with its availability on `path_var`. `shell` reports `default_shell`.
pub fn discover(path_var: Option<&OsStr>, default_shell: &str) -> Vec<AgentInfo> {
    ADAPTERS
        .iter()
        .map(|adapter| {
            let path = match adapter.bin {
                None => Some(default_shell.to_owned()),
                Some(bin) => resolve(bin, path_var).map(|path| path.display().to_string()),
            };
            AgentInfo {
                id: adapter.id.to_owned(),
                label: adapter.label.to_owned(),
                available: path.is_some(),
                path,
                binary: adapter.bin.map(str::to_owned),
            }
        })
        .collect()
}

/// The display label of a built-in adapter, `None` for an unknown id.
pub fn label(agent: &str) -> Option<&'static str> {
    ADAPTERS
        .iter()
        .find(|adapter| adapter.id == agent)
        .map(|adapter| adapter.label)
}

/// Whether a pane of `agent` can reopen its own conversation in place. Shell
/// and custom commands have no conversation to reopen.
pub fn resumable(agent: &str) -> bool {
    matches!(agent, "claude" | "codex" | "devin" | "opencode" | "agy")
}

/// Launch argv for `agent` resolved to the implicit Default account — the
/// pre-accounts behavior. Equivalent to [`argv_for_account`] with
/// [`LaunchAccount::default`]; kept so existing callers need no account
/// plumbing. New code that resolves accounts should call
/// [`argv_for_account`] with [`crate::accounts::resolve`]'s result.
pub fn argv_for(
    agent: &str,
    path_var: Option<&OsStr>,
    default_shell: &str,
    goko_home: &Path,
    original_statusline: Option<&str>,
) -> Result<Vec<String>, BridgeError> {
    argv_for_account(
        agent,
        path_var,
        default_shell,
        goko_home,
        original_statusline,
        &LaunchAccount::default(),
    )
}

/// Launch argv for `agent` on `account`, resolved fresh: `[absolute resolved
/// path]` for a real agent, `[default_shell]` for `shell`. A named Claude or
/// Codex account prepends `/usr/bin/env NAME=<dir>`; Claude also captures
/// usage under the account id. Named Devin accounts isolate their own XDG
/// paths. An unknown id or a binary missing from
/// `path_var` is `invalid_argument`.
pub fn argv_for_account(
    agent: &str,
    path_var: Option<&OsStr>,
    default_shell: &str,
    goko_home: &Path,
    original_statusline: Option<&str>,
    account: &LaunchAccount,
) -> Result<Vec<String>, BridgeError> {
    let adapter = ADAPTERS
        .iter()
        .find(|adapter| adapter.id == agent)
        .ok_or_else(|| {
            BridgeError::new(
                Code::Daemon(ErrorCode::InvalidArgument),
                format!("unknown agent '{agent}'"),
            )
            .with_hint("pick Shell or a custom command")
        })?;
    match adapter.bin {
        None => Ok(vec![default_shell.to_owned()]),
        Some(bin) => {
            let path = resolve(bin, path_var).ok_or_else(|| {
                BridgeError::new(
                    Code::Daemon(ErrorCode::InvalidArgument),
                    format!("{} '{bin}' was not found on PATH", adapter.label),
                )
                .with_hint("install it or pick Shell")
            })?;
            if let ("devin", true, Some(dir)) = (
                agent,
                crate::accounts::DEVIN_ACCOUNTS_SUPPORTED,
                &account.dir,
            ) {
                return Ok(devin_profile_argv(&path, dir));
            }
            #[cfg(not(windows))]
            let profile = if agent == "claude" {
                None
            } else {
                let folders = crate::handoff::Folders::from_env();
                match agent {
                    "codex" => account
                        .dir
                        .as_ref()
                        .or(folders.codex.as_ref())
                        .map(|dir| format!("CODEX_HOME={}", dir.display())),
                    "agy" => folders.agy.map(|dir| format!("AGY_DIR={}", dir.display())),
                    "devin" | "opencode" => folders
                        .data
                        .map(|dir| format!("XDG_DATA_HOME={}", dir.display())),
                    _ => None,
                }
            };
            #[cfg(windows)]
            let profile = None;
            if agent == "opencode" {
                return Ok(opencode_launch(&path, goko_home, profile));
            }
            // A named Claude or Codex account sets its folder variable through
            // `env`; the dir stays a single argv element even with spaces.
            // Windows has no `/usr/bin/env`: a named account there shares the
            // default environment (documented v1 degradation).
            #[cfg(not(windows))]
            let env_word = match (agent, account.dir.as_ref()) {
                ("claude", Some(dir)) => Some(format!("CLAUDE_CONFIG_DIR={}", dir.display())),
                _ => None,
            };
            if agent != "claude" {
                let mut argv = match profile {
                    Some(word) => vec!["/usr/bin/env".to_owned(), word],
                    None => Vec::new(),
                };
                argv.push(path.display().to_string());
                // A pane-local Codex backend owns its own rollout and writer
                // lock, so Stop can name the conversation it is showing.
                if agent == "codex" && supports_flag(&path, "--no-daemon") {
                    argv.push("--no-daemon".to_owned());
                } else if agent == "devin"
                    && crate::accounts::DEVIN_ACCOUNTS_SUPPORTED
                    && supports_flag(&path, "--process-model")
                {
                    argv.extend(["--process-model".to_owned(), "in-process".to_owned()]);
                }
                return Ok(argv);
            }

            let session_id = Uuid::new_v4().to_string();
            // A named account captures under its id; Default keeps the flat folder.
            // The id joins a path, so it must be a single safe component —
            // `resolve` normalizes stored ids, and this guards a
            // hand-constructed `LaunchAccount`.
            let usage_dir = goko_home.join("usage/claude");
            let usage_dir = if account.dir.is_some() {
                if !is_safe_account_id(&account.id) {
                    return Err(BridgeError::new(
                        Code::Daemon(ErrorCode::InvalidArgument),
                        format!("the account id '{}' cannot name a folder", account.id),
                    ));
                }
                usage_dir.join(&account.id)
            } else {
                usage_dir
            };
            fs::create_dir_all(&usage_dir).map_err(|error| {
                BridgeError::new(
                    Code::Storage,
                    format!("cannot create Claude usage directory: {error}"),
                )
                .with_hint("check permissions for GOKO_HOME")
            })?;
            let activity_dir = goko_home.join("activity/claude");
            fs::create_dir_all(&activity_dir).map_err(|error| {
                BridgeError::new(
                    Code::Storage,
                    format!("cannot create Claude activity directory: {error}"),
                )
                .with_hint("check permissions for GOKO_HOME")
            })?;
            // The statusline and hook commands are POSIX shell strings; on
            // Windows they are skipped (documented v1 degradation: no usage
            // capture or activity words there).
            #[cfg(not(windows))]
            let settings: Option<Value> = {
                let statusline = claude_statusline_command(
                    &usage_dir.join(format!("{session_id}.json")),
                    original_statusline,
                )?;
                let activity_file = activity_dir.join(&session_id);
                let hook = |word: &str| -> Result<Value, BridgeError> {
                    Ok(json!([{
                        "hooks": [{
                            "type": "command",
                            "command": claude_hook_command(&activity_file, word)?,
                        }]
                    }]))
                };
                Some(json!({
                    "statusLine": {
                        "type": "command",
                        "command": statusline,
                    },
                    "hooks": {
                        "UserPromptSubmit": hook("working")?,
                        "Notification": hook("waiting")?,
                        "Stop": hook("done")?,
                        "PostToolUse": hook("working")?,
                    }
                }))
            };
            #[cfg(windows)]
            let settings: Option<Value> = {
                let _ = (
                    original_statusline,
                    &usage_dir,
                    &activity_dir,
                    session_id.as_str(),
                );
                None
            };
            #[cfg(windows)]
            let mut argv: Vec<String> = Vec::new();
            #[cfg(not(windows))]
            let mut argv = match env_word {
                Some(word) => vec!["/usr/bin/env".to_owned(), word],
                None => Vec::new(),
            };
            #[cfg(windows)]
            argv.push(path.display().to_string());
            #[cfg(not(windows))]
            argv.push(path.display().to_string());
            argv.extend(["--session-id".to_owned(), session_id]);
            if let Some(settings) = settings {
                argv.extend(["--settings".to_owned(), settings.to_string()]);
            }
            Ok(argv)
        }
    }
}

pub fn original_statusline(settings_path: &Path) -> Option<String> {
    let settings: Value = serde_json::from_str(&fs::read_to_string(settings_path).ok()?).ok()?;
    settings
        .pointer("/statusLine/command")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// OpenCode launches through Goko's own TUI channel, which reports the route
/// the pane is showing; without one (a user `OPENCODE_TUI_CONFIG`, Windows)
/// it launches plainly and cannot resume in place.
#[cfg(not(windows))]
fn opencode_launch(binary: &Path, goko_home: &Path, profile: Option<String>) -> Vec<String> {
    let mut argv: Vec<String> = profile.into_iter().collect();
    if let Some(channel) = crate::opencode::channel(goko_home) {
        argv.extend(channel.env_words());
    }
    if !argv.is_empty() {
        argv.insert(0, "/usr/bin/env".to_owned());
    }
    argv.push(binary.display().to_string());
    argv
}

#[cfg(windows)]
fn opencode_launch(binary: &Path, _goko_home: &Path, _profile: Option<String>) -> Vec<String> {
    vec![binary.display().to_string()]
}

/// Whether `binary --help` lists `flag`, so Goko only passes a word the
/// installed CLI understands. Bounded: a probe that hangs means no.
fn supports_flag(binary: &Path, flag: &str) -> bool {
    use std::io::Read;
    use std::process::Stdio;
    use std::sync::mpsc;
    let Ok(mut child) = std::process::Command::new(binary)
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let Some(mut stdout) = child.stdout.take() else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        let _ = tx.send(text);
    });
    let text = rx
        .recv_timeout(std::time::Duration::from_millis(750))
        .unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    // A killed wrapper's child can hold the pipe open: never wait on it.
    drop(reader);
    text.contains(flag)
}

// Compiled everywhere: its callers sit behind DEVIN_ACCOUNTS_SUPPORTED, a runtime
// constant that is false on Windows.
pub(crate) fn devin_profile_argv(binary: &Path, dir: &Path) -> Vec<String> {
    vec![
        "/usr/bin/env".to_owned(),
        "-u".to_owned(),
        "WINDSURF_API_KEY".to_owned(),
        format!("XDG_DATA_HOME={}", dir.display()),
        format!("XDG_CONFIG_HOME={}", dir.join("config").display()),
        // Keep named sessions out of the ambient account's usage cache.
        format!("XDG_CACHE_HOME={}", dir.join("cache").display()),
        binary.display().to_string(),
        "--process-model".to_owned(),
        "in-process".to_owned(),
    ]
}

#[cfg(not(windows))]
fn claude_statusline_command(path: &Path, original: Option<&str>) -> Result<String, BridgeError> {
    let quote = |value: &str| shell_quote(value, "statusline");
    let path = quote(&path.display().to_string())?;
    Ok(match original {
        Some(command) => format!("tee {path} | sh -c {}", quote(command)?),
        None => format!("tee {path} >/dev/null"),
    })
}

/// A Claude event hook: write `word` to `path`, print nothing, always exit 0.
#[cfg(not(windows))]
fn claude_hook_command(path: &Path, word: &str) -> Result<String, BridgeError> {
    let path = shell_quote(&path.display().to_string(), "activity hook")?;
    Ok(format!("printf %s {word} >{path} 2>/dev/null; exit 0"))
}

#[cfg(not(windows))]
fn shell_quote(value: &str, what: &str) -> Result<String, BridgeError> {
    shlex::try_quote(value)
        .map(|value| value.into_owned())
        .map_err(|_| {
            BridgeError::new(
                Code::Daemon(ErrorCode::InvalidArgument),
                format!("Claude {what} command cannot be shell-quoted"),
            )
        })
}

/// Split a shell command line into words — quoting and escapes honoured,
/// `None` when the line is empty or cannot be parsed. For launching a
/// trusted generated command (like `accounts::sign_in_launch`'s), which a
/// plain `split_whitespace` would break on a quoted path.
pub fn shell_words(command: &str) -> Option<Vec<String>> {
    shlex::split(command).filter(|words| !words.is_empty())
}

/// The first `name` under `path_var` that is an executable file. Windows
/// also tries the `PATHEXT` variants (`claude` finds `claude.cmd`).
pub(crate) fn resolve(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path_var?).find_map(|dir| {
        let direct = dir.join(name);
        if executable(&direct) {
            return Some(fs::canonicalize(&direct).unwrap_or(direct));
        }
        #[cfg(windows)]
        {
            for extension in std::env::var("PATHEXT")
                .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned())
                .split(';')
            {
                let hit = dir.join(format!("{name}{extension}"));
                if executable(&hit) {
                    return Some(fs::canonicalize(&hit).unwrap_or(hit));
                }
            }
        }
        None
    })
}

fn executable(path: &Path) -> bool {
    crate::platform::is_executable(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// A `PATH` value naming `dirs` in order, each created under `dir`.
    fn path_var(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs.iter().map(|dir| dir.as_os_str())).unwrap()
    }

    #[cfg(unix)]
    fn fake_bin(dir: &TempDir, name: &str, mode: u32) -> PathBuf {
        let file = dir.path().join(name);
        fs::write(&file, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
        file
    }

    #[cfg(unix)]
    #[test]
    fn a_found_agent_is_available_with_its_resolved_path() {
        let dir = TempDir::new("agents-hit");
        let bin = fake_bin(&dir, "claude", 0o755);
        let path = path_var(&[dir.path()]);

        let agents = discover(Some(&path), "/bin/zsh");

        let claude = agents.iter().find(|agent| agent.id == "claude").unwrap();
        assert!(claude.available);
        assert_eq!(
            claude.path.as_deref(),
            Some(fs::canonicalize(&bin).unwrap().to_str().unwrap())
        );
    }

    #[test]
    fn an_absent_agent_is_unavailable_and_shell_is_always_available() {
        let dir = TempDir::new("agents-miss");
        let path = path_var(&[dir.path()]);

        let agents = discover(Some(&path), "/bin/zsh");

        let codex = agents.iter().find(|agent| agent.id == "codex").unwrap();
        assert!(!codex.available);
        assert_eq!(codex.path, None);
        let shell = agents.iter().find(|agent| agent.id == "shell").unwrap();
        assert!(shell.available);
        assert_eq!(shell.path.as_deref(), Some("/bin/zsh"));
    }

    #[cfg(unix)]
    #[test]
    fn a_non_executable_file_does_not_count_and_the_first_hit_wins() {
        let dir = TempDir::new("agents-order");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let plain = first.join("codex");
        fs::write(&plain, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).unwrap();
        let exec = second.join("codex");
        fs::write(&exec, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&exec, fs::Permissions::from_mode(0o755)).unwrap();
        let path = path_var(&[&first, &second]);

        let resolved = resolve("codex", Some(&path)).unwrap();

        assert_eq!(resolved, fs::canonicalize(&exec).unwrap());
    }

    /// A fake login shell: runs the probe's command after printing rc noise.
    #[cfg(unix)]
    fn fake_shell(dir: &Path, body: &str) -> String {
        let shell = dir.join("fake-sh");
        fs::write(&shell, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        shell.display().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn the_login_shell_path_skips_rc_noise() {
        let dir = TempDir::new("agents-login-path");
        // `$2` is the probe's command (`-ilc` is `$1`); PATH is what it prints.
        let shell = fake_shell(dir.path(), "echo welcome; PATH=/opt/a:/opt/b; eval \"$2\"");
        let path = login_shell_path(&shell, std::time::Duration::from_secs(5));
        assert_eq!(path.as_deref(), Some("/opt/a:/opt/b"));
    }

    #[cfg(unix)]
    #[test]
    fn a_hanging_login_shell_times_out_and_is_ended() {
        let dir = TempDir::new("agents-login-path-slow");
        let marker = dir.path().join("still-running");
        // The rc "work" is a child of the shell: the timeout must end it too.
        let shell = fake_shell(
            dir.path(),
            &format!("(sleep 2; touch '{}') & sleep 30", marker.display()),
        );
        let started = std::time::Instant::now();
        let path = login_shell_path(&shell, std::time::Duration::from_millis(300));
        assert_eq!(path, None);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        std::thread::sleep(std::time::Duration::from_millis(2500));
        assert!(!marker.exists(), "the rc's child outlived the timeout");
    }

    #[cfg(unix)]
    #[test]
    fn a_codex_pane_runs_locally_only_when_the_cli_supports_it() {
        let dir = TempDir::new("agents-codex-local");
        let bin = dir.path().join("codex");
        fs::write(&bin, "#!/bin/sh\necho 'Usage: codex [OPTIONS]'\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let path = path_var(&[dir.path()]);
        let argv = argv_for("codex", Some(&path), "/bin/zsh", dir.path(), None).unwrap();
        assert_eq!(
            argv.last(),
            Some(&fs::canonicalize(&bin).unwrap().display().to_string())
        );
        if let Some(dir) = crate::accounts::default_dir("codex") {
            assert_eq!(
                crate::handoff::launch_env(&argv)
                    .get("CODEX_HOME")
                    .map(Path::new),
                Some(dir.as_path())
            );
        }

        fs::write(
            &bin,
            "#!/bin/sh\necho 'Usage: codex [OPTIONS]'\necho '  --no-daemon  Run without the shared server'\n",
        )
        .unwrap();
        let argv = argv_for("codex", Some(&path), "/bin/zsh", dir.path(), None).unwrap();
        assert!(argv.ends_with(&[
            fs::canonicalize(&bin).unwrap().display().to_string(),
            "--no-daemon".to_owned()
        ]));
        // A named account keeps its `env` words ahead of the binary.
        let account = crate::accounts::LaunchAccount {
            id: "work".into(),
            dir: Some(dir.path().to_path_buf()),
        };
        let argv =
            argv_for_account("codex", Some(&path), "/bin/zsh", dir.path(), None, &account).unwrap();
        assert_eq!(argv[0], "/usr/bin/env");
        assert!(argv[1].starts_with("CODEX_HOME="));
        assert_eq!(argv.last().unwrap(), "--no-daemon");
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_help_probe_does_not_add_an_unknown_flag() {
        let dir = TempDir::new("agents-codex-hang");
        let bin = dir.path().join("codex");
        fs::write(&bin, "#!/bin/sh\nsleep 5\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let path = path_var(&[dir.path()]);
        let started = std::time::Instant::now();
        let argv = argv_for("codex", Some(&path), "/bin/zsh", dir.path(), None).unwrap();
        assert_eq!(
            argv.last(),
            Some(&fs::canonicalize(&bin).unwrap().display().to_string())
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn argv_for_resolves_a_present_binary_and_rejects_a_missing_or_unknown_one() {
        let dir = TempDir::new("agents-argv");
        fake_bin(&dir, "opencode", 0o755);
        let path = path_var(&[dir.path()]);

        // Goko's own state directory is not the one holding the binary: a
        // channel is a folder beside `opencode/`, never the executable.
        let home = TempDir::new("agents-argv-home");
        let argv = argv_for("opencode", Some(&path), "/bin/zsh", home.path(), None).unwrap();
        assert!(argv.last().unwrap().ends_with("/opencode"));
        // A pane Goko launches carries its own route channel, unless the
        // user's own TUI config is set in the environment.
        if std::env::var_os(crate::opencode::TUI_CONFIG_VAR).is_none() {
            assert_eq!(argv[0], "/usr/bin/env");
            assert!(crate::opencode::channel_of(&argv).is_some());
        }

        let missing = argv_for("codex", Some(&path), "/bin/zsh", dir.path(), None).unwrap_err();
        assert_eq!(missing.code, Code::Daemon(ErrorCode::InvalidArgument));
        assert!(missing.hint.unwrap().contains("Shell"));

        let unknown = argv_for("emacs", Some(&path), "/bin/zsh", dir.path(), None).unwrap_err();
        assert_eq!(unknown.code, Code::Daemon(ErrorCode::InvalidArgument));

        assert_eq!(
            argv_for("shell", Some(&path), "/bin/fish", dir.path(), None).unwrap(),
            vec!["/bin/fish".to_owned()]
        );

        let codex_dir = TempDir::new("agents-codex");
        let codex_bin = fake_bin(&codex_dir, "codex", 0o755);
        let codex_path = path_var(&[codex_dir.path()]);
        let argv = argv_for("codex", Some(&codex_path), "/bin/zsh", dir.path(), None).unwrap();
        assert_eq!(
            argv.last(),
            Some(&fs::canonicalize(codex_bin).unwrap().display().to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn no_path_var_means_nothing_is_found() {
        let agents = discover(None, "/bin/zsh");
        assert!(agents
            .iter()
            .all(|agent| agent.available == (agent.id == "shell")));
        assert!(argv_for("claude", None, "/bin/zsh", Path::new("/tmp"), None).is_err());
        // Sanity check that OsStr bytes flow through: a non-UTF8 dir is still scanned.
        let weird = OsStr::from_bytes(b"\xffdir");
        assert!(resolve("claude", Some(weird)).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn claude_argv_has_a_v4_session_id_and_capture_settings() {
        let dir = TempDir::new("agents-claude");
        let bin = fake_bin(&dir, "claude", 0o755);
        let path = path_var(&[dir.path()]);

        let argv = argv_for("claude", Some(&path), "/bin/zsh", dir.path(), None).unwrap();

        assert_eq!(argv.len(), 5);
        assert_eq!(
            argv[0],
            fs::canonicalize(bin).unwrap().display().to_string()
        );
        assert_eq!(argv[1], "--session-id");
        let id = Uuid::parse_str(&argv[2]).unwrap();
        assert_eq!(id.get_version_num(), 4);
        assert_eq!(argv[3], "--settings");
        let settings: Value = serde_json::from_str(&argv[4]).unwrap();
        let capture = settings
            .pointer("/statusLine/command")
            .unwrap()
            .as_str()
            .unwrap();
        assert!(dir.path().join("usage/claude").is_dir());
        assert!(capture.contains(&format!("usage/claude/{id}.json")));
        assert_eq!(settings.pointer("/statusLine/type").unwrap(), "command");
        assert_eq!(
            shlex::split(capture).unwrap(),
            vec![
                "tee".to_owned(),
                dir.path()
                    .join("usage/claude")
                    .join(format!("{id}.json"))
                    .display()
                    .to_string(),
                ">/dev/null".to_owned(),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn claude_argv_injects_activity_hooks_for_the_session() {
        let dir = TempDir::new("agents-claude-hooks");
        fake_bin(&dir, "claude", 0o755);
        let path = path_var(&[dir.path()]);

        let argv = argv_for("claude", Some(&path), "/bin/zsh", dir.path(), None).unwrap();
        let id = &argv[2];
        let settings: Value = serde_json::from_str(&argv[4]).unwrap();
        let file = dir.path().join("activity/claude").join(id);

        assert!(dir.path().join("activity/claude").is_dir());
        for (event, word) in [
            ("UserPromptSubmit", "working"),
            ("Notification", "waiting"),
            ("Stop", "done"),
            ("PostToolUse", "working"),
        ] {
            let hook = settings
                .pointer(&format!("/hooks/{event}/0/hooks/0"))
                .unwrap_or_else(|| panic!("missing hook for {event}"));
            assert_eq!(hook.pointer("/type").unwrap(), "command");
            let command = hook.pointer("/command").unwrap().as_str().unwrap();
            assert!(
                command.starts_with(&format!("printf %s {word} >"))
                    && command.contains(&file.display().to_string())
                    && command.ends_with(" 2>/dev/null; exit 0"),
                "unexpected hook command for {event}: {command}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn claude_activity_hook_writes_its_word_and_always_exits_zero() {
        let dir = TempDir::new("agents-claude-hook-run");
        fake_bin(&dir, "claude", 0o755);
        let path = path_var(&[dir.path()]);
        let home = dir.path().join("goko home");
        fs::create_dir_all(&home).unwrap();

        let argv = argv_for("claude", Some(&path), "/bin/zsh", &home, None).unwrap();
        let settings: Value = serde_json::from_str(&argv[4]).unwrap();
        let command = settings
            .pointer("/hooks/Stop/0/hooks/0/command")
            .unwrap()
            .as_str()
            .unwrap();

        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .output()
            .unwrap();

        assert_eq!(output.status.code(), Some(0));
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
        assert_eq!(
            fs::read_to_string(home.join("activity/claude").join(&argv[2])).unwrap(),
            "done"
        );
    }

    #[cfg(unix)]
    #[test]
    fn claude_statusline_preserves_a_quoted_original_command() {
        let dir = TempDir::new("agents-claude-original");
        let bin = fake_bin(&dir, "claude", 0o755);
        let path = path_var(&[dir.path()]);
        let original = "my tool --message 'it's ready'";

        let argv = argv_for(
            "claude",
            Some(&path),
            "/bin/zsh",
            dir.path(),
            Some(original),
        )
        .unwrap();
        let id = &argv[2];
        let settings: Value = serde_json::from_str(&argv[4]).unwrap();
        let command = settings
            .pointer("/statusLine/command")
            .unwrap()
            .as_str()
            .unwrap();

        assert_eq!(
            argv[0],
            fs::canonicalize(bin).unwrap().display().to_string()
        );
        assert_eq!(
            shlex::split(command).unwrap(),
            vec![
                "tee".to_owned(),
                dir.path()
                    .join("usage/claude")
                    .join(format!("{id}.json"))
                    .display()
                    .to_string(),
                "|".to_owned(),
                "sh".to_owned(),
                "-c".to_owned(),
                original.to_owned(),
            ]
        );
    }

    #[test]
    fn original_statusline_is_read_only_from_the_user_settings_file() {
        let dir = TempDir::new("agents-settings");
        let settings = dir.path().join("settings.json");

        fs::write(&settings, r#"{"statusLine":{"command":"my statusline"}}"#).unwrap();
        assert_eq!(
            original_statusline(&settings).as_deref(),
            Some("my statusline")
        );

        fs::write(&settings, "not json").unwrap();
        assert_eq!(original_statusline(&settings), None);

        fs::remove_file(&settings).unwrap();
        assert_eq!(original_statusline(&settings), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_named_claude_account_prefixes_env_and_captures_under_its_id() {
        let dir = TempDir::new("agents-claude-acct");
        let bin = fake_bin(&dir, "claude", 0o755);
        let path = path_var(&[dir.path()]);
        let goko_home = dir.path().join("goko-home");
        fs::create_dir_all(&goko_home).unwrap();
        // The space proves the dir stays one argv element.
        let account_dir = dir.path().join("account dir");
        fs::create_dir_all(&account_dir).unwrap();
        let account = LaunchAccount {
            id: "work".into(),
            dir: Some(account_dir.clone()),
        };

        let argv = argv_for_account(
            "claude",
            Some(&path),
            "/bin/zsh",
            &goko_home,
            None,
            &account,
        )
        .unwrap();

        assert_eq!(argv.len(), 7);
        assert_eq!(argv[0], "/usr/bin/env");
        assert_eq!(
            argv[1],
            format!("CLAUDE_CONFIG_DIR={}", account_dir.display())
        );
        assert_eq!(
            argv[2],
            fs::canonicalize(bin).unwrap().display().to_string()
        );
        assert_eq!(argv[3], "--session-id");
        let id = Uuid::parse_str(&argv[4]).unwrap();
        assert_eq!(id.get_version_num(), 4);
        assert_eq!(argv[5], "--settings");
        let settings: Value = serde_json::from_str(&argv[6]).unwrap();
        let capture = settings
            .pointer("/statusLine/command")
            .unwrap()
            .as_str()
            .unwrap();
        assert!(capture.contains(&format!("usage/claude/work/{id}.json")));
        assert!(goko_home.join("usage/claude/work").is_dir());
        // The activity file path is unchanged: activity/claude/<session-id>.
        let hook = settings
            .pointer("/hooks/Stop/0/hooks/0/command")
            .unwrap()
            .as_str()
            .unwrap();
        assert!(hook.contains(
            &goko_home
                .join("activity/claude")
                .join(&argv[4])
                .display()
                .to_string()
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_named_codex_account_prefixes_env_with_its_home() {
        let dir = TempDir::new("agents-codex-acct");
        let bin = fake_bin(&dir, "codex", 0o755);
        let path = path_var(&[dir.path()]);
        let account_dir = dir.path().join("codex account");
        fs::create_dir_all(&account_dir).unwrap();
        let account = LaunchAccount {
            id: "work".into(),
            dir: Some(account_dir.clone()),
        };

        let argv =
            argv_for_account("codex", Some(&path), "/bin/zsh", dir.path(), None, &account).unwrap();

        assert_eq!(
            argv,
            vec![
                "/usr/bin/env".to_owned(),
                format!("CODEX_HOME={}", account_dir.display()),
                fs::canonicalize(bin).unwrap().display().to_string(),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn opencode_agy_and_shell_ignore_a_named_account() {
        let dir = TempDir::new("agents-other-acct");
        fake_bin(&dir, "opencode", 0o755);
        fake_bin(&dir, "agy", 0o755);
        let path = path_var(&[dir.path()]);
        let account_dir = dir.path().join("account dir");
        fs::create_dir_all(&account_dir).unwrap();
        let named = LaunchAccount {
            id: "work".into(),
            dir: Some(account_dir),
        };

        for agent in ["opencode", "agy"] {
            let default = argv_for(agent, Some(&path), "/bin/zsh", dir.path(), None).unwrap();
            let launched =
                argv_for_account(agent, Some(&path), "/bin/zsh", dir.path(), None, &named).unwrap();
            assert_eq!(launched, default, "{agent}");
        }
        assert_eq!(
            argv_for_account("shell", Some(&path), "/bin/fish", dir.path(), None, &named).unwrap(),
            vec!["/bin/fish".to_owned()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_malformed_launch_account_cannot_escape_goko_home() {
        let dir = TempDir::new("agents-claude-escape");
        fake_bin(&dir, "claude", 0o755);
        let path = path_var(&[dir.path()]);
        let goko_home = dir.path().join("goko-home");
        fs::create_dir_all(&goko_home).unwrap();
        let account_dir = dir.path().join("account");
        fs::create_dir_all(&account_dir).unwrap();

        for bad_id in ["../../../escaped", "../x", "x/y", "/abs", "..", "a\\b"] {
            let account = LaunchAccount {
                id: bad_id.into(),
                dir: Some(account_dir.clone()),
            };
            let error = argv_for_account(
                "claude",
                Some(&path),
                "/bin/zsh",
                &goko_home,
                None,
                &account,
            )
            .unwrap_err();
            assert_eq!(
                error.code,
                Code::Daemon(ErrorCode::InvalidArgument),
                "id {bad_id:?}"
            );
        }

        // Nothing escaped beside `goko-home`, and no usage dir was created.
        assert!(!dir.path().join("escaped").exists());
        assert!(!dir.path().join("x").exists());
        assert!(!goko_home.join("usage").exists());
        // A named account with a safe id still launches normally.
        let account = LaunchAccount {
            id: "work".into(),
            dir: Some(account_dir),
        };
        assert!(argv_for_account(
            "claude",
            Some(&path),
            "/bin/zsh",
            &goko_home,
            None,
            &account,
        )
        .is_ok());
    }
}
