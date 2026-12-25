//! Read-only, best-effort diagnostics. Shared stores alone never identify a process's session.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use protocol::session::{SessionInfo, SessionState};

use crate::handoff::{source_profile, Folders};
use crate::subagents::{descendants, ProcessRow, SubagentMap};

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub rss_kib: HashMap<u32, u64>,
    /// Each process's CPU time so far, in milliseconds: two snapshots give
    /// the share of a core it used between them.
    pub cpu_ms: HashMap<u32, u64>,
    /// When the process table was read, Unix epoch milliseconds.
    pub sampled_ms: i64,
    pub trees: HashMap<String, Vec<u32>>,
    pub identities: HashMap<String, Result<Identity, String>>,
}

/// One read of the process table: every process with its parent and
/// command, and the memory and CPU time of those the platform reported.
#[derive(Clone, Debug, Default)]
pub struct ProcessTable {
    pub rows: Vec<ProcessRow>,
    pub rss_kib: HashMap<u32, u64>,
    pub cpu_ms: HashMap<u32, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub agent: String,
    pub id: String,
    pub source: String,
}

/// Parses `ps -o pid=,ppid=,rss=,time=,command=`: `ps` reports RSS in KiB
/// on macOS and Linux. Keep commands intact after the four columns.
pub fn parse_processes(text: &str) -> ProcessTable {
    let mut table = ProcessTable::default();
    for line in text.lines() {
        let mut rest = line.trim();
        let mut word = || {
            let (word, tail) = rest.split_once(char::is_whitespace)?;
            rest = tail.trim_start();
            Some(word)
        };
        let number = |w: Option<&str>| w?.parse::<u64>().ok();
        let (pid, ppid, kib) = (number(word()), number(word()), number(word()));
        let cpu = word().and_then(parse_cpu_time);
        let (Some(pid), Some(ppid), Some(kib), Some(cpu)) = (pid, ppid, kib, cpu) else {
            continue;
        };
        let (Ok(pid), Ok(ppid)) = (u32::try_from(pid), u32::try_from(ppid)) else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        table.rows.push(ProcessRow {
            pid,
            ppid,
            command: rest.to_owned(),
        });
        table.rss_kib.insert(pid, kib);
        table.cpu_ms.insert(pid, cpu);
    }
    table
}

/// `ps`'s cumulative CPU time in milliseconds: `[[dd-]hh:]mm:ss[.cc]`
/// (macOS writes `m:ss.cc`, Linux `[dd-]hh:mm:ss`).
pub fn parse_cpu_time(text: &str) -> Option<u64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, text),
    };
    let mut parts = clock.rsplit(':');
    let seconds: f64 = parts.next()?.parse().ok()?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let mut total = seconds;
    for unit in [60.0, 3600.0] {
        match parts.next() {
            Some(part) => total += part.parse::<u64>().ok()? as f64 * unit,
            None => break,
        }
    }
    if parts.next().is_some() {
        return None;
    }
    Some(days * 86_400_000 + (total * 1000.0).round() as u64)
}

pub fn sample(
    sessions: &[SessionInfo],
    table: &ProcessTable,
    agents: &SubagentMap,
    inspect: &[String],
) -> Snapshot {
    let rows = table.rows.as_slice();
    let mut snapshot = Snapshot {
        rss_kib: table.rss_kib.clone(),
        cpu_ms: table.cpu_ms.clone(),
        sampled_ms: now_ms(),
        ..Default::default()
    };
    for session in sessions.iter().filter(|s| live(s.state)) {
        let key = session.id.as_uuid().to_string();
        let Some(root) = session.pid.filter(|pid| snapshot.rss_kib.contains_key(pid)) else {
            continue;
        };
        let mut pids = HashSet::from([root]);
        pids.extend(descendants(rows, root).iter().map(|p| p.pid));
        // Include attributed tools below a shared Codex app-server, without charging the server.
        for agent in agents.get(&key).into_iter().flatten() {
            pids.insert(agent.pid);
            pids.extend(descendants(rows, agent.pid).iter().map(|p| p.pid));
        }
        snapshot.trees.insert(key, pids.into_iter().collect());
    }
    // `ps` gives Linux CPU time in whole seconds, too coarse for a 2 s
    // sample: the kernel's own clock ticks refine the processes shown.
    // Only those values are kept, so a whole-second reading is never
    // compared with a tick one.
    #[cfg(target_os = "linux")]
    {
        let shown: HashSet<u32> = snapshot.trees.values().flatten().copied().collect();
        snapshot.cpu_ms = shown
            .into_iter()
            .filter_map(|pid| Some((pid, linux_cpu_ms(pid)?)))
            .collect();
    }

    let inspected_pids: HashSet<u32> = inspect
        .iter()
        .filter_map(|key| snapshot.trees.get(key))
        .flatten()
        .copied()
        .collect();
    let files = open_files(&inspected_pids);
    for session in sessions
        .iter()
        .filter(|s| inspect.contains(&s.id.as_uuid().to_string()))
    {
        let key = session.id.as_uuid().to_string();
        snapshot
            .identities
            .insert(key.clone(), identity(session, rows, &files));
    }
    snapshot
}

