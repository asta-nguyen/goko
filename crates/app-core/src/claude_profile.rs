//! What one Claude Code account keeps outside its shared folders: the
//! profile file (`.claude.json`) with the sign-in's e-mail and the MCP
//! servers added with `claude mcp add`.
//!
//! The profile is never linked between accounts — it also carries the
//! account's OAuth identity — so a named account would otherwise start
//! without the MCP servers the user added under Default. [`shared_mcp`]
//! picks Default's user-scope servers and its local-scope servers for the
//! launch folder, minus any name the account defines itself, and
//! [`write_mcp_config`] stores them in a private file the launch passes
//! with `--mcp-config`. Credentials are never read or copied here.

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// Claude Code's profile for `config_dir`: a legacy `.config.json` inside
/// it, else `~/.claude.json` for the default folder (`~/.claude`, when
/// `CLAUDE_CONFIG_DIR` does not point there), else `<dir>/.claude.json`.
pub fn profile_path(
    config_dir: &Path,
    home: Option<&Path>,
    env_config_dir: Option<&Path>,
) -> PathBuf {
    let legacy = config_dir.join(".config.json");
    if legacy.exists() {
        return legacy;
    }
    let pointed_here = env_config_dir == Some(config_dir);
    match home {
        Some(home) if config_dir == home.join(".claude") && !pointed_here => {
            home.join(".claude.json")
        }
        _ => config_dir.join(".claude.json"),
    }
}

/// [`profile_path`] from the process environment.
pub fn profile_path_from_env(config_dir: &Path) -> PathBuf {
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from);
    let env_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from);
    profile_path(config_dir, home.as_deref(), env_dir.as_deref())
}

/// Default's profile from the process environment.
pub fn default_profile() -> Option<PathBuf> {
    crate::accounts::default_dir("claude").map(|dir| profile_path_from_env(&dir))
}

type EmailCache = HashMap<PathBuf, (SystemTime, Option<String>)>;
static EMAILS: Mutex<Option<EmailCache>> = Mutex::new(None);

/// The e-mail address the profile is signed in as, if any. The profile can
/// be megabytes and the accounts view is rebuilt every few seconds, so the
/// answer is cached until the file's modification time changes.
pub fn signed_in_email(profile: &Path) -> Option<String> {
    let modified = fs::metadata(profile)
        .and_then(|meta| meta.modified())
        .ok()?;
    let mut cache = EMAILS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((at, email)) = cache.get(profile) {
        if *at == modified {
            return email.clone();
        }
    }
    let email = read_json(profile).and_then(|profile| {
        profile
            .pointer("/oauthAccount/emailAddress")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|email| !email.is_empty())
            .map(str::to_owned)
    });
    cache.insert(profile.to_owned(), (modified, email.clone()));
    email
}

/// Default's MCP servers a named account should also see when it starts in
/// `cwd`: Default's user-scope servers, then its local-scope servers for
/// `cwd` (which win on the same name, as in Claude Code), minus every name
/// the account's own profile already defines at either scope. Empty when
/// Default has none to add.
pub fn shared_mcp(
    default_profile: &Path,
    account_profile: &Path,
    cwd: Option<&Path>,
) -> Map<String, Value> {
    let Some(default) = read_json(default_profile) else {
        return Map::new();
    };
    let own = read_json(account_profile).unwrap_or(Value::Null);
    let own_names: Vec<String> = servers_in(&own, cwd).keys().cloned().collect();
    servers_in(&default, cwd)
        .into_iter()
        .filter(|(name, server)| server.is_object() && !own_names.contains(name))
        .collect()
}

/// The user-scope servers of a profile, overlaid with its local-scope
/// servers for `cwd`.
fn servers_in(profile: &Value, cwd: Option<&Path>) -> Map<String, Value> {
    let mut servers = profile
        .get("mcpServers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(cwd) = cwd {
        let mut keys = vec![cwd.to_path_buf()];
        if let Ok(real) = cwd.canonicalize() {
            if real != cwd {
                keys.push(real);
            }
        }
        for key in keys {
            let local = profile
                .get("projects")
                .and_then(|projects| projects.get(key.to_string_lossy().as_ref()))
                .and_then(|project| project.get("mcpServers"))
                .and_then(Value::as_object);
            if let Some(local) = local {
                for (name, server) in local {
                    servers.insert(name.clone(), server.clone());
                }
                break;
            }
        }
    }
    servers
}

