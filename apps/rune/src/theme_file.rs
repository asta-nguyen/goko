//! Theme files: the bundled palettes (`apps/rune/themes/*.toml`, embedded)
//! and the user's `<GOKO_HOME>/themes/*.toml`, parsed into an `Ink`. A key a
//! user theme leaves out takes bundled Dark+'s or Light's value.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rune::Color;
use serde::Deserialize;

use crate::theme::{Ink, c};

pub const MAX_FILE_BYTES: u64 = 64 * 1024;
pub const MAX_USER_THEMES: usize = 64;

const BUNDLED_IDS: [&str; 7] = [
    "dark",
    "light",
    "one-dark",
    "catppuccin-mocha",
    "dracula",
    "github-dark",
    "github-light",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Bundled,
    User(PathBuf),
}

pub struct ThemeEntry {
    pub id: String,
    pub name: String,
    pub source: Source,
    pub ink: Result<Ink, String>,
    /// A user file's modified time when it was read, to notice an edit.
    pub mtime: Option<SystemTime>,
}

/// The stored choice that follows the OS appearance (bundled Dark+ or Light).
pub const SYSTEM: &str = "system";

/// The ink for a stored choice: `system` is bundled Dark+ or Light by the
/// OS appearance, and so is an id that is missing or failed to parse.
pub fn resolve(entries: &[ThemeEntry], choice: &str, os_dark: bool) -> Ink {
    entries
        .iter()
        .find(|entry| entry.id == choice)
        .and_then(|entry| entry.ink.as_ref().ok())
        .copied()
        .unwrap_or_else(|| base_ink(os_dark))
}

/// The bundled themes, then the user's from `dir`.
pub fn all(dir: &Path) -> Vec<ThemeEntry> {
    let mut entries = bundled();
    entries.extend(load_user(dir));
    entries
}

/// A user entry read again from its file; `None` for a bundled one.
pub fn reload(entry: &ThemeEntry) -> Option<ThemeEntry> {
    match &entry.source {
        Source::User(path) => Some(load_user_file(path.clone())),
        Source::Bundled => None,
    }
}

/// A user file's modified time now.
pub fn modified(entry: &ThemeEntry) -> Option<SystemTime> {
    match &entry.source {
        Source::User(path) => std::fs::metadata(path).and_then(|m| m.modified()).ok(),
        Source::Bundled => None,
    }
}

/// The seven built-ins, in the picker's order.
pub fn bundled() -> Vec<ThemeEntry> {
    [
        ("dark", include_str!("../themes/dark.toml")),
        ("light", include_str!("../themes/light.toml")),
        ("one-dark", include_str!("../themes/one-dark.toml")),
        (
            "catppuccin-mocha",
            include_str!("../themes/catppuccin-mocha.toml"),
        ),
        ("dracula", include_str!("../themes/dracula.toml")),
        ("github-dark", include_str!("../themes/github-dark.toml")),
        ("github-light", include_str!("../themes/github-light.toml")),
    ]
    .into_iter()
    .map(|(id, src)| parse(id, src, Source::Bundled))
    .collect()
}

/// `<goko home>/themes`.
pub fn themes_dir(home: &Path) -> PathBuf {
    home.join("themes")
}

/// Every `*.toml` regular file in `dir`, sorted by file name, at most
/// `MAX_USER_THEMES`. A missing or unreadable dir gives an empty Vec.
pub fn load_user(dir: &Path) -> Vec<ThemeEntry> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = read_dir
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("toml"))
        .filter(|path| {
            std::fs::metadata(path)
                .map(|meta| meta.is_file())
                .unwrap_or(false)
        })
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    files.truncate(MAX_USER_THEMES);
    files.into_iter().map(load_user_file).collect()
}

