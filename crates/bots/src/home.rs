//! A bot's home folder: `GOKO_HOME/bots/<slug>/` with its soul, memory, and
//! the agent files regenerated at every session start.

use crate::error::BotError;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// `MEMORY.md` is capped here; `memory forget` refuses to edit a larger file
/// rather than truncating it.
pub const MEMORY_CAP: usize = 256 * 1024;
/// The preamble reads at most this much of `MEMORY.md`.
pub const MEMORY_READ_CAP: usize = 8 * 1024;
/// `AGENTS.md` and `CLAUDE.md` are capped here.
pub const PREAMBLE_CAP: usize = 16 * 1024;

/// The seed text of a new `MEMORY.md`: a short intro and no facts.
const MEMORY_INTRO: &str = "# Memory

What this bot learned. One fact per line.
";
/// The purpose line of a bot created without one.
pub const NO_PURPOSE: &str = "This bot has no purpose yet.";

/// Windows device names a folder may not use.
const RESERVED_SLUGS: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A bot's home folder. Every path this type opens is resolved under the
/// root; a symlink or a path outside it is refused.
#[derive(Clone, Debug)]
pub struct BotsHome {
    root: PathBuf,
}

impl BotsHome {
    /// A home at an existing `root`. A symlinked root is refused.
    pub fn at(root: impl Into<PathBuf>) -> Result<Self, BotError> {
        let root = root.into();
        let home = Self { root };
        if let Ok(meta) = fs::symlink_metadata(home.root()) {
            if meta.file_type().is_symlink() {
                return Err(BotError::invalid(format!(
                    "the bot home {} is a symlink",
                    home.root().display()
                )));
            }
            if !meta.is_dir() {
                return Err(BotError::invalid(format!(
                    "the bot home {} is not a folder",
                    home.root().display()
                )));
            }
        }
        Ok(home)
    }

    /// Create `root` (mode 0700) and seed `SOUL.md`, `MEMORY.md`, and
    /// `memory/`. Every file is written 0600 on Unix.
    pub fn create(root: &Path, name: &str, purpose: &str) -> Result<Self, BotError> {
        validate_name(name)?;
        validate_purpose(purpose)?;
        app_core::platform::create_private_dir(root).map_err(|error| {
            BotError::internal(format!("cannot create {}: {error}", root.display()))
        })?;
        Self::seed(root, name, purpose)
    }

    pub(crate) fn create_exclusive(
        root: &Path,
        name: &str,
        purpose: &str,
    ) -> Result<Self, BotError> {
        validate_name(name)?;
        validate_purpose(purpose)?;
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(root)?;
        match Self::seed(root, name, purpose) {
            Err(error) => {
                let _ = fs::remove_dir_all(root);
                Err(error)
            }
            ok => ok,
        }
    }

    fn seed(root: &Path, name: &str, purpose: &str) -> Result<Self, BotError> {
        let home = Self::at(root)?;
        home.write_soul(name, purpose)?;
        home.write_memory(MEMORY_INTRO)?;
        app_core::platform::create_private_dir(&home.memory_dir()).map_err(|error| {
            BotError::internal(format!(
                "cannot create {}: {error}",
                home.memory_dir().display()
            ))
        })?;
        Ok(home)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Remove the home and everything in it.
    pub fn remove(&self) -> Result<(), BotError> {
        match fs::remove_dir_all(&self.root) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(BotError::internal(
                format!("cannot remove {}: {error}", self.root.display()),
            )),
            _ => Ok(()),
        }
    }

    pub fn soul_path(&self) -> Result<PathBuf, BotError> {
        self.resolve("SOUL.md")
    }

    pub fn memory_path(&self) -> Result<PathBuf, BotError> {
        self.resolve("MEMORY.md")
    }

    pub fn memory_dir(&self) -> PathBuf {
        self.root.join("memory")
    }