pub fn live(state: SessionState) -> bool {
    !matches!(state, SessionState::Exited | SessionState::Failed)
}

/// A Stop sample proves the current conversation, not the ID in launch argv.
pub fn capture_for_stop(
    session: &SessionInfo,
    rows: &[ProcessRow],
    folders: &Folders,
    checkout: &Path,
) -> Result<Identity, String> {
    let root = session.pid.ok_or("Session has no process ID")?;
    if !live(session.state) || !rows.iter().any(|row| row.pid == root) {
        return Err("the pane has no live process to sample".into());
    }
    let kind = agent(&session.argv).ok_or("this pane has no recognized agent")?;
    // Antigravity does not expose a saved worktree path. Bind its live
    // presence proof to the worktree the daemon reports for this pane.
    if kind == "agy" {
        let cwd = Path::new(&session.cwd).canonicalize().ok();
        if cwd.is_none() || cwd != checkout.canonicalize().ok() {
            return Err("Antigravity is no longer running in the original checkout".into());
        }
    }
    let profile = source_profile(kind, &session.argv, folders)
        .ok_or("the pane's original profile is unavailable")?;
    let files = if kind == "opencode" {
        HashMap::new()
    } else {
        open_files(&HashSet::from([root]))
    };
    find_identity(session, rows, &files, Some(&profile))
}

/// Windows has no `ps`: the Tool Help snapshot lists every process with its
/// parent and executable name, and the processes under `roots` are opened
/// for their working set and CPU time (opening every process each sample
/// would cost far more than the panel shows). The executable name stands in
/// for the command line, which Windows keeps in the other process's memory.
#[cfg(windows)]
pub fn windows_process_table(roots: &[u32]) -> ProcessTable {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let mut table = ProcessTable::default();
    // SAFETY: every handle opened here is checked and closed in this
    // function, and every out-pointer is a live, correctly sized local.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return table;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let command = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if !command.is_empty() {
                table.rows.push(ProcessRow {
                    pid: entry.th32ProcessID,
                    ppid: entry.th32ParentProcessID,
                    command,
                });
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);

        let mut wanted: HashSet<u32> = roots.iter().copied().collect();
        for root in roots {
            wanted.extend(descendants(&table.rows, *root).iter().map(|p| p.pid));
        }
        for pid in wanted {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                continue;
            }
            let mut memory = PROCESS_MEMORY_COUNTERS {
                cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                ..Default::default()
            };
            if K32GetProcessMemoryInfo(process, &mut memory, memory.cb) != 0 {
                table
                    .rss_kib
                    .insert(pid, (memory.WorkingSetSize / 1024) as u64);
            }
            let zero = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
            if GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) != 0 {
                // FILETIME counts 100-nanosecond intervals.
                let ticks =
                    |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
                table
                    .cpu_ms
                    .insert(pid, (ticks(kernel) + ticks(user)) / 10_000);
            }
            CloseHandle(process);
        }
    }
    table
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// `utime + stime` from `/proc/<pid>/stat`, in milliseconds.
#[cfg(target_os = "linux")]
fn linux_cpu_ms(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name may hold spaces and parentheses: fields follow the last `)`.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    // SAFETY: sysconf reads a constant and has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let hz = u64::try_from(hz).ok().filter(|hz| *hz > 0)?;
    Some(ticks * 1000 / hz)
}

