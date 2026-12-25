//! Looks for a newer release: `latest.json` is fetched at startup and every few
//! hours, a banner under the header says when one is out, and Settings →
//! Updates shows what it found and what changed. "Update" re-runs the
//! installer (`distribution/install.sh`) over the copy that is running; a copy
//! it cannot replace (see [`install_dir`]) gets the installer's command to copy
//! instead. "Later" on the banner skips that version until a newer one is out.
//! Settings → Updates turns the automatic check off (`goko.update_auto`), and
//! so does `GOKO_NO_UPDATE_CHECK`; `GOKO_RELEASES_URL` points it elsewhere, as
//! it does for the installer.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(not(test))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(test))]
use std::time::Duration;

use serde_json::Value;

use crate::State;

/// The version this build is.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// The installer's command for this system, for a copy that cannot update
/// itself.
#[cfg(not(windows))]
pub const INSTALL_COMMAND: &str =
    "curl -fsSL https://github.com/asta-nguyen/goko/releases/latest/download/install.sh | sh";
#[cfg(windows)]
pub const INSTALL_COMMAND: &str =
    "irm https://github.com/asta-nguyen/goko/releases/latest/download/install.ps1 | iex";

/// Where the install command is pasted.
pub const INSTALL_SHELL: &str = if cfg!(windows) {
    "PowerShell"
} else {
    "a terminal"
};

/// The setting that turns the automatic check off: absent or anything but
/// "0" means on.
pub const AUTO_KEY: &str = "goko.update_auto";

/// The setting holding the version the banner was told to skip ("Later").
pub const SKIPPED_KEY: &str = "goko.update_skipped";

#[cfg(not(test))]
const RELEASES: &str = "https://github.com/asta-nguyen/goko/releases/latest/download";

/// How often a running app looks again.
#[cfg(not(test))]
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How soon a check that failed (offline, a release still publishing) is
/// tried again.
#[cfg(not(test))]
const RETRY: Duration = Duration::from_secs(30 * 60);

/// Whether the background loop may look: Settings → Updates' switch.
#[cfg(not(test))]
static AUTO: AtomicBool = AtomicBool::new(false);

/// Whether the background loop has been started.
#[cfg(not(test))]
static LOOPING: AtomicBool = AtomicBool::new(false);

#[cfg(not(test))]
fn base_url() -> String {
    std::env::var("GOKO_RELEASES_URL").unwrap_or_else(|_| RELEASES.to_string())
}

#[cfg(not(test))]
pub fn manifest_url() -> String {
    format!("{}/latest.json", base_url().trim_end_matches('/'))
}

/// A release newer than this build: its version and what changed in it (the
/// `CHANGELOG.md` entry `latest.json` carries; empty when it carries none).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
}

#[cfg(test)]
impl From<&str> for Release {
    fn from(version: &str) -> Self {
        Release {
            version: version.into(),
            notes: String::new(),
        }
    }
}

/// The notes as rows to show: `(true, heading)` for a `### Heading`, and
/// `(false, text)` for a bullet, its wrapped lines joined into one paragraph.
pub fn note_rows(notes: &str) -> Vec<(bool, String)> {
    let mut rows: Vec<(bool, String)> = Vec::new();
    for line in notes
        .lines()
        .map(|line| strip_links(&line.replace('`', "")))
    {
        let line = line.trim_end();
        if let Some(heading) = line.strip_prefix("### ") {
            rows.push((true, heading.trim().to_owned()));
        } else if let Some(item) = line.strip_prefix("- ") {
            rows.push((false, item.trim().to_owned()));
        } else if !line.trim().is_empty() {
            match rows.last_mut() {
                Some((false, text)) => {
                    text.push(' ');
                    text.push_str(line.trim());
                }
                _ => rows.push((false, line.trim().to_owned())),
            }
        }
    }
    rows
}

/// `line` with each markdown link `[text](url)` reduced to `text`, since the
/// notes view is plain text. A link is read within one line, and a `[` that
/// does not open one is left as written.
fn strip_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(mid) = rest.find("](") {
        let (Some(open), Some(len)) = (rest[..mid].rfind('['), rest[mid..].find(')')) else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..mid]);
        rest = &rest[mid + len + 1..];
    }
    out.push_str(rest);
    out
}

