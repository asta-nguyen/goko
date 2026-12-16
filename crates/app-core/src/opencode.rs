//! Goko's own channel into the OpenCode TUI.
//!
//! OpenCode reports its active route only inside the TUI process, so a shared
//! store or a launch argument cannot name the conversation a pane is showing.
//! Each launch Goko makes gets its own directory under `GOKO_HOME/opencode`
//! holding a Goko-owned TUI plugin and the config that loads it; the plugin
//! writes diagnostics to `route` as the user navigates. Stop requests a fresh
//! route and the plugin writes the nonce, its PID and the current ID to
//! `response`. Resume opens a new channel for the replacement pane.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The TUI config variable OpenCode loads plugins from.
pub const TUI_CONFIG_VAR: &str = "OPENCODE_TUI_CONFIG";
/// The route file the plugin writes through.
pub const ROUTE_VAR: &str = "GOKO_OPENCODE_ROUTE";
/// The route file inside each channel directory: `<pid> <sessionID>`.
pub const ROUTE_FILE: &str = "route";

/// The plugin a channel loads. It samples the TUI's active route and writes
/// `<pid> <sessionID>` — an empty ID while no session is open — so a reader
/// always sees the newest route, atomically.
const PLUGIN: &str = r#"import { readFileSync, renameSync, writeFileSync } from "node:fs";

export default {
  id: "GokoRoute",
  tui: async (api) => {
    const target = process.env.GOKO_OPENCODE_ROUTE;
    if (!target) return;
    let previous = null;
    let answered = null;
    const write = (path, text) => {
      writeFileSync(`${path}.tmp`, text);
      renameSync(`${path}.tmp`, path);
    };
    const sample = () => {
      const route = api.route.current;
      const id = route?.name === "session" ? (route.params?.sessionID ?? "") : "";
      const text = `${process.pid} ${id}`;
      try {
        if (previous !== text) {
          write(target, text);
          previous = text;
        }
        const request = readFileSync(`${target}.request`, "utf8");
        if (request !== answered) {
          write(`${target}.response`, `${request} ${text}`);
          answered = request;
        }
      } catch {}
    };
    sample();
    const timer = setInterval(sample, 100);
    timer.unref?.();
    api.lifecycle.onDispose(() => clearInterval(timer));
  },
};
"#;

/// One launch's channel: its directory, the TUI config it loads and the
/// route file the plugin writes.
#[derive(Clone, Debug)]
pub struct Channel {
    pub dir: PathBuf,
    pub tui: PathBuf,
    pub route: PathBuf,
}

impl Channel {
    /// The `NAME=value` words that load this channel, ahead of the binary.
    pub fn env_words(&self) -> Vec<String> {
        vec![
            format!("{TUI_CONFIG_VAR}={}", self.tui.display()),
            format!("{ROUTE_VAR}={}", self.route.display()),
        ]
    }
}

/// A fresh channel under `goko_home/opencode`, written now. `None` when the
/// user set their own `OPENCODE_TUI_CONFIG` (never replaced) or on Windows,
/// where there is no `/usr/bin/env` to carry one.
pub fn channel(goko_home: &Path) -> Option<Channel> {
    if cfg!(windows) || !goko_home.is_absolute() || user_config_set() {
        return None;
    }
    let dir = goko_home
        .join("opencode")
        .join(uuid::Uuid::new_v4().to_string());
    crate::platform::create_private_dir(&dir).ok()?;
    let plugin = dir.join("goko-route.mjs");
    std::fs::write(&plugin, PLUGIN).ok()?;
    let tui = dir.join("tui.json");
    let config = serde_json::json!({ "plugin": [file_url(&plugin)] });
    std::fs::write(&tui, config.to_string()).ok()?;
    std::fs::write(dir.join("route.request"), []).ok()?;
    Some(Channel {
        route: dir.join(ROUTE_FILE),
        tui,
        dir,
    })
}

/// The channel a launch's argv names: its TUI config and route file, which
/// must sit in the same directory. `None` for a pane Goko launched without
/// one.
pub fn channel_of(argv: &[String]) -> Option<(PathBuf, PathBuf)> {
    let vars = crate::handoff::launch_env(argv);
    let tui = PathBuf::from(vars.get(TUI_CONFIG_VAR)?);
    let route = PathBuf::from(vars.get(ROUTE_VAR)?);
    let dir = route.parent()?;
    let id = dir.file_name()?.to_str()?;
    (route.is_absolute()
        && uuid::Uuid::parse_str(id).is_ok()
        && dir.parent()?.file_name() == Some(OsStr::new("opencode"))
        && tui == dir.join("tui.json")
        && route.file_name() == Some(OsStr::new(ROUTE_FILE)))
    .then_some((tui, route))
}

/// Whether the environment already sets the user's own TUI config.
fn user_config_set() -> bool {
    std::env::var_os(TUI_CONFIG_VAR).is_some_and(|value| !value.is_empty())
}