/// The share of one core the sessions' processes used between two
/// snapshots, in percent (a busy multi-threaded agent can pass 100).
/// Processes seen only in `next` started inside the window and are left
/// out rather than charged their whole life; `None` when a session has no
/// tree in `next` or the window is too short to tell.
pub fn cpu_percent(prev: &Snapshot, next: &Snapshot, sessions: &[String]) -> Option<f64> {
    let window = next.sampled_ms.checked_sub(prev.sampled_ms)?;
    if window < 200 {
        return None;
    }
    let mut seen = HashSet::new();
    let mut used = 0_u64;
    for key in sessions {
        for pid in next.trees.get(key)? {
            if !seen.insert(*pid) {
                continue;
            }
            let (Some(before), Some(after)) = (prev.cpu_ms.get(pid), next.cpu_ms.get(pid)) else {
                continue;
            };
            // A lower count is another process that reused the PID.
            used += after.checked_sub(*before).unwrap_or(0);
        }
    }
    Some(used as f64 * 100.0 / window as f64)
}

/// Sum the union, so overlapping panes and attributed tools are counted once.
pub fn memory_kib(snapshot: &Snapshot, sessions: &[String]) -> Option<u64> {
    let mut seen = HashSet::new();
    let mut sum = 0_u64;
    for key in sessions {
        for pid in snapshot.trees.get(key)? {
            if seen.insert(*pid) {
                sum = sum.checked_add(*snapshot.rss_kib.get(pid)?)?;
            }
        }
    }
    Some(sum)
}