/// `major.minor.patch` and whether a `-suffix` marks a pre-release.
fn parse(version: &str) -> Option<((u64, u64, u64), bool)> {
    let (core, pre) = match version.split_once('-') {
        Some((core, _)) => (core, true),
        None => (version, false),
    };
    let mut parts = core.split('.').map(str::parse::<u64>);
    let numbers = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    parts.next().is_none().then_some((numbers, pre))
}

/// Whether `latest` is a newer release than `current`. A pre-release is older
/// than the release it leads up to. Anything unparsable is not newer.
pub fn newer(latest: &str, current: &str) -> bool {
    let (Some((latest, latest_pre)), Some((current, current_pre))) =
        (parse(latest), parse(current))
    else {
        return false;
    };
    (latest, !latest_pre) > (current, !current_pre)
}

/// The release target this build runs on, as `latest.json` and the installer
/// name it; `None` where no release is built (Intel Macs, ARM Windows).
pub fn target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("macos-aarch64"),
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        _ => None,
    }
}

/// The release a `latest.json` names, if it has a build for `target`: a
/// release without one is no update for this machine.
fn release_in(manifest: &str, target: &str) -> Option<Release> {
    let manifest: Value = serde_json::from_str(manifest).ok()?;
    manifest["targets"].get(target)?;
    Some(Release {
        version: manifest["version"].as_str()?.to_owned(),
        notes: manifest["notes"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_owned(),
    })
}

/// The newest release at `url`, if it is newer than this build and built for
/// this machine.
pub fn check(url: &str) -> Result<Option<Release>, String> {
    let target = target().ok_or(
        "releases are built for macOS (Apple Silicon), Linux and Windows (x86_64); build from source",
    )?;
    let output = curl()
        .args(["-fsSL", "--max-time", "15", url])
        .output()
        .map_err(|error| format!("curl: {error}"))?;
    if !output.status.success() {
        return Err(format!("could not read {url}"));
    }
    let manifest = String::from_utf8_lossy(&output.stdout);
    let Some(release) = release_in(&manifest, target) else {
        return Err(format!("{url} has no build for {target}"));
    };
    Ok(newer(&release.version, CURRENT).then_some(release))
}

/// `curl`, without a console window popping up on Windows (it ships with
/// Windows 10 and later).
fn curl() -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new("curl");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        command.creation_flags(0x0800_0000);
    }
    command
}

/// The folder an update installs into so that it replaces this running copy:
/// the one holding `Goko.app` on macOS, the data folder `install.sh` keeps
/// `goko` in on Linux. `None` for a copy the installer would not replace (built
/// from source, renamed, run from a disk image) or cannot write to: that one
/// is updated by hand. On Windows the running `.exe` cannot be replaced, so
/// every copy there is updated with `install.ps1` by hand.
pub fn install_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    let dir = dir_of(&exe, &data)?;
    writable(dir).then(|| dir.to_path_buf())
}

/// The install folder of the copy whose executable is `exe`, when it sits
/// where `install.sh` puts it: `<dir>/Goko.app/Contents/MacOS/goko-rune`, or
/// `<data>/goko/goko-rune`.
fn dir_of<'a>(exe: &'a Path, data: &Path) -> Option<&'a Path> {
    if cfg!(target_os = "macos") {
        let app = exe.ancestors().nth(3)?;
        return (app.file_name()? == "Goko.app").then_some(app)?.parent();
    }
    let home = exe.parent()?;
    let installed = data.join("goko").canonicalize().ok()?;
    (home.canonicalize().ok()? == installed)
        .then_some(home)?
        .parent()
}

/// Whether files can be made and removed in `dir`, which is what replacing
/// the app there takes. Found out before the installer removes anything.
fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".goko-update-{}", std::process::id()));
    let ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Runs the installer published at `base` so that it replaces the copy in