/// Write `servers` as an `--mcp-config` file for `account_id` launching in
/// `cwd`, under `<goko_home>/mcp/claude/`, readable by the user only (MCP
/// entries can carry tokens in their `env` or `headers`). The name is
/// stable per account and folder, so a resumed pane still finds its file.
/// Returns `None` when there is nothing to share.
pub fn write_mcp_config(
    goko_home: &Path,
    account_id: &str,
    cwd: Option<&Path>,
    servers: Map<String, Value>,
) -> std::io::Result<Option<PathBuf>> {
    if !crate::accounts::is_safe_account_id(account_id) {
        return Err(std::io::Error::other(format!(
            "the account id '{account_id}' cannot name a file"
        )));
    }
    let dir = goko_home.join("mcp/claude");
    let folder = cwd
        .map(|cwd| cwd.to_string_lossy().into_owned())
        .unwrap_or_default();
    let hash = fnv1a(folder.as_bytes());
    let path = dir.join(format!("{account_id}-{hash:016x}.json"));
    if servers.is_empty() {
        // Default shares nothing now: drop an older copy, so a resumed pane
        // never replays servers (and their tokens) that were removed since.
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        return Ok(None);
    }
    fs::create_dir_all(&dir)?;
    let body = serde_json::to_vec_pretty(&serde_json::json!({ "mcpServers": servers }))
        .map_err(std::io::Error::other)?;
    let temp = dir.join(format!(
        ".{account_id}-{hash:016x}.{}.tmp",
        std::process::id()
    ));
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(&body)?;
        file.sync_all()?;
    }
    fs::rename(&temp, &path)?;
    Ok(Some(path))
}

/// A stable, dependency-free hash for file names (FNV-1a, 64 bit).
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::json;

    fn write(path: &Path, value: Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value.to_string()).unwrap();
    }

    #[test]
    fn profile_path_follows_claude_code() {
        let home = Path::new("/home/u");
        assert_eq!(
            profile_path(&home.join(".claude"), Some(home), None),
            home.join(".claude.json")
        );
        assert_eq!(
            profile_path(
                &home.join(".claude"),
                Some(home),
                Some(&home.join(".claude"))
            ),
            home.join(".claude/.claude.json")
        );
        assert_eq!(
            profile_path(Path::new("/w/work"), Some(home), None),
            Path::new("/w/work/.claude.json")
        );
    }

    #[test]
    fn shared_mcp_takes_user_and_local_servers_the_account_lacks() {
        let dir = TempDir::new("claude-profile-mcp");
        let default = dir.path().join("default.json");
        let account = dir.path().join("work/.claude.json");
        let project = dir.path().join("repo");
        fs::create_dir_all(&project).unwrap();
        write(
            &default,
            json!({
                "oauthAccount": {"emailAddress": "me@example.com"},
                "mcpServers": {
                    "openez": {"command": "openez", "args": ["mcp"]},
                    "mine": {"command": "default-mine"},
                    "broken": "not an object"
                },
                "projects": {
                    project.to_string_lossy(): {
                        "mcpServers": {"db": {"command": "db-mcp"}}
                    },
                    "/elsewhere": {"mcpServers": {"other": {"command": "x"}}}
                }
            }),
        );
        write(
            &account,
            json!({"mcpServers": {"mine": {"command": "account-mine"}}}),
        );

        let servers = shared_mcp(&default, &account, Some(&project));
        let mut names: Vec<&str> = servers.keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(names, ["db", "openez"]);
        assert!(
            !servers.contains_key("other"),
            "another folder's servers stay out"
        );
        assert!(
            !servers.contains_key("mine"),
            "the account's own entry wins"
        );

        let none = shared_mcp(&default, &account, None);
        assert_eq!(none.keys().collect::<Vec<_>>(), ["openez"]);
    }

    #[test]
    fn shared_mcp_is_empty_without_a_default_profile() {
        let dir = TempDir::new("claude-profile-none");
        assert!(shared_mcp(
            &dir.path().join("missing.json"),
            &dir.path().join("a.json"),
            None
        )
        .is_empty());
    }

    #[test]
    fn mcp_config_is_private_stable_and_skipped_when_empty() {
        let dir = TempDir::new("claude-profile-write");
        let cwd = Path::new("/repo");
        assert_eq!(
            write_mcp_config(dir.path(), "a1", Some(cwd), Map::new()).unwrap(),
            None
        );
        let mut servers = Map::new();
        servers.insert("openez".into(), json!({"command": "openez"}));
        let first = write_mcp_config(dir.path(), "a1", Some(cwd), servers.clone())
            .unwrap()
            .unwrap();
        let again = write_mcp_config(dir.path(), "a1", Some(cwd), servers.clone())
            .unwrap()
            .unwrap();
        assert_eq!(first, again);
        let written: Value = serde_json::from_str(&fs::read_to_string(&first).unwrap()).unwrap();
        assert_eq!(written["mcpServers"]["openez"]["command"], "openez");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&first).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(write_mcp_config(dir.path(), "../x", Some(cwd), servers).is_err());
        // Once Default shares nothing, the older copy goes too.
        assert_eq!(
            write_mcp_config(dir.path(), "a1", Some(cwd), Map::new()).unwrap(),
            None
        );
        assert!(!first.exists());
    }

    #[test]
    fn signed_in_email_reads_and_refreshes_with_the_file() {
        let dir = TempDir::new("claude-profile-email");
        let profile = dir.path().join(".claude.json");
        write(
            &profile,
            json!({"oauthAccount": {"emailAddress": "a@example.com"}}),
        );
        assert_eq!(signed_in_email(&profile).as_deref(), Some("a@example.com"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(&profile, json!({}));
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        let file = fs::File::options().write(true).open(&profile).unwrap();
        file.set_modified(later).unwrap();
        assert_eq!(signed_in_email(&profile), None);
        assert_eq!(signed_in_email(&dir.path().join("none.json")), None);
    }
}