/// Read one fresh response from the TUI, not its previously reported route.
pub(crate) fn request_route(route: &Path) -> Result<String, String> {
    let request = route.with_extension("request");
    let response = route.with_extension("response");
    let nonce = uuid::Uuid::new_v4().to_string();
    let tmp = route.with_extension("request.tmp");
    std::fs::write(&tmp, &nonce)
        .and_then(|()| std::fs::rename(tmp, request))
        .map_err(|_| "could not request the active OpenCode route".to_owned())?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(300) {
        if let Ok(text) = read_route(&response) {
            if let Some((echo, report)) = text.split_once(' ') {
                if echo == nonce {
                    return Ok(report.to_owned());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("OpenCode did not report its active route before Stop".into())
}

pub(crate) fn read_route(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|_| "this OpenCode pane has not reported its route yet".to_owned())?;
    if !meta.is_file() || meta.len() > 160 {
        return Err("this OpenCode pane's route channel is not a valid report".into());
    }
    std::fs::read_to_string(path)
        .map_err(|_| "this OpenCode pane's route report cannot be read".into())
}

/// `path` as a `file://` URL the plugin loader can import, percent-encoding
/// everything outside the URL's unreserved set — Goko's home has a space.
fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                url.push(byte as char)
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(windows))]
    use crate::test_support::TempDir;

    #[cfg(not(windows))]
    #[test]
    fn a_channel_writes_its_plugin_and_config_and_round_trips_through_argv() {
        let home = TempDir::new("opencode-channel");
        let channel = channel(home.path()).unwrap();
        let plugin = std::fs::read_to_string(channel.dir.join("goko-route.mjs")).unwrap();
        assert!(plugin.contains("GOKO_OPENCODE_ROUTE"));
        assert!(plugin.contains("api.route.current"));
        let config = std::fs::read_to_string(&channel.tui).unwrap();
        let url = file_url(&channel.dir.join("goko-route.mjs"));
        assert!(config.contains(&url));

        let argv = [
            "/usr/bin/env".to_owned(),
            channel.env_words()[0].clone(),
            channel.env_words()[1].clone(),
            "/bin/opencode".to_owned(),
        ];
        assert_eq!(
            channel_of(&argv),
            Some((channel.tui.clone(), channel.route.clone()))
        );
        // Two launches never share a channel.
        assert_ne!(super::channel(home.path()).unwrap().dir, channel.dir);
    }

    #[test]
    fn a_pane_without_both_words_or_with_a_foreign_route_has_no_channel() {
        let argv = |words: &[&str]| {
            words
                .iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(channel_of(&argv(&["/bin/opencode"])), None);
        assert_eq!(
            channel_of(&argv(&[
                "/usr/bin/env",
                "OPENCODE_TUI_CONFIG=/tmp/a/tui.json",
                "GOKO_OPENCODE_ROUTE=/tmp/b/route",
                "/bin/opencode"
            ])),
            None
        );
        assert_eq!(
            channel_of(&argv(&[
                "/usr/bin/env",
                "OPENCODE_TUI_CONFIG=/tmp/a/tui.json",
                "GOKO_OPENCODE_ROUTE=/tmp/a/other",
                "/bin/opencode"
            ])),
            None
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn a_stop_requests_one_fresh_route_report() {
        let home = TempDir::new("opencode-route");
        let channel = channel(home.path()).unwrap();
        // An old report is never reused: with no plugin answering, Stop
        // refuses instead of naming a conversation the TUI may have left.
        std::fs::write(&channel.route, "10 ses_old\n").unwrap();
        assert!(request_route(&channel.route).is_err());

        let route = channel.route.clone();
        // The plugin answers every request it sees, as the real one does.
        let plugin = std::thread::spawn(move || {
            let started = Instant::now();
            let mut answered = String::new();
            let mut last = String::new();
            while started.elapsed() < Duration::from_millis(400) {
                let nonce = std::fs::read_to_string(route.with_extension("request")).ok();
                if let Some(nonce) = nonce.filter(|nonce| !nonce.is_empty() && *nonce != answered) {
                    std::fs::write(
                        route.with_extension("response"),
                        format!("{nonce} 10 ses_new"),
                    )
                    .unwrap();
                    answered = nonce.clone();
                    last = nonce;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            last
        });
        assert_eq!(request_route(&channel.route).unwrap(), "10 ses_new");
        assert!(!plugin.join().unwrap().is_empty());
        // A response that echoes another request is not this one's answer.
        std::fs::write(channel.route.with_extension("response"), "other 10 ses_old").unwrap();
        assert!(request_route(&channel.route).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn a_route_report_must_be_a_small_plain_file() {
        let home = TempDir::new("opencode-route-file");
        let channel = channel(home.path()).unwrap();
        assert!(read_route(&channel.route).is_err());
        std::fs::write(&channel.route, "x".repeat(161)).unwrap();
        assert!(read_route(&channel.route).is_err());
        std::fs::write(&channel.route, "10 ses_1\n").unwrap();
        assert_eq!(read_route(&channel.route).unwrap(), "10 ses_1\n");
        #[cfg(unix)]
        {
            let linked = channel.dir.join("linked");
            std::os::unix::fs::symlink(&channel.route, &linked).unwrap();
            assert!(read_route(&linked).is_err());
        }
    }
}