/// `dir`. A failure is the installer's own last message.
pub fn install(base: &str, dir: &Path) -> Result<(), String> {
    let url = format!("{}/install.sh", base.trim_end_matches('/'));
    let script = curl()
        .args(["-fsSL", "--max-time", "60", &url])
        .output()
        .map_err(|error| format!("curl: {error}"))?;
    if !script.status.success() {
        return Err(format!("could not read {url}"));
    }
    let output = Command::new("sh")
        .arg("-c")
        .arg(String::from_utf8_lossy(&script.stdout).as_ref())
        .env("GOKO_APP_DIR", dir)
        .env("GOKO_RELEASES_URL", base)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("sh: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(said
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("the installer failed")
        .to_owned())
}

/// What the last check found.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    /// Nothing has been learned yet (offline, or no release exists).
    #[default]
    Unknown,
    Checking,
    UpToDate,
    Available(Release),
    /// "Update now" is running the installer.
    Installing(Release),
    /// The installer finished; what is running is still the old version.
    Installed(Release),
    Failed(String),
}

impl Status {
    /// The release a newer one was found, being installed, or installed.
    pub fn release(&self) -> Option<&Release> {
        match self {
            Status::Available(release)
            | Status::Installing(release)
            | Status::Installed(release) => Some(release),
            _ => None,
        }
    }
}

/// What the banner under the header says, when it shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Banner {
    /// A newer release is out: Update (or the command to copy), What's new,
    /// Later.
    Available(Release),
    /// The installer is running.
    Installing(Release),
    /// Installed; the running copy is still the old one until Goko reopens.
    Installed(Release),
}

impl State {
    /// The banner to show, if any. A release the user put off with "Later"
    /// stays quiet until a newer one is out; Settings → Updates still lists
    /// it. An install the user started always shows until it is done.
    pub(crate) fn update_banner(&self) -> Option<Banner> {
        let skipped = |release: &Release| self.update_skipped.as_deref() == Some(&release.version);
        match &self.update {
            Status::Available(release) if !skipped(release) => {
                Some(Banner::Available(release.clone()))
            }
            Status::Installing(release) => Some(Banner::Installing(release.clone())),
            Status::Installed(release) if !skipped(release) => {
                Some(Banner::Installed(release.clone()))
            }
            _ => None,
        }
    }

    /// "Later" on the banner: hide it for this release, here and after a
    /// restart, until a newer one is out.
    pub(crate) fn skip_update(&mut self) {
        let Some(release) = self.update.release() else {
            return;
        };
        let version = release.version.clone();
        self.update_skipped = Some(version.clone());
        self.save_update_setting(SKIPPED_KEY, version);
    }

    /// The stored skipped version, read back at startup.
    pub(crate) fn update_skipped_loaded(&mut self, raw: Option<&str>) {
        self.update_skipped = raw
            .map(str::trim)
            .filter(|version| !version.is_empty())
            .map(str::to_owned);
    }

    /// The stored automatic-check switch, read back at startup: the first
    /// background check waits for it, so a user who turned it off is never
    /// checked for. Absent means on.
    pub(crate) fn update_auto_loaded(&mut self, raw: Option<&str>) {
        self.update_auto = raw != Some("0");
        #[cfg(not(test))]
        if let Some(handle) = crate::APP_HANDLE.get().cloned() {
            set_auto(self.update_auto, handle);
        }
    }

    /// Settings → Updates' switch. Turning it on looks right away.
    pub(crate) fn set_update_auto(&mut self, on: bool) {
        self.update_auto = on;
        self.save_update_setting(AUTO_KEY, if on { "1" } else { "0" }.into());
        #[cfg(not(test))]
        if let Some(handle) = crate::APP_HANDLE.get().cloned() {
            let underway = set_auto(on, handle.clone());
            if on && !underway && !matches!(self.update, Status::Checking) {
                check_once(handle);
            }
        }
    }

    fn save_update_setting(&mut self, key: &str, value: String) {
        let queued = crate::editor::backend::enqueue(
            &mut self.editor.backend,
            crate::editor::backend::Job::project(crate::editor::backend::Req::SetSetting {
                key: key.to_string(),
                value,
            }),
        );
        if !queued {
            self.notice = Some("the editor queue is full; the update setting was not saved".into());
        }
    }