fn load_user_file(path: PathBuf) -> ThemeEntry {
    let id = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .to_string();
    let source = Source::User(path.clone());
    let metadata = std::fs::metadata(&path);
    let mtime = metadata.as_ref().ok().and_then(|m| m.modified().ok());
    let failed = |message: String| ThemeEntry {
        id: id.clone(),
        name: id.clone(),
        source: source.clone(),
        ink: Err(message),
        mtime,
    };
    let metadata = match metadata {
        Ok(metadata) => metadata,
        Err(error) => return failed(error.to_string()),
    };
    if metadata.len() > MAX_FILE_BYTES {
        return failed("file is larger than 64 KiB".to_string());
    }
    let src = match std::fs::read_to_string(&path) {
        Ok(src) => src,
        Err(error) => return failed(error.to_string()),
    };
    let mut entry = parse(&id, &src, source);
    entry.mtime = mtime;
    if id == SYSTEM || BUNDLED_IDS.contains(&id.as_str()) {
        entry.ink = Err(format!("id \"{id}\" is used by a built-in theme"));
    }
    entry
}

/// Parse one theme. `id` is the file stem.
pub fn parse(id: &str, src: &str, source: Source) -> ThemeEntry {
    let name = toml::from_str::<Header>(src)
        .ok()
        .and_then(|header| header.name)
        .unwrap_or_else(|| id.to_string());
    let raw = match toml::from_str::<RawTheme>(src) {
        Ok(raw) => raw,
        Err(error) => {
            return ThemeEntry {
                id: id.to_string(),
                name,
                source,
                ink: Err(error.to_string()),
                mtime: None,
            };
        }
    };
    let ink = if raw.schema_version != 1 {
        Err(format!("unsupported schema_version {}", raw.schema_version))
    } else {
        ink_of(&raw, Some(&base_ink(raw.dark)))
    };
    ThemeEntry {
        id: id.to_string(),
        name: raw.name,
        source,
        ink,
        mtime: None,
    }
}