fn agent(argv: &[String]) -> Option<&'static str> {
    let first = argv.first()?;
    let program = if Path::new(first).file_name()? == "env" {
        let mut args = argv.iter().skip(1);
        loop {
            let word = args.next()?;
            if word == "-u" {
                args.next()?;
            } else if !word.contains('=') {
                break word;
            }
        }
    } else {
        first
    };
    match Path::new(program).file_stem()?.to_str()? {
        "claude" => Some("claude"),
        "codex" => Some("codex"),
        "opencode" => Some("opencode"),
        "devin" => Some("devin"),
        "agy" => Some("agy"),
        "node" | "bun" => agent(&argv[1..]),
        _ => None,
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn launch_id(kind: &str, argv: &[String]) -> Option<String> {
    let flags: &[&str] = match kind {
        "claude" => &["--session-id", "--resume", "-r"],
        "codex" => &["resume"],
        "opencode" => &["--session", "-s"],
        "devin" => &["--resume", "-r"],
        "agy" => &["--conversation"],
        _ => return None,
    };
    let args: Vec<_> = argv.iter().take_while(|arg| arg.as_str() != "--").collect();
    for (i, arg) in args.iter().enumerate() {
        if flags.contains(&arg.as_str()) {
            let id = args.get(i + 1)?;
            return valid_id(id).then(|| id.to_string());
        }
        if let Some((flag, id)) = arg.split_once('=') {
            if flags.contains(&flag) && valid_id(id) {
                return Some(id.to_owned());
            }
        }
    }
    None
}

/// The conversation ID recorded in a launch's argv, for a session that is no
/// longer running: its process files are gone, so this is the only evidence.
pub fn launch_identity(argv: &[String]) -> Option<Identity> {
    let kind = agent(argv)?;
    Some(Identity {
        agent: kind.into(),
        id: launch_id(kind, argv)?,
        source: "Launch ID; may change inside the CLI".into(),
    })
}

fn identity(
    session: &SessionInfo,
    rows: &[ProcessRow],
    files: &HashMap<u32, Vec<PathBuf>>,
) -> Result<Identity, String> {
    find_identity(session, rows, files, None)
}

fn find_identity(
    session: &SessionInfo,
    rows: &[ProcessRow],
    files: &HashMap<u32, Vec<PathBuf>>,
    stop_profile: Option<&Path>,
) -> Result<Identity, String> {
    if !live(session.state) {
        return Err("Session is not running; current agent ID is unavailable".into());
    }
    let root = session.pid.ok_or("Session has no process ID")?;
    let kind = agent(&session.argv);
    let mut processes: Vec<(u32, Vec<String>)> = vec![(root, session.argv.clone())];
    processes.extend(
        descendants(rows, root)
            .iter()
            .filter_map(|row| shlex::split(&row.command).map(|argv| (row.pid, argv))),
    );
    // OpenCode's conversation is its TUI's active route, reported to Goko's
    // own per-launch channel; nothing it holds open names it.
    if kind == Some("opencode") {
        let pids: HashSet<u32> = processes.iter().map(|(pid, _)| *pid).collect();
        return opencode_identity(session, &pids, stop_profile.is_some());
    }
    let mut candidates = Vec::new();
    let mut has_agent = kind.is_some();
    for (pid, argv) in &processes {
        let Some(process_kind) = agent(argv) else {
            continue;
        };
        // A nested tool agent has its own conversation, not the parent CLI's.
        if kind.is_some_and(|kind| kind != process_kind) {
            continue;
        }
        has_agent = true;
        for file in files.get(pid).into_iter().flatten() {
            if stop_profile.is_some_and(|profile| !in_profile(process_kind, file, profile)) {
                continue;
            }
            if let Some(id) = file_id(process_kind, file) {
                candidates.push(Identity {
                    agent: process_kind.into(),
                    id,
                    source: "PID-linked session file".into(),
                });
            }
        }
    }
    candidates.sort_by(|a, b| (&a.agent, &a.id).cmp(&(&b.agent, &b.id)));
    candidates.dedup_by(|a, b| a.agent == b.agent && a.id == b.id);
    match candidates.len() {
        1 => return Ok(candidates.remove(0)),
        0 => {}
        _ => return Err("Multiple agent sessions; active conversation ID is unknown".into()),
    }
    if let (None, Some(identity)) = (stop_profile, launch_identity(&session.argv)) {
        return Ok(identity);
    }
    Err(if has_agent {
        "No PID-linked ID; shared session lists are ambiguous".into()
    } else {
        "Shell has no agent conversation ID".into()
    })
}

fn in_profile(kind: &str, file: &Path, profile: &Path) -> bool {
    let roots: &[&str] = match kind {
        "codex" => &["sessions", "thread-writer-locks"],
        "devin" => &["devin/cli/session_locks"],
        "agy" => &["presence"],
        _ => return false,
    };
    let Ok(file) = file.canonicalize() else {
        return false;
    };
    roots.iter().any(|root| {
        profile
            .join(root)
            .canonicalize()
            .is_ok_and(|dir| file.starts_with(dir))
    })
}

fn file_id(kind: &str, path: &Path) -> Option<String> {
    let parent = path.parent()?;
    let stem = path.file_stem()?.to_str()?;
    let uuid = |id: &str| uuid::Uuid::parse_str(id).ok().map(|id| id.to_string());
    match kind {
        "claude" if path.extension()? == "jsonl" && parent.parent()?.file_name()? == "projects" => {
            uuid(stem)
        }
        // A local Codex thread holds its own writer lock for as long as it
        // writes the rollout; the shared server would hold it otherwise.
        "codex" if parent.file_name()? == "thread-writer-locks" && path.extension()? == "lock" => {
            uuid(stem)
        }
        "codex" if path.extension()? == "jsonl" && stem.starts_with("rollout-") => {
            if !path
                .ancestors()
                .any(|p| p.file_name().is_some_and(|n| n == "sessions"))
            {
                return None;
            }
            uuid(stem.get(stem.len().checked_sub(36)?..)?)
        }
        "devin"
            if parent.file_name()? == "session_locks"
                && path.extension()? == "lock"
                && valid_id(stem) =>
        {
            let db = parent.parent()?.join("sessions.db");
            let connection = rusqlite::Connection::open_with_flags(
                db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .ok()?;
            connection.busy_timeout(std::time::Duration::ZERO).ok()?;
            let exists: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
                    [stem],
                    |r| r.get(0),
                )
                .ok()?;
            exists.then(|| stem.to_owned())
        }
        "agy" if parent.file_name()? == "presence" && path.extension()? == "lock" => {
            let id = uuid(stem)?;
            parent
                .parent()?
                .join("conversations")
                .join(format!("{id}.db"))
                .is_file()
                .then_some(id)
        }
        _ => None,
    }
}

/// OpenCode's own TUI reports the route it shows to a Goko-owned channel for
/// this launch. Stop requests a fresh report; diagnostics can read the most
/// recently published route.
fn opencode_identity(
    session: &SessionInfo,
    pids: &HashSet<u32>,
    for_stop: bool,
) -> Result<Identity, String> {
    let (_, route) = crate::opencode::channel_of(&session.argv)
        .ok_or("this OpenCode pane has no Goko route channel")?;
    let text = if for_stop {
        crate::opencode::request_route(&route)
    } else {
        crate::opencode::read_route(&route)
    }?;
    let text = text.trim_end_matches('\n');
    let (pid, id) = text
        .split_once(' ')
        .ok_or("this OpenCode pane's route report is malformed")?;
    let pid: u32 = pid
        .parse()
        .map_err(|_| "this OpenCode pane's route report is malformed")?;
    if !pids.contains(&pid) {
        return Err("the reported OpenCode route belongs to another process".into());
    }
    if id.is_empty() {
        return Err("OpenCode has no session open in this pane".into());
    }
    if !valid_id(id) {
        return Err("the reported OpenCode session ID is not valid".into());
    }
    Ok(Identity {
        agent: "opencode".into(),
        id: id.to_owned(),
        source: "Goko's OpenCode TUI route".into(),
    })
}

fn open_files(pids: &HashSet<u32>) -> HashMap<u32, Vec<PathBuf>> {
    if pids.is_empty() || cfg!(windows) {
        return HashMap::new();
    }
    let pids = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    // -b avoids potentially blocking filesystem calls; -F is the machine-readable interface.
    let Ok(output) = std::process::Command::new("lsof")
        .args(["-b", "-w", "-n", "-P", "-p", &pids, "-Fpn"])
        .output()
    else {
        return HashMap::new();
    };
    parse_open_files(&String::from_utf8_lossy(&output.stdout))
}

fn parse_open_files(text: &str) -> HashMap<u32, Vec<PathBuf>> {
    let mut files = HashMap::<u32, Vec<PathBuf>>::new();
    let mut pid = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse().ok();
        } else if let (Some(path), Some(pid)) = (line.strip_prefix('n'), pid) {
            files.entry(pid).or_default().push(path.into());
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_rss_and_unique_tree_totals_preserve_commands_and_missing_data() {
        let table = parse_processes(
            "10 1 1024 0:01.50 /bin/zsh -l\n11 10 2048 1-02:03:04 node /a path/agent.js\ninvalid\n12 1 -1 0:00 bad\n13 1 5 x:00 bad\n",
        );
        let rows = table.rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].command, "node /a path/agent.js");
        assert_eq!(table.cpu_ms[&10], 1500);
        assert_eq!(table.cpu_ms[&11], 93_784_000);
        let snapshot = Snapshot {
            rss_kib: table.rss_kib,
            trees: HashMap::from([("a".into(), vec![10, 11]), ("b".into(), vec![11])]),
            ..Default::default()
        };
        assert_eq!(memory_kib(&snapshot, &["a".into(), "b".into()]), Some(3072));
        assert_eq!(memory_kib(&snapshot, &["missing".into()]), None);
    }

    #[test]
    fn launch_ids_cover_every_adapter_and_do_not_accept_options_or_prompts() {
        for (kind, flag, id) in [
            ("claude", "--session-id", "abc-123"),
            ("codex", "resume", "abc-123"),
            ("opencode", "--session", "ses_123"),
            ("devin", "--resume", "private-peanut"),
            ("agy", "--conversation", "abc-123"),
        ] {
            let argv = vec![kind.into(), flag.into(), id.into()];
            assert_eq!(launch_id(kind, &argv).as_deref(), Some(id));
            assert!(launch_id(kind, &[kind.into(), flag.into(), "--other".into()]).is_none());
            assert!(launch_id(kind, &[kind.into(), "--".into(), flag.into(), id.into()]).is_none());
        }
        assert_eq!(
            agent(&[
                "/usr/bin/env".into(),
                "CODEX_HOME=/tmp/a=b".into(),
                "/bin/codex".into()
            ]),
            Some("codex")
        );
        assert_eq!(
            agent(&[
                "/usr/bin/env".into(),
                "-u".into(),
                "WINDSURF_API_KEY".into(),
                "XDG_DATA_HOME=/tmp/work profile".into(),
                "XDG_CONFIG_HOME=/tmp/work profile/config".into(),
                "/bin/devin".into(),
                "--process-model".into(),
                "in-process".into(),
            ]),
            Some("devin")
        );
        assert_eq!(agent(&["/bin/agy".into()]), Some("agy"));
        assert!(launch_id("shell", &["sh".into()]).is_none());
    }

    #[test]
    fn an_exited_launch_keeps_only_its_recorded_conversation_id() {
        let argv: Vec<String> = [
            "/usr/bin/env",
            "CLAUDE_CONFIG_DIR=/tmp/work",
            "/bin/claude",
            "--session-id",
            "abc-123",
        ]
        .map(String::from)
        .into();
        let id = launch_identity(&argv).unwrap();
        assert_eq!((id.agent.as_str(), id.id.as_str()), ("claude", "abc-123"));
        assert!(id.source.starts_with("Launch ID"));
        for kind in ["codex", "opencode", "devin", "agy"] {
            assert!(launch_identity(&[format!("/bin/{kind}")]).is_none());
        }
        assert!(launch_identity(&["/bin/zsh".into()]).is_none());
    }

    #[test]
    fn open_files_stay_bound_to_their_pid_and_shared_stores_are_not_ids() {
        let files = parse_open_files(
            "p10\nn/tmp/sessions.db\np11\nn/tmp/session_locks/private-peanut.lock\n",
        );
        assert_eq!(files[&10], vec![PathBuf::from("/tmp/sessions.db")]);
        assert_eq!(
            files[&11],
            vec![PathBuf::from("/tmp/session_locks/private-peanut.lock")]
        );
        for kind in ["claude", "codex", "opencode", "devin", "agy"] {
            assert!(file_id(kind, Path::new("/tmp/opencode.db")).is_none());
        }
        assert!(file_id(
            "codex",
            Path::new("/tmp/rollout-00000000-0000-0000-0000-000000000001.jsonl")
        )
        .is_none());
        assert_eq!(
            file_id(
                "codex",
                Path::new(
                    "/tmp/sessions/2026/rollout-time-00000000-0000-0000-0000-000000000001.jsonl"
                )
            )
            .as_deref(),
            Some("00000000-0000-0000-0000-000000000001")
        );
    }

    #[test]
    fn devin_lock_id_must_exist_in_its_own_database() {
        let home = crate::test_support::TempDir::new("debug-lock");
        let locks = home.path().join("session_locks");
        std::fs::create_dir(&locks).unwrap();
        let db = rusqlite::Connection::open(home.path().join("sessions.db")).unwrap();
        db.execute_batch("CREATE TABLE sessions(id TEXT PRIMARY KEY); INSERT INTO sessions VALUES('private-peanut');").unwrap();
        assert_eq!(
            file_id("devin", &locks.join("private-peanut.lock")).as_deref(),
            Some("private-peanut")
        );
        assert!(file_id("devin", &locks.join("unknown.lock")).is_none());
    }

    #[test]
    fn codex_writer_lock_and_rollout_both_name_the_pane_conversation() {
        let id = "01a230db-ae59-7c30-8b84-08cf0c694aff";
        let lock = Path::new("/tmp/codex/thread-writer-locks").join(format!("{id}.lock"));
        assert_eq!(file_id("codex", &lock).as_deref(), Some(id));
        // The lock must be Codex's own, in its own folder, and name a UUID.
        assert!(file_id("codex", Path::new("/tmp/locks/not-a-uuid.lock")).is_none());
        assert!(file_id("devin", &lock).is_none());
        assert!(file_id("codex", Path::new("/tmp/thread-writer-locks/readme")).is_none());
        let rollout = Path::new("/tmp/codex/sessions/2026/12/01")
            .join(format!("rollout-2026-12-01T16-07-13-{id}.jsonl"));
        assert_eq!(file_id("codex", &rollout).as_deref(), Some(id));
    }

    /// The Stop entry point proves the live conversation: the ID a resumed
    /// pane's argv still names is never used when no process file backs it.
    #[test]
    fn a_stop_capture_needs_a_live_process_and_its_own_profile() {
        let home = crate::test_support::TempDir::new("debug-stop-capture");
        let old = "01a230db-ae59-7c30-8b84-08cf0c694aff";
        // A pid no process can hold, so no live file can back the launch ID.
        let mut s = session("codex", 4_000_000);
        s.argv = vec![
            "/bin/codex".into(),
            "--no-daemon".into(),
            "resume".into(),
            old.into(),
        ];
        // Diagnostics keep the recorded ID for an exited pane...
        assert_eq!(launch_identity(&s.argv).unwrap().id, old);
        // ...but Stop needs the pane's own process and its own file.
        let rows = parse_processes("4000000 1 100 0:00 /bin/codex --no-daemon\n").rows;
        let folders = Folders {
            codex: Some(home.path().to_path_buf()),
            ..Folders::default()
        };
        let refused = capture_for_stop(&s, &rows, &folders, Path::new("/tmp")).unwrap_err();
        assert!(refused.contains("PID-linked"), "{refused}");
        assert!(!refused.contains(old), "{refused}");
        // A pane whose process is gone is refused too.
        let rows = parse_processes("4000001 1 100 0:00 /bin/codex --no-daemon\n").rows;
        assert!(capture_for_stop(&s, &rows, &folders, Path::new("/tmp"))
            .unwrap_err()
            .contains("no live process"));
        // So is a pane whose launch profile cannot be resolved.
        assert!(capture_for_stop(&s, &rows, &Folders::default(), Path::new("/tmp")).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn opencode_identity_comes_only_from_its_own_fresh_route_channel() {
        let home = crate::test_support::TempDir::new("debug-opencode");
        let channel = crate::opencode::channel(home.path()).unwrap();
        let mut s = session("opencode", 10);
        s.argv = vec!["/usr/bin/env".into()];
        s.argv.extend(channel.env_words());
        s.argv.push("/bin/opencode".into());
        assert!(identity(&s, &[], &HashMap::new())
            .unwrap_err()
            .contains("has not reported"));
        std::fs::write(&channel.route, "10 ses_abc123\n").unwrap();
        assert_eq!(identity(&s, &[], &HashMap::new()).unwrap().id, "ses_abc123");
        // A report from another process, an empty (home) route, or a bad ID
        // never names this pane's conversation.
        std::fs::write(&channel.route, "99 ses_abc123\n").unwrap();
        assert!(identity(&s, &[], &HashMap::new())
            .unwrap_err()
            .contains("another process"));
        std::fs::write(&channel.route, "10 \n").unwrap();
        assert!(identity(&s, &[], &HashMap::new())
            .unwrap_err()
            .contains("no session open"));
        std::fs::write(&channel.route, "10 --continue\n").unwrap();
        assert!(identity(&s, &[], &HashMap::new())
            .unwrap_err()
            .contains("not valid"));
    }

    fn session(kind: &str, pid: u32) -> SessionInfo {
        SessionInfo {
            id: protocol::session::SessionId::new(),
            title: kind.into(),
            argv: vec![kind.into()],
            cwd: "/tmp".into(),
            state: SessionState::Running,
            pid: Some(pid),
            exit_code: None,
            error: None,
            started_at: 0,
            ended_at: None,
        }
    }

    #[test]
    fn identities_prefer_owned_files_and_refuse_ambiguity_or_exited_sessions() {
        let id = "00000000-0000-0000-0000-000000000001";
        let other = "00000000-0000-0000-0000-000000000002";
        let mut s = session("claude", 10);
        s.argv.extend(["--session-id".into(), other.into()]);
        let mut files = HashMap::from([(
            10,
            vec![PathBuf::from(format!("/tmp/projects/work/{id}.jsonl"))],
        )]);
        assert_eq!(identity(&s, &[], &files).unwrap().id, id);
        files
            .get_mut(&10)
            .unwrap()
            .push(format!("/tmp/projects/work/{other}.jsonl").into());
        assert!(identity(&s, &[], &files).unwrap_err().contains("Multiple"));
        s.state = SessionState::Exited;
        assert!(identity(&s, &[], &HashMap::new()).is_err());
        for kind in ["codex", "devin", "agy"] {
            assert!(identity(&session(kind, 10), &[], &HashMap::new())
                .unwrap_err()
                .contains("PID-linked"));
        }
        // OpenCode's conversation is its TUI route, not an open file.
        assert!(identity(&session("opencode", 10), &[], &HashMap::new())
            .unwrap_err()
            .contains("route channel"));
        assert!(identity(&session("/bin/zsh", 10), &[], &HashMap::new())
            .unwrap_err()
            .contains("Shell"));
    }

    #[test]
    fn stop_capture_does_not_reuse_a_previous_resume_id() {
        for (kind, flag, old) in [
            ("codex", "resume", "00000000-0000-0000-0000-000000000001"),
            ("devin", "--resume", "private-peanut"),
            (
                "agy",
                "--conversation",
                "00000000-0000-0000-0000-000000000001",
            ),
        ] {
            let mut pane = session(kind, 10);
            pane.argv.extend([flag.into(), old.into()]);
            assert!(
                find_identity(&pane, &[], &HashMap::new(), Some(Path::new("/tmp"))).is_err(),
                "{kind}"
            );
            assert_eq!(identity(&pane, &[], &HashMap::new()).unwrap().id, old);
        }
    }

    #[test]
    fn antigravity_presence_requires_a_matching_conversation_database() {
        let home = crate::test_support::TempDir::new("agy-presence");
        let id = "00000000-0000-0000-0000-000000000001";
        let path = home.path().join("presence").join(format!("{id}.lock"));
        assert!(file_id("agy", &path).is_none());
        std::fs::create_dir(home.path().join("conversations")).unwrap();
        std::fs::write(
            home.path().join("conversations").join(format!("{id}.db")),
            [],
        )
        .unwrap();
        assert_eq!(file_id("agy", &path).as_deref(), Some(id));
    }

    #[test]
    fn sample_includes_attributed_tools_but_not_the_shared_server_or_exited_trees() {
        let s = session("codex", 10);
        let key = s.id.as_uuid().to_string();
        let table = parse_processes("10 1 100 0:01 codex\n11 10 200 0:01 sh\n20 1 400 0:01 codex app-server\n21 20 800 0:01 devin\n22 21 1600 0:01 sh\n");
        let agents = HashMap::from([(
            key.clone(),
            vec![crate::subagents::Subagent {
                agent: "devin".into(),
                pid: 21,
                command: "devin".into(),
            }],
        )]);
        let snapshot = sample(std::slice::from_ref(&s), &table, &agents, &[]);
        assert_eq!(
            memory_kib(&snapshot, std::slice::from_ref(&key)),
            Some(2700)
        );
        let mut exited = s;
        exited.state = SessionState::Exited;
        assert!(sample(&[exited], &table, &agents, &[]).trees.is_empty());
    }

    #[test]
    fn cpu_time_reads_both_ps_formats_and_refuses_junk() {
        assert_eq!(parse_cpu_time("0:00.05"), Some(50));
        assert_eq!(parse_cpu_time("12:34.56"), Some(754_560));
        assert_eq!(parse_cpu_time("01:02:03"), Some(3_723_000));
        assert_eq!(parse_cpu_time("2-00:00:01"), Some(172_801_000));
        assert_eq!(parse_cpu_time("1:2:3:4"), None);
        assert_eq!(parse_cpu_time("-"), None);
        assert_eq!(parse_cpu_time("abc"), None);
    }

    #[test]
    fn cpu_percent_is_the_time_used_between_two_samples() {
        let tree = HashMap::from([("a".to_string(), vec![10, 11, 12])]);
        let prev = Snapshot {
            cpu_ms: HashMap::from([(10, 1_000), (11, 5_000), (12, 9_000)]),
            sampled_ms: 10_000,
            trees: tree.clone(),
            ..Default::default()
        };
        let next = Snapshot {
            // 10 used 500 ms, 11 used 1500 ms; 12's PID was reused (lower
            // count) and 13 is new: neither is charged.
            cpu_ms: HashMap::from([(10, 1_500), (11, 6_500), (12, 10), (13, 99_999)]),
            sampled_ms: 12_000,
            trees: HashMap::from([("a".to_string(), vec![10, 11, 12, 13])]),
            ..Default::default()
        };
        assert_eq!(cpu_percent(&prev, &next, &["a".into()]), Some(100.0));
        assert_eq!(cpu_percent(&prev, &next, &["missing".into()]), None);
        let too_soon = Snapshot {
            sampled_ms: 10_100,
            ..next.clone()
        };
        assert_eq!(cpu_percent(&prev, &too_soon, &["a".into()]), None);
    }
}