    /// What a check found. A failed background check stays silent; one the
    /// user asked for says why. An install in progress or done is not
    /// disturbed: the running copy is still the old one, so a check would
    /// find the same release again. A found release shows as the banner, not
    /// as a toast that closes before it is read.
    pub(crate) fn update_checked(&mut self, result: Result<Option<Release>, String>) {
        if matches!(self.update, Status::Installing(_) | Status::Installed(_)) {
            return;
        }
        match result {
            Ok(Some(release)) => {
                self.update = Status::Available(release);
            }
            Ok(None) => self.update = Status::UpToDate,
            Err(error) if self.update == Status::Checking => self.update = Status::Failed(error),
            Err(_) => {}
        }
    }

    /// Look now, because the user asked.
    pub(crate) fn check_for_update(&mut self) {
        if matches!(
            self.update,
            Status::Checking | Status::Installing(_) | Status::Installed(_)
        ) {
            return;
        }
        self.update = Status::Checking;
        #[cfg(not(test))]
        if let Some(handle) = crate::APP_HANDLE.get().cloned() {
            check_once(handle);
        }
    }

    /// Install the release that was found over this copy, because the user
    /// asked. Does nothing without one, or where this copy cannot be replaced.
    pub(crate) fn install_update(&mut self) {
        let Status::Available(release) = &self.update else {
            return;
        };
        let release = release.clone();
        let Some(dir) = self.update_dir.clone() else {
            return;
        };
        // Asked for after a "Later": the banner follows the install again.
        if self.update_skipped.as_deref() == Some(&release.version) {
            self.update_skipped = None;
            self.save_update_setting(SKIPPED_KEY, String::new());
        }
        self.update = Status::Installing(release);
        #[cfg(not(test))]
        if let Some(handle) = crate::APP_HANDLE.get().cloned() {
            install_once(handle, dir);
        }
        #[cfg(test)]
        drop(dir);
    }

    /// What the installer did: the new version waits for a restart, and a
    /// failure leaves the release available to try again.
    pub(crate) fn update_installed(&mut self, result: Result<(), String>) {
        let Status::Installing(release) = &self.update else {
            return;
        };
        let release = release.clone();
        match result {
            Ok(()) => {
                self.update = Status::Installed(release);
            }
            Err(error) => {
                self.notice = Some(format!("Could not update: {error}"));
                self.update = Status::Available(release);
            }
        }
    }
}

/// One install on its own thread, reported to the app when it ends.
#[cfg(not(test))]
fn install_once(handle: rune::AppHandle<State>, dir: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("goko-update-install".into())
        .spawn(move || {
            let result = install(&base_url(), &dir);
            handle.update(move |s: &mut State, _tx| s.update_installed(result));
        });
}

/// One check on its own thread, reported to the app when it ends.
#[cfg(not(test))]
fn check_once(handle: rune::AppHandle<State>) {
    let _ = std::thread::Builder::new()
        .name("goko-update-check".into())
        .spawn(move || {
            let result = check(&manifest_url());
            handle.update(move |s: &mut State, _tx| s.update_checked(result));
        });
}