    pub fn read_soul(&self) -> Result<String, BotError> {
        let path = self.soul_path()?;
        match fs::read_to_string(&path) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(BotError::internal(format!(
                "cannot read {}: {error}",
                path.display()
            ))),
        }
    }

    /// The purpose line of `SOUL.md`: everything after its `# <name>` heading.
    pub fn read_purpose(&self) -> Result<String, BotError> {
        let soul = self.read_soul()?;
        let purpose = soul
            .split_once("\n\n")
            .map(|(_, purpose)| purpose.trim())
            .unwrap_or("");
        Ok(if purpose.is_empty() {
            NO_PURPOSE.to_owned()
        } else {
            purpose.to_owned()
        })
    }

    /// Write `SOUL.md` as `# <name>` and the purpose (or the no-purpose line).
    pub fn write_soul(&self, name: &str, purpose: &str) -> Result<(), BotError> {
        validate_name(name)?;
        validate_purpose(purpose)?;
        let purpose = if purpose.trim().is_empty() {
            NO_PURPOSE
        } else {
            purpose.trim()
        };
        self.write_private(&self.soul_path()?, &format!("# {name}\n\n{purpose}\n"))
    }

    /// Replace only the `SOUL.md` heading with `# <name>`, keeping the body
    /// as it is, since the body may hold several paragraphs.
    pub fn rename_soul(&self, name: &str) -> Result<(), BotError> {
        validate_name(name)?;
        let soul = self.read_soul()?;
        let Some((_, body)) = soul.split_once('\n') else {
            return self.write_soul(name, "");
        };
        self.write_private(&self.soul_path()?, &format!("# {name}\n{body}"))
    }

    pub fn read_memory(&self) -> Result<String, BotError> {
        let path = self.memory_path()?;
        match fs::read_to_string(&path) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(BotError::internal(format!(
                "cannot read {}: {error}",
                path.display()
            ))),
        }
    }

    /// Write `MEMORY.md`; a body over [`MEMORY_CAP`] is refused.
    pub fn write_memory(&self, text: &str) -> Result<(), BotError> {
        if text.len() > MEMORY_CAP {
            return Err(BotError::invalid(
                "MEMORY.md is larger than 256 KiB; shorten it before writing",
            ));
        }
        self.write_private(&self.memory_path()?, text)
    }

    /// The preamble's view of memory: its first [`MEMORY_READ_CAP`] bytes.
    pub fn memory_head(&self) -> Result<String, BotError> {
        let text = self.read_memory()?;
        Ok(truncate(&text, MEMORY_READ_CAP).to_owned())
    }

    /// Write `AGENTS.md` and `CLAUDE.md` with the same preamble.
    pub fn write_agent_files(&self, preamble: &str) -> Result<(), BotError> {
        let preamble = truncate(preamble, PREAMBLE_CAP);
        self.write_private(&self.resolve("AGENTS.md")?, preamble)?;
        self.write_private(&self.resolve("CLAUDE.md")?, preamble)
    }

    fn write_private(&self, path: &Path, text: &str) -> Result<(), BotError> {
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.create(true).write(true).truncate(true);
        let mut file = app_core::platform::open_private(&mut options, path).map_err(|error| {
            BotError::internal(format!("cannot write {}: {error}", path.display()))
        })?;
        file.write_all(text.as_bytes()).map_err(|error| {
            BotError::internal(format!("cannot write {}: {error}", path.display()))
        })
    }

    /// Resolve a relative path under the root. `..`, an absolute path, a
    /// symlinked component, or a result outside the root is refused.
    fn resolve(&self, relative: &str) -> Result<PathBuf, BotError> {
        let relative = Path::new(relative);
        if relative.is_absolute() {
            return Err(BotError::invalid(format!(
                "{relative:?} must be relative to the bot home"
            )));
        }
        let mut path = self.root.clone();
        for component in relative.components() {
            match component {
                Component::Normal(part) => {
                    path.push(part);
                    if let Ok(meta) = fs::symlink_metadata(&path) {
                        if meta.file_type().is_symlink() {
                            return Err(BotError::invalid(format!(
                                "{} is a symlink",
                                path.display()
                            )));
                        }
                    }
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(BotError::invalid(format!(
                        "{relative:?} leaves the bot home"
                    )));
                }
            }
        }
        if !path.starts_with(&self.root) {
            return Err(BotError::invalid(format!(
                "{relative:?} leaves the bot home"
            )));
        }
        Ok(path)
    }
}

/// A name is written into the bot's files, so a control character or a line
/// break is refused.
pub fn validate_name(name: &str) -> Result<(), BotError> {
    if name.trim().is_empty() {
        return Err(BotError::invalid("the bot name is empty"));
    }
    validate_text("name", name)
}

pub fn validate_purpose(purpose: &str) -> Result<(), BotError> {
    validate_text("purpose", purpose)
}

fn validate_text(label: &str, text: &str) -> Result<(), BotError> {
    if text.chars().any(|c| c.is_control()) {
        return Err(BotError::invalid(format!(
            "the bot {label} contains a control character or a line break"
        )));
    }
    Ok(())
}