#[derive(Deserialize)]
struct Header {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTheme {
    schema_version: u32,
    name: String,
    dark: bool,
    kit: Option<String>,
    ui: Option<RawUi>,
    terminal: Option<RawTerminal>,
    syntax: Option<RawSyntax>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUi {
    bg: Option<String>,
    panel: Option<String>,
    text: Option<String>,
    muted: Option<String>,
    accent: Option<String>,
    primary: Option<String>,
    border: Option<String>,
    success: Option<String>,
    warning: Option<String>,
    danger: Option<String>,
    on_primary: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTerminal {
    foreground: Option<String>,
    background: Option<String>,
    cursor: Option<String>,
    ansi: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSyntax {
    keyword: Option<String>,
    string: Option<String>,
    number: Option<String>,
    comment: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    function: Option<String>,
    property: Option<String>,
}

/// Bundled Dark+ or Light: what System shows, and the values a user theme's
/// missing keys take.
pub fn base_ink(dark: bool) -> Ink {
    let src = if dark {
        include_str!("../themes/dark.toml")
    } else {
        include_str!("../themes/light.toml")
    };
    let raw: RawTheme = toml::from_str(src).expect("bundled base theme parses");
    ink_of(&raw, None).expect("bundled base theme is complete")
}

/// The theme's ink: a present key must be valid, a missing one takes `base`'s
/// value (and is an error when there is no base: the bundled bases are complete).
fn ink_of(raw: &RawTheme, base: Option<&Ink>) -> Result<Ink, String> {
    let pick = |key: &str, value: Option<&String>, fallback: Option<Color>| match value {
        Some(value) => parse_color(key, value),
        None => fallback.ok_or_else(|| format!("{key}: missing")),
    };
    let ui = raw.ui.as_ref();
    let ui_key = |key: &str, field: fn(&RawUi) -> &Option<String>, of: fn(&Ink) -> Color| {
        pick(
            &format!("ui.{key}"),
            ui.and_then(|ui| field(ui).as_ref()),
            base.map(of),
        )
    };
    let bg = ui_key("bg", |u| &u.bg, |b| b.bg)?;
    let text = ui_key("text", |u| &u.text, |b| b.text)?;

    // The terminal's own colours default to this theme's text and background.
    let terminal = raw.terminal.as_ref();
    let term_key = |key: &str, field: fn(&RawTerminal) -> &Option<String>, own: Color| {
        pick(
            &format!("terminal.{key}"),
            terminal.and_then(|t| field(t).as_ref()),
            Some(own),
        )
    };
    let ansi = match terminal.and_then(|t| t.ansi.as_ref()) {
        Some(values) if values.len() != 16 => {
            return Err(format!(
                "terminal.ansi: expected 16 entries, got {}",
                values.len()
            ));
        }
        Some(values) => {
            let mut out = [0u32; 16];
            for (i, value) in values.iter().enumerate() {
                out[i] = parse_hex(&format!("terminal.ansi[{i}]"), value)?;
            }
            out
        }
        None => base
            .map(|b| b.ansi)
            .ok_or_else(|| "terminal.ansi: missing".to_string())?,
    };

    let s = raw.syntax.as_ref();
    let syntax_values = [
        ("keyword", s.and_then(|s| s.keyword.as_ref())),
        ("string", s.and_then(|s| s.string.as_ref())),
        ("number", s.and_then(|s| s.number.as_ref())),
        ("comment", s.and_then(|s| s.comment.as_ref())),
        ("type", s.and_then(|s| s.kind.as_ref())),
        ("function", s.and_then(|s| s.function.as_ref())),
        ("property", s.and_then(|s| s.property.as_ref())),
    ];
    let mut syntax = [Color::TRANSPARENT; 7];
    for (i, (key, value)) in syntax_values.into_iter().enumerate() {
        syntax[i] = pick(&format!("syntax.{key}"), value, base.map(|b| b.syntax[i]))?;
    }

    let neutral_kit = match raw.kit.as_deref() {
        None => false,
        Some("neutral") => true,
        Some(other) => return Err(format!("kit: expected \"neutral\", got {other:?}")),
    };

    Ok(Ink {
        dark: raw.dark,
        bg,
        panel: ui_key("panel", |u| &u.panel, |b| b.panel)?,
        text,
        muted: ui_key("muted", |u| &u.muted, |b| b.muted)?,
        accent: ui_key("accent", |u| &u.accent, |b| b.accent)?,
        primary: ui_key("primary", |u| &u.primary, |b| b.primary)?,
        border: ui_key("border", |u| &u.border, |b| b.border)?,
        success: ui_key("success", |u| &u.success, |b| b.success)?,
        warning: ui_key("warning", |u| &u.warning, |b| b.warning)?,
        danger: ui_key("danger", |u| &u.danger, |b| b.danger)?,
        claude: c("#D97757"),
        white: ui_key("on_primary", |u| &u.on_primary, |b| b.white)?,
        dim: c("#9d9d9d"),
        term_fg: term_key("foreground", |t| &t.foreground, text)?,
        term_bg: term_key("background", |t| &t.background, bg)?,
        cursor: term_key("cursor", |t| &t.cursor, text)?,
        ansi,
        syntax,
        neutral_kit,
    })
}

fn parse_color(key: &str, value: &str) -> Result<Color, String> {
    let hex = parse_hex(key, value)?;
    Ok(c(&format!("#{hex:06x}")))
}

fn parse_hex(key: &str, value: &str) -> Result<u32, String> {
    let bytes = value.as_bytes();
    if bytes.len() != 7
        || bytes[0] != b'#'
        || !bytes[1..].iter().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(format!("{key}: expected #rrggbb, got {value:?}"));
    }
    u32::from_str_radix(&value[1..], 16)
        .map_err(|_| format!("{key}: expected #rrggbb, got {value:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    fn err_of(ink: &Result<Ink, String>) -> &str {
        match ink {
            Err(message) => message,
            Ok(_) => panic!("expected error"),
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "goko-theme-file-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ink(entries: &[ThemeEntry], id: &str) -> Ink {
        let entry = entries.iter().find(|e| e.id == id).unwrap();
        entry
            .ink
            .as_ref()
            .copied()
            .unwrap_or_else(|m| panic!("{id}: {m}"))
    }

    /// Spot values copied from the palettes the bundled files replaced, so a
    /// slip in a file shows up here.
    #[test]
    fn bundled_files_keep_the_builtin_palettes() {
        let entries = bundled();
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, BUNDLED_IDS);
        let dark = ink(&entries, "dark");
        assert_eq!(dark.bg, c("#1e1e1e"));
        assert_eq!(dark.ansi[0], 0x2e3436);
        assert_eq!(dark.syntax[0], c("#569cd6"));
        assert!(dark.dark && dark.neutral_kit);
        let light = ink(&entries, "light");
        assert_eq!(light.bg, c("#f5f7fa"));
        assert_eq!(light.ansi[7], 0x555555);
        assert!(!light.dark && light.neutral_kit);
        let dracula = ink(&entries, "dracula");
        assert_eq!(dracula.bg, c("#282a36"));
        assert_eq!(dracula.white, c("#282a36"));
        assert_eq!(dracula.ansi[1], 0xff5555);
        assert_eq!(dracula.syntax[6], c("#ffb86c"));
        assert!(!dracula.neutral_kit);
        let one_dark = ink(&entries, "one-dark");
        assert_eq!(one_dark.primary, c("#61afef"));
        assert!(!one_dark.neutral_kit);
        assert!(!ink(&entries, "github-light").dark);
        assert_eq!(ink(&entries, "catppuccin-mocha").ansi[15], 0xa6adc8);
        assert_eq!(ink(&entries, "github-dark").syntax[1], c("#a5d6ff"));
    }

    #[test]
    fn resolve_falls_back_like_system() {
        let mut entries = bundled();
        entries.push(parse(
            "broken",
            "schema_version = 2\nname = \"B\"\ndark = true\n",
            Source::Bundled,
        ));
        let light_bg = base_ink(false).bg;
        assert_eq!(resolve(&entries, SYSTEM, false).bg, light_bg);
        assert_eq!(resolve(&entries, SYSTEM, true).bg, c("#1e1e1e"));
        assert_eq!(resolve(&entries, "nonsense", false).bg, light_bg);
        assert_eq!(resolve(&entries, "broken", false).bg, light_bg);
        assert_eq!(resolve(&entries, "dracula", false).bg, c("#282a36"));
    }

    #[test]
    fn reload_reads_an_edited_user_file() {
        let dir = temp_dir("reload");
        let path = dir.join("mine.toml");
        let write = |bg: &str| {
            let src =
                format!("schema_version = 1\nname = \"Mine\"\ndark = true\n[ui]\nbg = \"{bg}\"\n");
            std::fs::write(&path, src).unwrap();
        };
        write("#111111");
        let entries = load_user(&dir);
        assert_eq!(entries[0].mtime, modified(&entries[0]));
        write("#222222");
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_ne!(entries[0].mtime, modified(&entries[0]));
        let fresh = reload(&entries[0]).unwrap();
        assert_eq!(fresh.ink.unwrap().bg, c("#222222"));
        assert_eq!(fresh.mtime, Some(later));
        assert!(reload(&bundled()[0]).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn minimal_dark_theme_falls_back_to_dark() {
        let entry = parse(
            "custom",
            "schema_version = 1\nname = \"Custom\"\ndark = true\n[ui]\nbg = \"#1a1b26\"\n",
            Source::User(PathBuf::from("custom.toml")),
        );
        assert_eq!(entry.name, "Custom");
        let ink = entry.ink.unwrap_or_else(|message| panic!("{message}"));
        let base = base_ink(true);
        assert_eq!(ink.bg, theme::c("#1a1b26"));
        assert_eq!(ink.text, base.text);
        assert_eq!(ink.ansi, base.ansi);
        assert_eq!(ink.term_bg, theme::c("#1a1b26"));
        assert_eq!(ink.term_fg, base.text);
    }

    #[test]
    fn minimal_light_theme_falls_back_to_light() {
        let entry = parse(
            "custom",
            "schema_version = 1\nname = \"Custom\"\ndark = false\n[ui]\nbg = \"#1a1b26\"\n",
            Source::User(PathBuf::from("custom.toml")),
        );
        assert_eq!(entry.name, "Custom");
        let ink = entry.ink.unwrap_or_else(|message| panic!("{message}"));
        let base = base_ink(false);
        assert_eq!(ink.bg, theme::c("#1a1b26"));
        assert_eq!(ink.text, base.text);
        assert_eq!(ink.ansi, base.ansi);
        assert_eq!(ink.term_bg, theme::c("#1a1b26"));
        assert_eq!(ink.term_fg, base.text);
    }

    #[test]
    fn parse_rejects_invalid_themes() {
        let ansi15 = format!(
            "schema_version = 1\nname = \"Bad\"\ndark = true\n[terminal]\nansi = [{}]\n",
            vec!["\"#000000\""; 15].join(", ")
        );
        let cases: [(&str, &str); 5] = [
            (
                "bad hex",
                "schema_version = 1\nname = \"Bad\"\ndark = true\n[ui]\nbg = \"red\"\n",
            ),
            ("ansi count", ansi15.as_str()),
            (
                "unknown key",
                "schema_version = 1\nname = \"Bad\"\ndark = true\n[ui]\nwat = \"#000000\"\n",
            ),
            (
                "schema version",
                "schema_version = 2\nname = \"Bad\"\ndark = true\n",
            ),
            ("toml syntax", "schema_version = 1\nname = [\n"),
        ];
        for (label, src) in cases {
            let entry = parse("bad", src, Source::Bundled);
            assert!(entry.ink.is_err(), "{label}");
        }

        let bad_hex = parse(
            "bad",
            "schema_version = 1\nname = \"Bad\"\ndark = true\n[ui]\nbg = \"red\"\n",
            Source::Bundled,
        );
        assert_eq!(err_of(&bad_hex.ink), "ui.bg: expected #rrggbb, got \"red\"");

        let bad_schema = parse(
            "bad",
            "schema_version = 2\nname = \"Bad\"\ndark = true\n",
            Source::Bundled,
        );
        assert_eq!(err_of(&bad_schema.ink), "unsupported schema_version 2");
    }

    #[test]
    fn load_user_reads_toml_files_in_order() {
        let dir = temp_dir("load");
        std::fs::write(
            dir.join("a-good.toml"),
            "schema_version = 1\nname = \"Good\"\ndark = true\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("b-bad.toml"),
            "schema_version = 1\nname = \"Bad\"\ndark = true\n[ui]\nbg = \"nope\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("dracula.toml"),
            "schema_version = 1\nname = \"Dracula Clone\"\ndark = true\n",
        )
        .unwrap();
        std::fs::write(dir.join("notes.txt"), "not a theme").unwrap();
        std::fs::write(
            dir.join("z-big.toml"),
            vec![b'#'; MAX_FILE_BYTES as usize + 1],
        )
        .unwrap();

        let entries = load_user(&dir);
        assert_eq!(entries.len(), 4);
        let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["a-good", "b-bad", "dracula", "z-big"]);
        assert_eq!(entries[0].source, Source::User(dir.join("a-good.toml")));
        assert!(entries[0].ink.is_ok());
        assert_eq!(entries[1].name, "Bad");
        assert!(entries[1].ink.is_err());
        assert_eq!(entries[2].name, "Dracula Clone");
        assert_eq!(
            err_of(&entries[2].ink),
            "id \"dracula\" is used by a built-in theme"
        );
        assert_eq!(err_of(&entries[3].ink), "file is larger than 64 KiB");

        let missing = dir.join("missing");
        assert!(load_user(&missing).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