/// Turns the background check on or off. On starts the loop the first time:
/// a check right away, then every few hours; a failed one (offline, no
/// release yet) is silent and tried again sooner. Returns `true` when no
/// extra check is wanted: this call started the loop (its first check is on
/// its way), or `GOKO_NO_UPDATE_CHECK` keeps every background check off.
#[cfg(not(test))]
fn set_auto(on: bool, handle: rune::AppHandle<State>) -> bool {
    AUTO.store(on, Ordering::Relaxed);
    if std::env::var_os("GOKO_NO_UPDATE_CHECK").is_some() {
        return true;
    }
    if !on || LOOPING.swap(true, Ordering::Relaxed) {
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name("goko-update-loop".into())
        .spawn(move || {
            loop {
                let mut wait = EVERY;
                if AUTO.load(Ordering::Relaxed) {
                    let result = check(&manifest_url());
                    if result.is_err() {
                        wait = RETRY;
                    }
                    handle.update(move |s: &mut State, _tx| s.update_checked(result));
                }
                std::thread::sleep(wait);
            }
        });
    if spawned.is_err() {
        LOOPING.store(false, Ordering::Relaxed);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_higher_release_is_newer() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("0.1.10", "0.1.9"), "numbers, not text");
        assert!(newer("1.0.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn a_pre_release_is_older_than_its_release() {
        assert!(
            newer("0.2.0", "0.2.0-rc1"),
            "the release follows its candidate"
        );
        assert!(!newer("0.2.0-rc1", "0.2.0"));
        assert!(newer("0.3.0-rc1", "0.2.0"));
    }

    #[test]
    fn nonsense_is_never_newer() {
        assert!(!newer("latest", "0.1.0"));
        assert!(!newer("0.2", "0.1.0"));
        assert!(!newer("0.2.0", ""));
    }

    #[test]
    fn the_manifest_names_its_release_for_a_target_it_builds() {
        let json = r#"{"version":"0.3.1","targets":{"macos-aarch64":{"url":"u","sha256":"s"}}}"#;
        assert_eq!(release_in(json, "macos-aarch64"), Some("0.3.1".into()));
        assert_eq!(release_in(json, "linux-x86_64"), None, "no build for it");
        assert_eq!(release_in("{}", "macos-aarch64"), None);
        assert_eq!(release_in("not json", "macos-aarch64"), None);
    }

    #[test]
    fn the_manifest_carries_the_notes_when_it_has_them() {
        let json = r#"{"version":"0.3.1","targets":{"t":{}},"notes":"\n### Added\n\n- a\n"}"#;
        assert_eq!(release_in(json, "t").unwrap().notes, "### Added\n\n- a");
    }

    #[test]
    fn notes_become_headings_and_one_paragraph_per_bullet() {
        let notes = "### Added\n\n- Find in the `terminal`: opens a bar\n  that searches the pane.\n- Second.\n\n### Fixed\n\n- Third\n  - nested";
        let rows = note_rows(notes);
        assert_eq!(
            rows,
            [
                (true, "Added".to_string()),
                (
                    false,
                    "Find in the terminal: opens a bar that searches the pane.".into()
                ),
                (false, "Second.".into()),
                (true, "Fixed".into()),
                (false, "Third - nested".into()),
            ]
        );
        assert!(note_rows("").is_empty());
    }

    /// The notes view is plain text, so a markdown link (a contributor's
    /// profile) shows as its text; brackets that are not a link stay.
    #[test]
    fn notes_show_a_markdown_link_as_its_text() {
        let notes = "- Dock. By [@a](https://github.com/a) in #34 (`e183612`).\n- A [b] and [c](https://x.y/z) link, [d](u) too, [e](";
        assert_eq!(
            note_rows(notes),
            [
                (false, "Dock. By @a in #34 (e183612).".into()),
                (false, "A [b] and c link, d too, [e](".into()),
            ]
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_install_folder_is_the_one_holding_goko_app() {
        let dir = std::env::temp_dir().join(format!("goko-dir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = |app: &str| dir.join(app).join("Contents/MacOS/goko-rune");
        assert_eq!(
            dir_of(&exe("Goko.app"), Path::new("/data")),
            Some(dir.as_path())
        );
        assert_eq!(dir_of(&exe("Renamed.app"), Path::new("/data")), None);
        assert_eq!(
            dir_of(
                Path::new("/repo/target/debug/goko-rune"),
                Path::new("/data")
            ),
            None,
            "a build from source is not an installed copy"
        );
        assert_eq!(
            install_dir(),
            None,
            "the test binary is not an installed app"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn the_install_folder_is_the_data_folder_holding_goko() {
        let dir = std::env::temp_dir().join(format!("goko-dir-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("goko")).unwrap();
        std::fs::create_dir_all(dir.join("other")).unwrap();
        assert_eq!(
            dir_of(&dir.join("goko/goko-rune"), &dir).map(|d| d.canonicalize().unwrap()),
            Some(dir.canonicalize().unwrap())
        );
        assert_eq!(dir_of(&dir.join("other/goko-rune"), &dir), None);
        assert_eq!(
            install_dir(),
            None,
            "the test binary is not an installed copy"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_not_writable() {
        let dir = std::env::temp_dir();
        assert!(writable(&dir));
        assert!(!writable(&dir.join("goko-no-such-folder")));
    }

    #[test]
    fn install_runs_the_published_installer_over_the_given_folder() {
        let dir = std::env::temp_dir().join(format!("goko-install-{}", std::process::id()));
        let apps = dir.join("apps");
        std::fs::create_dir_all(&apps).unwrap();
        let base = format!("file://{}", dir.display());
        let installer = |script: &str| std::fs::write(dir.join("install.sh"), script).unwrap();

        installer(
            "set -eu\nprintf '%s' \"$GOKO_APP_DIR $GOKO_RELEASES_URL\" > \"$GOKO_APP_DIR/ran\"\n",
        );
        assert_eq!(install(&base, &apps), Ok(()));
        assert_eq!(
            std::fs::read_to_string(apps.join("ran")).unwrap(),
            format!("{} {base}", apps.display()),
            "it installs where it was told, reading the same releases"
        );

        installer("echo 'goko: starting' >&2\necho 'goko: download failed' >&2\nexit 1\n");
        assert_eq!(install(&base, &apps), Err("goko: download failed".into()));
        std::fs::remove_file(dir.join("install.sh")).unwrap();
        assert!(install(&base, &apps).is_err(), "no installer, no update");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_now_installs_a_found_release_where_it_can_and_keeps_it_on_failure() {
        let mut s = State::new(crate::test_handle());
        s.install_update();
        assert_eq!(
            s.update,
            Status::Unknown,
            "nothing found, nothing to install"
        );

        s.update_checked(Ok(Some("9.9.9".into())));
        s.install_update();
        assert_eq!(
            s.update,
            Status::Available("9.9.9".into()),
            "a copy that cannot be replaced is updated by hand"
        );

        s.update_dir = Some(std::env::temp_dir());
        s.install_update();
        assert_eq!(s.update, Status::Installing("9.9.9".into()));
        s.update_checked(Ok(None));
        s.check_for_update();
        assert_eq!(
            s.update,
            Status::Installing("9.9.9".into()),
            "a check does not disturb it"
        );

        s.update_installed(Err("goko: download failed".into()));
        assert_eq!(s.update, Status::Available("9.9.9".into()), "try again");
        assert!(
            s.notice
                .as_deref()
                .is_some_and(|n| n.contains("download failed"))
        );

        s.install_update();
        s.update_installed(Ok(()));
        assert_eq!(s.update, Status::Installed("9.9.9".into()));
        s.update_checked(Ok(Some("9.9.9".into())));
        s.check_for_update();
        assert_eq!(
            s.update,
            Status::Installed("9.9.9".into()),
            "the old copy would find the same release again"
        );
    }

    #[test]
    fn this_machine_has_a_release_target_on_the_supported_systems() {
        let expected = matches!(
            (std::env::consts::OS, std::env::consts::ARCH),
            ("macos", "aarch64") | ("linux", "x86_64" | "aarch64") | ("windows", "x86_64")
        );
        assert_eq!(target().is_some(), expected);
    }

    #[test]
    fn check_reads_a_manifest_and_reports_only_a_newer_one_built_for_here() {
        let Some(target) = target() else { return };
        let dir = std::env::temp_dir().join(format!("goko-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let url = |name: &str, version: &str, target: &str| {
            let path = dir.join(name);
            let json = format!(r#"{{"version":"{version}","targets":{{"{target}":{{}}}}}}"#);
            std::fs::write(&path, json).unwrap();
            // `file:///C:/...` on Windows, `file:///tmp/...` elsewhere.
            let path = path.display().to_string().replace('\\', "/");
            format!("file:///{}", path.trim_start_matches('/'))
        };
        assert_eq!(
            check(&url("new.json", "99.0.0", target)),
            Ok(Some("99.0.0".into()))
        );
        assert_eq!(check(&url("same.json", CURRENT, target)), Ok(None));
        assert!(
            check(&url("other.json", "99.0.0", "plan9-mips")).is_err(),
            "a release without a build for this machine is no update"
        );
        assert!(check("file:///nonexistent/latest.json").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_found_release_shows_as_the_banner_and_is_kept() {
        let mut s = State::new(crate::test_handle());
        assert_eq!(s.update_banner(), None, "nothing found, no banner");
        s.update_checked(Ok(Some("9.9.9".into())));
        assert_eq!(s.update, Status::Available("9.9.9".into()));
        assert_eq!(s.update_banner(), Some(Banner::Available("9.9.9".into())));
        assert!(s.notice.is_none(), "the banner says it, not a toast");
        s.update_checked(Err("offline".into()));
        assert_eq!(
            s.update_banner(),
            Some(Banner::Available("9.9.9".into())),
            "a failed recheck keeps it"
        );
    }

    #[test]
    fn later_hides_the_banner_until_a_newer_release_is_out() {
        let mut s = State::new(crate::test_handle());
        s.skip_update();
        assert_eq!(s.update_skipped, None, "nothing found, nothing to skip");
        s.update_checked(Ok(Some("9.9.9".into())));
        s.skip_update();
        assert_eq!(s.update_skipped.as_deref(), Some("9.9.9"));
        assert_eq!(s.update_banner(), None, "put off");
        assert_eq!(
            s.update,
            Status::Available("9.9.9".into()),
            "Settings → Updates still offers it"
        );
        s.update_checked(Ok(Some("9.9.10".into())));
        assert_eq!(
            s.update_banner(),
            Some(Banner::Available("9.9.10".into())),
            "a newer release shows again"
        );
    }

    #[test]
    fn a_skipped_version_survives_a_restart() {
        let mut s = State::new(crate::test_handle());
        s.update_skipped_loaded(Some("9.9.9"));
        s.update_checked(Ok(Some("9.9.9".into())));
        assert_eq!(s.update_banner(), None);
        s.update_skipped_loaded(Some(" "));
        assert_eq!(s.update_skipped, None, "a cleared setting skips nothing");
        s.update_skipped_loaded(None);
        assert_eq!(s.update_banner(), Some(Banner::Available("9.9.9".into())));
    }

    #[test]
    fn update_after_later_brings_the_banner_back_for_the_install() {
        let mut s = State::new(crate::test_handle());
        s.update_dir = Some(std::env::temp_dir());
        s.update_checked(Ok(Some("9.9.9".into())));
        s.skip_update();
        s.install_update();
        assert_eq!(s.update_skipped, None);
        assert_eq!(s.update_banner(), Some(Banner::Installing("9.9.9".into())));
        s.update_installed(Ok(()));
        assert_eq!(s.update_banner(), Some(Banner::Installed("9.9.9".into())));
        s.skip_update();
        assert_eq!(s.update_banner(), None, "OK closes it");
    }

    #[test]
    fn the_automatic_check_is_on_unless_turned_off() {
        let mut s = State::new(crate::test_handle());
        s.update_auto_loaded(None);
        assert!(s.update_auto, "absent means on");
        s.update_auto_loaded(Some("0"));
        assert!(!s.update_auto);
        s.update_auto_loaded(Some("1"));
        assert!(s.update_auto);
        s.set_update_auto(false);
        assert!(!s.update_auto);
        s.set_update_auto(true);
        assert!(s.update_auto);
    }

    #[test]
    fn a_failure_is_shown_only_when_the_user_asked() {
        let mut s = State::new(crate::test_handle());
        s.update_checked(Err("offline".into()));
        assert_eq!(s.update, Status::Unknown, "a background failure is silent");
        s.check_for_update();
        assert_eq!(s.update, Status::Checking);
        s.update_checked(Err("offline".into()));
        assert_eq!(s.update, Status::Failed("offline".into()));
        s.check_for_update();
        s.update_checked(Ok(None));
        assert_eq!(s.update, Status::UpToDate);
    }
}
