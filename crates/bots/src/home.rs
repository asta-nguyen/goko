//! A bot's home folder: what it is (`SOUL.md`), what it remembers
//! (`MEMORY.md`, `memory/`), and the files that point its agent at both.

use crate::error::BotError;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

pub const SOUL_FILE: &str = "SOUL.md";
pub const MEMORY_FILE: &str = "MEMORY.md";
pub const AGENTS_FILE: &str = "AGENTS.md";
pub const CLAUDE_FILE: &str = "CLAUDE.md";
pub const MEMORY_DIR: &str = "memory";
pub const MEMORY_CAP: usize = 256 * 1024;
pub const PREAMBLE_MEMORY_CAP: usize = 8 * 1024;

const SLUG_MAX: usize = 40;

/// The root that holds every bot home (`GOKO_HOME/bots`).
#[derive(Clone, Debug)]
pub struct BotsHome {
    root: PathBuf,
}

impl BotsHome {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, slug: &str) -> PathBuf {
        self.root.join(slug)
    }

    fn checked_path(&self, slug: &str) -> Result<PathBuf, BotError> {
        validate_slug(slug)?;
        Ok(self.path(slug))
    }

    /// Create the home, its `SOUL.md`, `MEMORY.md`, and `memory/`.
    pub fn create(&self, slug: &str, name: &str, purpose: &str) -> Result<PathBuf, BotError> {
        validate_slug(slug)?;
        validate_name_purpose(name, purpose)?;
        app_core::platform::create_private_dir(&self.root)?;
        let home = self.path(slug);
        match fs::create_dir(&home) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(BotError::conflict(format!(
                    "the bot home {} already exists",
                    home.display()
                )));
            }
            Err(error) => return Err(error.into()),
        }
        let purpose = purpose.trim();
        let soul = if purpose.is_empty() {
            format!("# {name}\n\nThis bot has no purpose yet.\n")
        } else {
            format!("# {name}\n\n{purpose}\n")
        };
        write_private(&home.join(SOUL_FILE), soul.as_bytes())?;
        let memory = "# Memory\n\nWhat this bot learns that helps in any chat. One dated line per fact; details go in `memory/<topic>.md`.\n";
        write_private(&home.join(MEMORY_FILE), memory.as_bytes())?;
        app_core::platform::create_private_dir(&home.join(MEMORY_DIR))?;
        Ok(home)
    }

    /// Remove the home tree, refusing a symlink or a path outside the root.
    pub fn remove(&self, slug: &str) -> Result<(), BotError> {
        let home = self.checked_path(slug)?;
        let metadata = fs::symlink_metadata(&home)?;
        if metadata.file_type().is_symlink() {
            return Err(BotError::invalid("the bot home is a symlink"));
        }
        let root = self.root.canonicalize()?;
        let resolved = home.canonicalize()?;
        if !resolved.starts_with(&root) {
            return Err(BotError::invalid("the bot home is outside the bots root"));
        }
        fs::remove_dir_all(&resolved)?;
        Ok(())
    }

    pub fn read_soul(&self, slug: &str) -> Result<String, BotError> {
        read_text(&self.checked_path(slug)?.join(SOUL_FILE))
    }

    pub fn write_soul(&self, slug: &str, text: &str) -> Result<(), BotError> {
        write_private(&self.checked_path(slug)?.join(SOUL_FILE), text.as_bytes())
    }

    pub fn read_memory(&self, slug: &str) -> Result<String, BotError> {
        read_text(&self.checked_path(slug)?.join(MEMORY_FILE))
    }

    /// At most `max` bytes of `MEMORY.md`, cut on a UTF-8 boundary.
    pub fn read_memory_capped(&self, slug: &str, max: usize) -> Result<String, BotError> {
        let bytes = fs::read(self.checked_path(slug)?.join(MEMORY_FILE))?;
        Ok(String::from_utf8_lossy(&bytes[..bytes.len().min(max)]).into_owned())
    }

    pub fn write_memory(&self, slug: &str, text: &str) -> Result<(), BotError> {
        write_private(&self.checked_path(slug)?.join(MEMORY_FILE), text.as_bytes())
    }

    /// Replace `MEMORY.md` only if it still holds `expected`.
    pub fn replace_memory(&self, slug: &str, expected: &str, text: &str) -> Result<bool, BotError> {
        let path = self.checked_path(slug)?.join(MEMORY_FILE);
        if read_text(&path)? != expected {
            return Ok(false);
        }
        write_private(&path, text.as_bytes())?;
        Ok(true)
    }

    pub fn memory_dir(&self, slug: &str) -> Result<PathBuf, BotError> {
        Ok(self.checked_path(slug)?.join(MEMORY_DIR))
    }

    /// Write `AGENTS.md` and `CLAUDE.md`, the preamble every session reads.
    pub fn write_agent_files(&self, slug: &str, text: &str) -> Result<(), BotError> {
        let home = self.checked_path(slug)?;
        write_private(&home.join(AGENTS_FILE), text.as_bytes())?;
        write_private(&home.join(CLAUDE_FILE), text.as_bytes())
    }
}