/// The slug for `name`: lowercased, `[a-z0-9-]` only, made unique against
/// `taken` with `-2`, `-3`, and suffixed `-bot` for a Windows device name.
pub fn slug_for(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut slug = String::new();
    for character in name.to_lowercase().chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-' {
            slug.push(character);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        slug = "bot".to_owned();
    }
    if RESERVED_SLUGS.contains(&slug.as_str()) {
        slug.push_str("-bot");
    }
    if !taken(&slug) {
        return slug;
    }
    for suffix in 2.. {
        let candidate = format!("{slug}-{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!("an unbounded suffix always finds a free slug")
}

/// The longest prefix of `text` no longer than `cap`, on a character boundary.
pub fn truncate(text: &str, cap: usize) -> &str {
    if text.len() <= cap {
        return text;
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::{slug_for, BotsHome, MEMORY_CAP, NO_PURPOSE};
    use crate::error::BotError;
    use app_core::test_support::TempDir;
    use std::collections::HashSet;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn home() -> (TempDir, BotsHome) {
        let temp = TempDir::new("bot-home");
        let root = temp.path().join("bots/scout");
        let home = BotsHome::create(&root, "Scout", "Watch the repo").unwrap();
        (temp, home)
    }

    #[cfg(unix)]
    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_new_home_has_the_three_seeds() {
        let (temp, home) = home();
        assert!(home.root().is_dir());
        assert_eq!(home.root(), temp.path().join("bots/scout"));
        assert!(home.read_soul().unwrap().contains("# Scout"));
        assert!(home.read_soul().unwrap().contains("Watch the repo"));
        assert!(home
            .read_memory()
            .unwrap()
            .contains("What this bot learned"));
        assert!(home.memory_dir().is_dir());
        #[cfg(unix)]
        {
            assert_eq!(mode(home.root()), 0o700);
            assert_eq!(mode(&home.soul_path().unwrap()), 0o600);
            assert_eq!(mode(&home.memory_path().unwrap()), 0o600);
        }
    }

    #[test]
    fn an_empty_purpose_uses_the_no_purpose_line() {
        let temp = TempDir::new("bot-home-empty");
        let home = BotsHome::create(&temp.path().join("bots/empty"), "Empty", "").unwrap();
        assert!(home.read_soul().unwrap().contains(NO_PURPOSE));
    }

    #[test]
    fn slugs_collide_with_a_suffix_and_windows_names_get_bot() {
        let mut taken = HashSet::new();
        let first = slug_for("Scout", |slug| taken.contains(slug));
        taken.insert(first.clone());
        assert_eq!(first, "scout");
        let second = slug_for("scout!", |slug| taken.contains(slug));
        assert_eq!(second, "scout-2");
        taken.insert(second);
        let third = slug_for("SCOUT", |slug| taken.contains(slug));
        assert_eq!(third, "scout-3");

        assert_eq!(slug_for("con", |_| false), "con-bot");
        assert_eq!(slug_for("CON", |_| false), "con-bot");
        assert_eq!(slug_for("Lpt9", |_| false), "lpt9-bot");
        assert_eq!(slug_for("  ", |_| false), "bot");
    }

    #[test]
    fn a_name_or_purpose_with_a_control_character_is_refused() {
        let temp = TempDir::new("bot-home-control");
        let root = temp.path().join("bots/bad");
        assert!(BotsHome::create(&root, "bad\nname", "p").is_err());
        assert!(BotsHome::create(&root, "ok", "bad\rpurpose").is_err());
        assert!(BotsHome::create(&root, "ok", "tab\there").is_err());
        assert!(BotsHome::create(&root, "ok", "fine").is_ok());
    }

    #[test]
    fn a_parent_path_or_a_symlink_outside_the_root_is_refused() {
        let (temp, home) = home();
        let error = home.soul_path().unwrap();
        assert!(error.starts_with(home.root()));
        assert!(matches!(home.write_agent_files("x"), Ok(())));

        let outside = temp.path().join("outside.md");
        std::fs::write(&outside, "outside").unwrap();
        #[cfg(unix)]
        {
            std::fs::remove_file(home.memory_path().unwrap()).unwrap();
            std::os::unix::fs::symlink(&outside, home.root().join("MEMORY.md")).unwrap();
            let refused = home.read_memory();
            assert!(refused.is_err(), "a symlinked memory must be refused");
        }

        let mut escaped = home.clone();
        escaped.root = home.root().join("..").join("..");
        assert!(escaped.resolve("../outside.md").is_err());
    }

    #[test]
    fn a_symlinked_root_is_refused() {
        let temp = TempDir::new("bot-home-root-link");
        let real = temp.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        #[cfg(unix)]
        {
            let link = temp.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(BotsHome::at(link).is_err());
        }
        #[cfg(not(unix))]
        assert!(BotsHome::at(real).is_ok());
    }

    #[test]
    fn agent_files_are_regenerated_and_identical() {
        let (_temp, home) = home();
        home.write_agent_files("first").unwrap();
        assert_eq!(
            std::fs::read_to_string(home.root().join("AGENTS.md")).unwrap(),
            "first"
        );
        assert_eq!(
            std::fs::read_to_string(home.root().join("CLAUDE.md")).unwrap(),
            "first"
        );
        home.write_agent_files("second").unwrap();
        assert_eq!(
            std::fs::read_to_string(home.root().join("AGENTS.md")).unwrap(),
            "second"
        );
        #[cfg(unix)]
        assert_eq!(mode(&home.root().join("AGENTS.md")), 0o600);
    }

    #[test]
    fn memory_over_the_cap_is_refused_and_its_head_is_capped() {
        let (_temp, home) = home();
        let large = "x".repeat(MEMORY_CAP + 1);
        let refused: BotError = home.write_memory(&large).unwrap_err();
        assert!(refused.message.contains("256 KiB"));
        let exactly = "y".repeat(MEMORY_CAP);
        home.write_memory(&exactly).unwrap();
        assert_eq!(home.memory_head().unwrap().len(), super::MEMORY_READ_CAP);
    }
}
