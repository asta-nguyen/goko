//! Git delivery and owner-approved checks for a team candidate.

use crate::error::BotError;
use crate::home::truncate;
use crate::project_runs::bridge;
use app_core::{platform, worktrees};
use protocol::team::{TeamCandidate, TeamCheck, TeamCheckOutcome as Outcome, TeamCheckResult};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

const LOG_CAP: usize = 32 * 1024;

pub(crate) fn validate_commands(checks: &[TeamCheck]) -> Result<(), BotError> {
    if !(1..=5).contains(&checks.len())
        || serde_json::to_vec(checks).map_or(true, |value| value.len() > 8192)
        || checks.iter().any(|c| {
            c.program.trim().is_empty()
                || c.args.len() > 32
                || c.program.contains('\0')
                || c.args.iter().any(|arg| arg.contains('\0'))
                || (!Path::new(&c.program).is_absolute() && c.program.contains(['/', '\\', ':']))
        })
    {
        return Err(BotError::invalid(
            "Provide 1 to 5 checks, totaling at most 8 KiB, with a bare executable name or absolute path and up to 32 args each.",
        ));
    }
    Ok(())
}

pub(crate) fn git(path: &Path, args: &[&str]) -> Result<String, BotError> {
    let args = ["-c", "core.fsmonitor=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect::<Vec<_>>();
    worktrees::git(path, &args)
        .map(|output| String::from_utf8_lossy(&output).trim_end().to_owned())
        .map_err(bridge)
}

fn checkout_root(path: &Path) -> Result<(), BotError> {
    let canonical = path.canonicalize()?;
    let root = PathBuf::from(git(path, &["rev-parse", "--show-toplevel"])?).canonicalize()?;
    if canonical != path || root != canonical {
        return Err(BotError::invalid(
            "the recorded checkout is no longer at its expected path",
        ));
    }
    Ok(())
}

/// Undo the one trace the OpenEZ indexer leaves in an agent's checkout: an appended
/// `.openez/` line in `.gitignore` plus the untracked `.openez` directory. Anything else
/// still fails the check below.
// shortcut: only OpenEZ is known to dirty a checkout this way; add other tools here if more appear.
fn discard_tool_traces(path: &Path) {
    let diff = git(path, &["diff", "--unified=0", "--", ".gitignore"]).unwrap_or_default();
    let changed: Vec<&str> = diff
        .lines()
        .filter(|line| {
            line.starts_with(['+', '-']) && !line.starts_with("+++") && !line.starts_with("---")
        })
        .collect();
    if changed == ["+.openez/"] {
        let _ = git(path, &["checkout", "--", ".gitignore"]);
    }
    if git(path, &["ls-files", "--error-unmatch", ".openez"]).is_err() {
        let _ = std::fs::remove_dir_all(path.join(".openez"));
    }
}

pub(crate) fn verify(path: &Path, sha: &str, branch: Option<&str>) -> Result<(), BotError> {
    checkout_root(path)?;
    discard_tool_traces(path);
    if git(path, &["rev-parse", "--verify", "HEAD"])? != sha {
        return Err(BotError::invalid(
            "the checkout HEAD no longer matches the expected commit",
        ));
    }
    let head = git(path, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    if head != branch.unwrap_or("HEAD") {
        return Err(BotError::invalid(
            "the checkout is not on the expected branch or detached HEAD",
        ));
    }
    let untracked = if branch.is_some() { "all" } else { "no" };
    if !git(
        path,
        &[
            "status",
            "--porcelain=v1",
            &format!("--untracked-files={untracked}"),
            "--ignore-submodules=none",
        ],
    )?
    .is_empty()
    {
        return Err(BotError::invalid(
            "the checkout has changes outside the expected commit",
        ));
    }
    Ok(())
}

pub(crate) fn delivery(
    path: &Path,
    branch: &str,
    original: &str,
    start: &str,
) -> Result<TeamCandidate, BotError> {
    checkout_root(path)?;
    let sha = git(path, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    verify(path, &sha, Some(branch))?;
    git(path, &["merge-base", "--is-ancestor", start, &sha]).map_err(|_| {
        BotError::invalid("Dev must commit changes descended from the assigned base")
    })?;
    let tree = git(path, &["rev-parse", "HEAD^{tree}"])?;
    for base in [start, original] {
        if git(path, &["rev-parse", &format!("{base}^{{tree}}")])? == tree {
            return Err(BotError::invalid("Dev must deliver committed changes"));
        }
    }
    Ok(TeamCandidate {
        sha,
        branch: branch.to_owned(),
        path: path
            .to_str()
            .ok_or_else(|| BotError::invalid("checkout path is not UTF-8"))?
            .into(),
    })
}

fn executable(name: &str, search: &[PathBuf], checkout: &Path) -> Option<PathBuf> {
    fn allowed(path: &Path) -> bool {
        let script = path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
            ["cmd", "bat"]
                .iter()
                .any(|value| ext.eq_ignore_ascii_case(value))
        });
        if script || !platform::is_executable(path) {
            return false;
        }
        #[cfg(unix)]
        {
            // execvp can fall back to /bin/sh for executable text without a shebang.
            use std::io::Read;
            let mut magic = [0; 4];
            if !std::fs::File::open(path).is_ok_and(|mut file| file.read_exact(&mut magic).is_ok())
            {
                return false;
            }
            magic.starts_with(b"#!")
                || magic == *b"\x7fELF"
                || matches!(
                    u32::from_be_bytes(magic),
                    0xfeedface
                        | 0xfeedfacf
                        | 0xcefaedfe
                        | 0xcffaedfe
                        | 0xcafebabe
                        | 0xbebafeca
                        | 0xcafebabf
                        | 0xbfbafeca
                )
        }
        #[cfg(windows)]
        {
            true
        }
    }
    let path = Path::new(name);
    if path.is_absolute() {
        return allowed(path).then(|| path.to_owned());
    }
    search.iter().find_map(|dir| {
        let path = dir.join(name);
        #[cfg(windows)]
        let path = if path.extension().is_none() {
            path.with_extension("exe")
        } else {
            path
        };
        // Preserve the invocation path: shims like rustup dispatch by argv[0].
        (path
            .canonicalize()
            .is_ok_and(|resolved| !resolved.starts_with(checkout))
            && allowed(&path))
        .then_some(path)
    })
}

async fn capture(mut stream: impl AsyncRead + Unpin) -> std::io::Result<(String, bool)> {
    let mut buffer = [0; 8192];
    let mut kept = Vec::new();
    let mut truncated = false;
    loop {
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        let copy = read.min(LOG_CAP - kept.len());
        kept.extend_from_slice(&buffer[..copy]);
        truncated |= copy != read;
    }
    let text = String::from_utf8_lossy(&kept);
    Ok((
        truncate(&text, LOG_CAP).to_owned(),
        truncated || text.len() > LOG_CAP,
    ))
}

pub(crate) async fn run(
    command: &TeamCheck,
    path: &Path,
    sha: &str,
    cancelled: impl Fn() -> bool,
) -> TeamCheckResult {
    let mut result = TeamCheckResult {
        command: command.clone(),
        executable: None,
        sha: sha.to_owned(),
        outcome: Outcome::NotRun,
        started_at: None,
        ended_at: None,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
    };
    if let Err(error) = verify(path, sha, None) {
        result.outcome = Outcome::CheckoutChanged {
            reason: error.message,
        };
        return result;
    }
    if cancelled() {
        result.outcome = Outcome::Cancelled;
        return result;
    }
    let search: Vec<_> = std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| {
            dir.is_absolute() && dir.canonicalize().is_ok_and(|dir| !dir.starts_with(path))
        })
        .collect();
    let Some(program) = executable(&command.program, &search, path) else {
        result.outcome = Outcome::SpawnFailed {
            reason: "check executable is unavailable".into(),
        };
        return result;
    };
    result.executable = Some(program.to_string_lossy().into_owned());
    let mut child = Command::new(&program);
    child
        .current_dir(path)
        .args(&command.args)
        .env_clear()
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Ok(path) = std::env::join_paths(search) {
        child.env("PATH", path);
    }
    for key in [
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
    ] {
        if let Some(value) = std::env::var_os(key) {
            child.env(key, value);
        }
    }
    platform::configure_child(&mut child);
    let mut child = match child.spawn() {
        Ok(child) => child,
        Err(error) => {
            result.outcome = Outcome::SpawnFailed {
                reason: error.to_string(),
            };
            return result;
        }
    };
    result.started_at = Some(crate::store::now_ms());
    let pid = child.id().unwrap_or(0);
    let job = match platform::ChildJob::assign(pid) {
        Ok(job) => job,
        Err(error) => {
            let _ = child.kill().await;
            result.outcome = Outcome::SpawnFailed {
                reason: error.to_string(),
            };
            return result;
        }
    };
    let mut stdout = tokio::spawn(capture(child.stdout.take().expect("piped stdout")));
    let mut stderr = tokio::spawn(capture(child.stderr.take().expect("piped stderr")));
    let stopped = async {
        while !cancelled() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    let outcome = tokio::select! {
        biased;
        () = stopped => Outcome::Cancelled,
        () = tokio::time::sleep_until(deadline) => Outcome::TimedOut,
        exit = child.wait() => match exit {
            Ok(status) => status.code().map_or(Outcome::Signalled, |code| Outcome::Exited { code }),
            Err(error) => Outcome::ResultLost { reason: error.to_string() },
        }
    };
    platform::kill_child_tree(&mut child, pid, &job);
    let _ = child.wait().await;
    match tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(&mut stdout, &mut stderr)
    })
    .await
    {
        Ok((Ok(Ok((out, out_cut))), Ok(Ok((err, err_cut))))) => {
            result.stdout = out;
            result.stderr = err;
            result.truncated = out_cut || err_cut;
            result.outcome = outcome;
        }
        _ => {
            stdout.abort();
            stderr.abort();
            result.outcome = Outcome::ResultLost {
                reason: "could not collect check output".into(),
            };
        }
    }
    if let Err(error) = verify(path, sha, None) {
        result.outcome = Outcome::CheckoutChanged {
            reason: error.message,
        };
    }
    result.ended_at = Some(crate::store::now_ms());
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use app_core::test_support::TempDir;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn repo(name: &str) -> (TempDir, PathBuf, String) {
        let dir = TempDir::new(name);
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join(".gitignore"), "target\n").unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        ] {
            git(&root, &args).unwrap();
        }
        let sha = git(&root, &["rev-parse", "HEAD"]).unwrap();
        (dir, root, sha)
    }

    #[test]
    fn verify_discards_the_openez_trace_in_a_checkout() {
        let (_dir, root, sha) = repo("team-check-openez");
        fs::write(root.join(".gitignore"), "target\n.openez/\n").unwrap();
        fs::create_dir(root.join(".openez")).unwrap();
        fs::write(root.join(".openez/index"), "x").unwrap();
        verify(&root, &sha, Some("refs/heads/main")).unwrap();
        assert!(!root.join(".openez").exists());
        assert_eq!(
            fs::read_to_string(root.join(".gitignore")).unwrap(),
            "target\n"
        );
    }

    #[test]
    fn verify_still_rejects_any_other_gitignore_change() {
        let (_dir, root, sha) = repo("team-check-gitignore");
        fs::write(root.join(".gitignore"), "target\n.openez/\nsecrets\n").unwrap();
        assert!(verify(&root, &sha, Some("refs/heads/main")).is_err());
        fs::write(root.join(".gitignore"), "target\n").unwrap();
        fs::write(root.join("extra.txt"), "x").unwrap();
        assert!(verify(&root, &sha, Some("refs/heads/main")).is_err());
    }

    #[test]
    fn resolves_a_shim_by_invocation_name_without_searching_the_checkout() {
        let dir = TempDir::new("team-check-shim");
        let bin = dir.path().join("bin");
        let checkout = dir.path().canonicalize().unwrap().join("checkout");
        fs::create_dir(&bin).unwrap();
        fs::create_dir(&checkout).unwrap();
        let shim = bin.join("check");
        symlink("/bin/sh", &shim).unwrap();
        assert_eq!(
            executable("check", std::slice::from_ref(&bin), &checkout),
            Some(shim)
        );

        let inside = checkout.join("shell");
        fs::copy("/bin/sh", &inside).unwrap();
        symlink(&inside, bin.join("other-check")).unwrap();
        assert_eq!(executable("other-check", &[bin], &checkout), None);
    }
}