/// A slug is a single folder name under the bots root.
pub fn validate_slug(slug: &str) -> Result<(), BotError> {
    if slug.is_empty()
        || slug.len() > SLUG_MAX + 8
        || !slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || slug.starts_with('-')
        || slug.ends_with('-')
    {
        return Err(BotError::invalid("the bot folder name is not valid"));
    }
    Ok(())
}

/// A name and purpose are written into the bot's files; control characters
/// could forge their structure.
pub fn validate_name_purpose(name: &str, purpose: &str) -> Result<(), BotError> {
    if name.trim().is_empty() {
        return Err(BotError::invalid("the bot name is empty"));
    }
    if name.chars().any(char::is_control) || purpose.chars().any(char::is_control) {
        return Err(BotError::invalid(
            "the bot name and purpose cannot contain control characters",
        ));
    }
    Ok(())
}

/// A filesystem-safe, unique slug for a bot name.
pub fn free_slug(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = slugify(name);
    if !taken(&base) {
        return base;
    }
    for suffix in 2.. {
        let candidate = format!("{base}-{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!("the suffix loop always finds a free name")
}

pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.nfkd() {
        if is_combining_mark(ch) {
            continue;
        }
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
        } else if ch == 'đ' || ch == 'Đ' {
            slug.push('d');
        } else if ch.is_whitespace() || ch == '-' || ch == '_' || !ch.is_ascii() {
            slug.push('-');
        }
    }
    let slug = slug
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.len() > SLUG_MAX {
        slug[..SLUG_MAX].trim_end_matches('-').to_owned()
    } else {
        slug
    };
    let slug = if slug.is_empty() {
        "bot".to_owned()
    } else {
        slug
    };
    if is_windows_reserved(&slug) {
        format!("{slug}-bot")
    } else {
        slug
    }
}

fn is_windows_reserved(slug: &str) -> bool {
    matches!(slug, "con" | "prn" | "aux" | "nul")
        || (slug.len() == 4
            && (slug.starts_with("com") || slug.starts_with("lpt"))
            && slug.as_bytes()[3].is_ascii_digit()
            && slug.as_bytes()[3] != b'0')
}

fn read_text(path: &Path) -> Result<String, BotError> {
    fs::read_to_string(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            BotError::not_found(format!("{} is missing", path.display()))
        } else {
            BotError::storage(format!("cannot read {}: {error}", path.display()))
        }
    })
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), BotError> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(true);
    let mut file = app_core::platform::open_private(&mut options, path)?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "goko-bots-home-{tag}-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn slugify_handles_accents_reserved_names_and_collisions() {
        assert_eq!(slugify("My Bot"), "my-bot");
        assert_eq!(slugify("Đức Anh"), "duc-anh");
        assert_eq!(slugify("con"), "con-bot");
        assert_eq!(slugify("com1"), "com1-bot");
        assert_eq!(slugify("???"), "bot");
        assert_eq!(free_slug("My Bot", |_| false), "my-bot");
        assert_eq!(free_slug("My Bot", |slug| slug == "my-bot"), "my-bot-2");
        assert_eq!(
            free_slug("My Bot", |slug| slug == "my-bot" || slug == "my-bot-2"),
            "my-bot-3"
        );
    }

    #[test]
    fn create_seeds_soul_memory_and_memory_dir() {
        let dir = TempDir::new("create");
        let home = BotsHome::new(dir.path());
        let path = home.create("scout", "Scout", "Watch the repo.").unwrap();
        assert!(path.join(SOUL_FILE).exists());
        assert!(path.join(MEMORY_FILE).exists());
        assert!(path.join(MEMORY_DIR).is_dir());
        assert!(home.read_soul("scout").unwrap().contains("Watch the repo."));
        assert!(home.read_memory("scout").unwrap().contains("# Memory"));
    }

    #[cfg(unix)]
    #[test]
    fn create_writes_files_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("modes");
        let home = BotsHome::new(dir.path());
        home.create("scout", "Scout", "purpose").unwrap();
        for file in [SOUL_FILE, MEMORY_FILE] {
            let mode = fs::metadata(home.path("scout").join(file))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{file} must be 0600");
        }
    }

    #[test]
    fn create_refuses_a_bad_slug_and_control_characters() {
        let dir = TempDir::new("refuse");
        let home = BotsHome::new(dir.path());
        assert!(home.create("../scout", "Scout", "purpose").is_err());
        assert!(home.create("scout", "Sco\nut", "purpose").is_err());
        assert!(home.create("scout", "Scout", "pur\npose").is_err());
        assert!(home.create("scout", "   ", "purpose").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn remove_refuses_a_symlink() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new("symlink");
        let outside = TempDir::new("outside");
        let home = BotsHome::new(dir.path());
        fs::create_dir_all(dir.path()).unwrap();
        symlink(outside.path(), home.path("scout")).unwrap();
        assert!(home.remove("scout").is_err());
        assert!(outside.path().exists());
    }

    #[test]
    fn agent_files_are_regenerated() {
        let dir = TempDir::new("agents");
        let home = BotsHome::new(dir.path());
        home.create("scout", "Scout", "purpose").unwrap();
        home.write_agent_files("scout", "one").unwrap();
        home.write_agent_files("scout", "two").unwrap();
        assert_eq!(
            fs::read_to_string(home.path("scout").join(AGENTS_FILE)).unwrap(),
            "two"
        );
        assert_eq!(
            fs::read_to_string(home.path("scout").join(CLAUDE_FILE)).unwrap(),
            "two"
        );
    }

    #[test]
    fn memory_caps_and_preconditions() {
        let dir = TempDir::new("memory");
        let home = BotsHome::new(dir.path());
        home.create("scout", "Scout", "purpose").unwrap();
        let big = "x".repeat(300 * 1024);
        home.write_memory("scout", &big).unwrap();
        assert_eq!(home.read_memory("scout").unwrap().len(), big.len());
        assert_eq!(
            home.read_memory_capped("scout", 8 * 1024).unwrap().len(),
            8 * 1024
        );
        assert!(!home.replace_memory("scout", "not the file", "new").unwrap());
        let current = home.read_memory("scout").unwrap();
        assert!(home.replace_memory("scout", &current, "new").unwrap());
        assert_eq!(home.read_memory("scout").unwrap(), "new");
    }

    #[test]
    fn remove_deletes_the_home() {
        let dir = TempDir::new("remove");
        let home = BotsHome::new(dir.path());
        let path = home.create("scout", "Scout", "purpose").unwrap();
        home.remove("scout").unwrap();
        assert!(!path.exists());
    }
}
