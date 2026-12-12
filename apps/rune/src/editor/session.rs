//! Clean editor navigation state per checkout. File contents never live here.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::editor::backend::{self, Job, Req};
use crate::editor::state::EditorState;
use crate::editor::state::Section;
use crate::{State, View};

pub const SESSION_KEY: &str = "goko.editor.session";
const MAX_BYTES: usize = 64 * 1024;
const MAX_CHECKOUTS: usize = 20;
const MAX_TABS: usize = 50;
const MAX_PATH: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckoutSession {
    pub section: String,
    pub tabs: Vec<String>,
    pub active: Option<String>,
    pub saved_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionDoc {
    version: u8,
    pub last: Option<String>,
    pub checkouts: BTreeMap<String, CheckoutSession>,
}

#[derive(Default)]
pub struct SessionState {
    pub doc: SessionDoc,
    pub loaded: bool,
    pub saved: Option<String>,
    pub pending: Option<String>,
    pub retry_at: f64,
    pub restore: Option<RestoreQueue>,
    pub entered: bool,
    pub pending_terminal: Option<TerminalTarget>,
}

#[derive(Clone)]
pub struct TerminalTarget {
    pub session_key: String,
    pub project_id: String,
    pub cwd: String,
}

pub struct RestoreQueue {
    pub key: String,
    pub remaining: std::collections::VecDeque<String>,
    pub active: Option<String>,
    pub section: Section,
    pub in_flight: Option<String>,
}

impl Default for SessionDoc {
    fn default() -> Self {
        Self {
            version: 1,
            last: None,
            checkouts: BTreeMap::new(),
        }
    }
}

/// The key is opaque until its project and checkout are validated by the
/// registered-project/worktree lists on entry.
pub fn decode_key(key: &str) -> Option<(&str, &str)> {
    let (project, path) = key.split_once('\u{1f}')?;
    (!project.is_empty()
        && !path.is_empty()
        && path.len() <= MAX_PATH
        && !project.contains('\0')
        && !path.contains('\0'))
    .then_some((project, path))
}

pub fn parse(raw: &str) -> SessionDoc {
    if raw.len() > MAX_BYTES {
        return SessionDoc::default();
    }
    let Ok(mut doc) = serde_json::from_str::<SessionDoc>(raw) else {
        return SessionDoc::default();
    };
    if doc.version != 1 {
        return SessionDoc::default();
    }
    doc.normalize();
    doc
}

impl SessionDoc {
    fn normalize(&mut self) {
        self.checkouts.retain(|key, entry| {
            if decode_key(key).is_none() {
                return false;
            }
            if !Section::ALL.iter().any(|s| s.label() == entry.section) {
                entry.section = Section::Changes.label().to_string();
            }
            let mut seen = HashSet::new();
            entry.tabs.retain(|path| {
                !path.is_empty() && path.len() <= MAX_PATH && seen.insert(path.clone())
            });
            entry.tabs.truncate(MAX_TABS);
            if entry
                .active
                .as_ref()
                .is_none_or(|active| !entry.tabs.contains(active))
            {
                entry.active = entry.tabs.last().cloned();
            }
            true
        });
        if self
            .last
            .as_ref()
            .is_some_and(|key| !self.checkouts.contains_key(key))
        {
            self.last = None;
        }
        while self.checkouts.len() > MAX_CHECKOUTS {
            self.remove_oldest();
        }
    }

    fn remove_oldest(&mut self) {
        let oldest = self
            .checkouts
            .iter()
            .filter(|(key, _)| Some(*key) != self.last.as_ref())
            .min_by_key(|(_, entry)| entry.saved_at)
            .or_else(|| {
                self.checkouts
                    .iter()
                    .min_by_key(|(_, entry)| entry.saved_at)
            })
            .map(|(key, _)| key.clone());
        if let Some(key) = oldest {
            self.checkouts.remove(&key);
            if self.last.as_deref() == Some(key.as_str()) {
                self.last = None;
            }
        }
    }

    pub fn snapshot(&self) -> String {
        let mut doc = self.clone();
        doc.normalize();
        let mut raw = serde_json::to_string(&doc).unwrap_or_default();
        while raw.len() > MAX_BYTES {
            let oldest = doc
                .checkouts
                .iter()
                .filter(|(_, entry)| !entry.tabs.is_empty())
                .min_by_key(|(_, entry)| entry.saved_at)
                .map(|(key, _)| key.clone());
            if let Some(key) = oldest {
                let entry = doc.checkouts.get_mut(&key).unwrap();
                entry.tabs.remove(0);
                if entry
                    .active
                    .as_ref()
                    .is_none_or(|active| !entry.tabs.contains(active))
                {
                    entry.active = entry.tabs.last().cloned();
                }
            } else if !doc.checkouts.is_empty() {
                doc.remove_oldest();
            } else {
                break;
            }
            raw = serde_json::to_string(&doc).unwrap_or_default();
        }
        raw
    }
}

pub fn section(label: &str) -> Option<Section> {
    Section::ALL.into_iter().find(|s| s.label() == label)
}

impl SessionState {
    pub fn load(&mut self, raw: Option<&str>, live_key: Option<&str>) {
        let old = std::mem::take(&mut self.doc);
        self.doc = raw.map(parse).unwrap_or_default();
        self.doc.checkouts.extend(old.checkouts);
        if let Some(key) = live_key.or(old.last.as_deref()) {
            self.doc.last = Some(key.to_string());
        }
        self.saved = Some(
            raw.map(str::to_owned)
                .unwrap_or_else(|| self.doc.snapshot()),
        );
        self.loaded = true;
    }

    pub fn save_finished(&mut self, ok: bool, now: f64) {
        if let Some(snapshot) = self.pending.take() {
            if ok {
                self.saved = Some(snapshot);
            } else {
                self.retry_at = now + 1.0;
            }
        }
    }
}

/// Overlay the live checkout without mutating its saved timestamp on every
/// poll: a stable session produces no redundant settings writes.
pub fn snapshot(editor: &EditorState) -> String {
    let mut doc = editor.session.doc.clone();
    if editor.session.restore.is_none() {
        remember_live(&mut doc, editor);
    } else if let Some(key) = editor.checkout_key.as_ref() {
        doc.last = Some(key.clone());
    }
    doc.snapshot()
}

fn remember_live(saved: &mut SessionDoc, editor: &EditorState) {
    let Some(key) = editor.checkout_key.as_ref() else {
        return;
    };
    let paths: Vec<String> = editor
        .tabs
        .order
        .iter()
        .filter(|path| {
            !editor
                .doc
                .as_ref()
                .is_some_and(|d| d.path == **path && d.dirty())
                && !editor.tabs.parked_doc(path).is_some_and(|d| d.dirty())
        })
        .cloned()
        .collect();
    let active = editor
        .doc
        .as_ref()
        .filter(|d| paths.contains(&d.path))
        .map(|d| d.path.clone());
    let changed = saved.checkouts.get(key).is_none_or(|old| {
        old.section != editor.section.label() || old.tabs != paths || old.active != active
    });
    if changed {
        saved.checkouts.insert(
            key.clone(),
            CheckoutSession {
                section: editor.section.label().to_string(),
                tabs: paths,
                active,
                saved_at: crate::data::now_ms(),
            },
        );
    }
    saved.last = Some(key.clone());
}

/// Fold the live checkout into the stored doc before taking a snapshot. The
/// overlay stamps `saved_at` when the tabs or section move; stamped only on a
/// clone, every poll after a change got a new time, so every poll wrote the
/// session again and each write's reply woke the next frame.
fn keep_live(editor: &mut EditorState) {
    if editor.session.restore.is_none() && editor.checkout_key.is_some() {
        remember_checkout(editor);
    }
}

pub fn remember_checkout(editor: &mut EditorState) {
    let mut doc = std::mem::take(&mut editor.session.doc);
    remember_live(&mut doc, editor);
    editor.session.doc = doc;
}

/// Pick the target section before its reads begin, and record clean tab paths
/// for the sequential restore to reopen from disk.
pub fn restore_checkout(editor: &mut EditorState) {
    let Some(key) = editor.checkout_key.clone() else {
        return;
    };
    editor.session.restore = None;
    let Some(entry) = editor.session.doc.checkouts.get(&key) else {
        return;
    };
    if let Some(section) = section(&entry.section) {
        editor.section = section;
        editor.visited.insert(section);
    }
    if !entry.tabs.is_empty() {
        editor.session.restore = Some(RestoreQueue {
            key,
            remaining: entry.tabs.iter().cloned().collect(),
            active: entry.active.clone(),
            section: editor.section,
            in_flight: None,
        });
    }
}

pub fn cancel_restore(editor: &mut EditorState) {
    if let Some(queue) = editor.session.restore.take()
        && queue.in_flight.as_deref() == editor.doc_load.as_ref().map(|(_, path)| path.as_str())
    {
        editor.doc_load = None;
    }
}

pub fn advance_restore(editor: &mut EditorState) {
    loop {
        let Some(queue) = editor.session.restore.as_mut() else {
            return;
        };
        if editor.checkout_key.as_deref() != Some(queue.key.as_str()) {
            cancel_restore(editor);
            return;
        }
        if queue.in_flight.is_some() || editor.doc_load.is_some() {
            return;
        }
        let Some(path) = queue.remaining.pop_front() else {
            let active = queue.active.clone();
            let section = queue.section;
            editor.session.restore = None;
            if let Some(path) = active.filter(|path| editor.tabs.is_open(path)) {
                editor.activate_tab(&path);
            }
            editor.section = section;
            editor.visited.insert(section);
            return;
        };
        if editor.tabs.is_open(&path) {
            continue;
        }
        let (Some(checkout), Some(key)) = (editor.checkout.clone(), editor.checkout_key.clone())
        else {
            cancel_restore(editor);
            return;
        };
        editor.doc_seq += 1;
        let token = editor.doc_seq;
        if !editor.enqueue_read(
            checkout,
            key,
            Req::File {
                path: path.clone(),
                token,
                line: None,
            },
        ) {
            cancel_restore(editor);
            editor.notice = Some(crate::editor::state::Notice {
                text: "Backend queue is full — try again".into(),
                stale: false,
            });
            return;
        }
        editor.doc_load = Some((token, path.clone()));
        if let Some(queue) = editor.session.restore.as_mut() {
            queue.in_flight = Some(path);
        }
        return;
    }
}

pub fn file_loaded(editor: &mut EditorState, path: &str) {
    if let Some(queue) = editor.session.restore.as_mut()
        && queue.in_flight.as_deref() == Some(path)
    {
        queue.in_flight = None;
        advance_restore(editor);
    }
}

pub fn save_if_changed(editor: &mut EditorState, now: f64) {
    if !editor.session.loaded || editor.session.pending.is_some() || now < editor.session.retry_at {
        return;
    }
    keep_live(editor);
    let current = snapshot(editor);
    if editor.session.saved.as_deref() == Some(current.as_str()) {
        return;
    }
    if backend::enqueue(
        &mut editor.backend,
        Job::project(Req::SetSetting {
            key: SESSION_KEY.into(),
            value: current.clone(),
        }),
    ) {
        editor.session.pending = Some(current);
    } else {
        editor.session.retry_at = now + 1.0;
    }
}

pub fn queue_save(editor: &mut EditorState) {
    if !editor.session.loaded {
        return;
    }
    keep_live(editor);
    let current = snapshot(editor);
    if editor.session.pending.as_deref() == Some(current.as_str())
        || (editor.session.pending.is_none()
            && editor.session.saved.as_deref() == Some(current.as_str()))
    {
        return;
    }
    let _ = backend::enqueue(
        &mut editor.backend,
        Job::project(Req::SetSetting {
            key: SESSION_KEY.into(),
            value: current,
        }),
    );
}

pub fn restore_on_enter(s: &mut State) {
    if s.focused_session_key().is_none() {
        s.editor.session.entered = true;
        let _ = try_restore_last(s);
    }
}

/// Retried after projects, worktrees, or the saved setting arrive; no file or
/// Git job runs while the Terminal view is still visible.
pub fn try_restore_last(s: &mut State) -> bool {
    if !s.editor.session.entered || s.view != View::Editor {
        return false;
    }
    if s.editor.checkout_key.is_some() {
        s.editor.session.entered = false;
        return false;
    }
    if !s.editor.session.loaded || s.editor.projects_loading {
        return false;
    }
    let Some(last) = s.editor.session.doc.last.as_deref() else {
        s.editor.session.entered = false;
        return false;
    };
    let Some((project_id, path)) = decode_key(last) else {
        s.editor.session.entered = false;
        return false;
    };
    let (project_id, path) = (project_id.to_string(), path.to_string());
    let Some(project) = s
        .editor
        .projects
        .iter()
        .find(|p| p.project.id == project_id && !p.missing)
    else {
        s.editor.session.entered = false;
        return false;
    };
    if project.project.root != path {
        let list = s
            .editor
            .sidebar_worktrees
            .get(&project_id)
            .and_then(|entry| entry.list.as_ref());
        if let Some(list) = list {
            if !list.worktrees.iter().any(|w| w.path == path && !w.missing) {
                s.editor.session.entered = false;
                return false;
            }
        } else {
            let failed = s
                .editor
                .sidebar_worktrees
                .get(&project_id)
                .and_then(|entry| entry.error.as_ref())
                .is_some();
            if failed || !s.editor.request_worktrees(&project_id) {
                s.editor.session.entered = false;
            }
            return false;
        }
    }
    s.editor.session.entered = false;
    crate::editor::navigation::select_checkout(s, project_id, path.into());
    true
}

pub fn terminal_checkout(s: &State, project_id: &str, cwd: &str) -> Option<std::path::PathBuf> {
    let project = s
        .editor
        .projects
        .iter()
        .find(|p| p.project.id == project_id && !p.missing)?;
    let list = s.editor.sidebar_worktrees.get(project_id)?.list.as_ref()?;
    if !list.repo {
        let root = project.project.root.as_str();
        return (cwd == root
            || cwd
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('/')))
        .then(|| root.into());
    }
    let path = crate::data::checkout_for_cwd(&list.worktrees, cwd)?;
    list.worktrees
        .iter()
        .find(|wt| wt.path == path && !wt.missing)
        .map(|wt| wt.path.as_str().into())
}

pub fn still_registered(s: &State, project_id: &str, checkout: &std::path::Path) -> bool {
    let Some(project) = s
        .editor
        .projects
        .iter()
        .find(|p| p.project.id == project_id && !p.missing)
    else {
        return false;
    };
    checkout == std::path::Path::new(&project.project.root)
        || s.editor
            .sidebar_worktrees
            .get(project_id)
            .and_then(|e| e.list.as_ref())
            .is_some_and(|list| {
                list.worktrees
                    .iter()
                    .any(|wt| wt.path == checkout.to_string_lossy() && !wt.missing)
            })
}

pub fn try_terminal_entry(s: &mut State, tx: &mut rune::Tx) -> bool {
    let Some(target) = s.editor.session.pending_terminal.clone() else {
        return false;
    };
    if s.view != View::Terminal || s.session_by_key(&target.session_key).is_none() {
        s.editor.session.pending_terminal = None;
        return false;
    }
    let entry = s.editor.sidebar_worktrees.get(&target.project_id);
    if entry.is_none_or(|e| e.list.is_none() && e.error.is_none()) {
        return false;
    }
    s.editor.session.pending_terminal = None;
    let pending = if let Some(checkout) = terminal_checkout(s, &target.project_id, &target.cwd) {
        crate::editor::navigation::PendingNav::EnterEditor {
            project_id: target.project_id,
            checkout,
        }
    } else {
        s.notice = Some("Terminal checkout is no longer registered".into());
        crate::editor::navigation::PendingNav::SetView(View::Editor)
    };
    crate::editor::navigation::navigate(s, pending, tx);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::backend::{Reply, ReplyData};
    use crate::editor::navigation::{self, PendingNav};
    use std::path::PathBuf;

    #[test]
    fn round_trip_and_invalid_document_fall_back() {
        let mut doc = SessionDoc::default();
        let key = "p\u{1f}/work/a".to_string();
        doc.last = Some(key.clone());
        doc.checkouts.insert(
            key.clone(),
            CheckoutSession {
                section: "Files".into(),
                tabs: vec!["src/a.rs".into(), "src/b.rs".into()],
                active: Some("src/a.rs".into()),
                saved_at: 1,
            },
        );
        let loaded = parse(&doc.snapshot());
        assert_eq!(loaded.last.as_deref(), Some(key.as_str()));
        assert_eq!(loaded.checkouts[&key].active.as_deref(), Some("src/a.rs"));
        assert!(parse("{}").checkouts.is_empty());
        assert!(parse(&"{".repeat(MAX_BYTES + 1)).checkouts.is_empty());
        assert!(
            parse(r#"{"version":2,"last":null,"checkouts":{}}"#)
                .checkouts
                .is_empty()
        );
        assert_eq!(decode_key(&key), Some(("p", "/work/a")));
        assert_eq!(decode_key("missing"), None);
    }

    #[test]
    fn trims_oldest_checkouts_and_paths_without_losing_last() {
        let mut doc = SessionDoc::default();
        let current = "p0\u{1f}/work/0".to_string();
        doc.last = Some(current.clone());
        for n in 0..25 {
            doc.checkouts.insert(
                format!("p{n}\u{1f}/work/{n}"),
                CheckoutSession {
                    section: "Files".into(),
                    tabs: (0..60).map(|i| format!("{i}.rs")).collect(),
                    active: Some("59.rs".into()),
                    saved_at: n,
                },
            );
        }
        let loaded = parse(&doc.snapshot());
        assert_eq!(loaded.checkouts.len(), MAX_CHECKOUTS);
        assert_eq!(loaded.last.as_deref(), Some(current.as_str()));
        assert_eq!(loaded.checkouts[&current].tabs.len(), MAX_TABS);
        assert_eq!(loaded.checkouts[&current].active.as_deref(), Some("49.rs"));
        assert!(!loaded.checkouts.contains_key("p1\u{1f}/work/1"));
    }

    #[test]
    fn oversized_tab_paths_trim_to_bounded_document() {
        let mut doc = SessionDoc::default();
        let key = "p\u{1f}/work/a".to_string();
        doc.last = Some(key.clone());
        doc.checkouts.insert(
            key.clone(),
            CheckoutSession {
                section: "Unknown".into(),
                tabs: (0..50)
                    .map(|i| format!("{i}-{}", "x".repeat(1000)))
                    .collect(),
                active: Some("gone".into()),
                saved_at: 0,
            },
        );
        assert!(doc.snapshot().len() <= MAX_BYTES);
        assert_eq!(parse(&doc.snapshot()).checkouts[&key].section, "Changes");
        assert!(parse(&doc.snapshot()).checkouts[&key].active.is_some());
        doc.checkouts
            .get_mut(&key)
            .unwrap()
            .tabs
            .push("x".repeat(MAX_PATH + 1));
        assert!(
            !parse(&doc.snapshot()).checkouts[&key]
                .tabs
                .iter()
                .any(|p| p.len() > MAX_PATH)
        );
    }

    #[test]
    fn setting_load_preserves_a_checkout_chosen_before_the_read_landed() {
        let mut session = SessionState::default();
        let old = "p1\u{1f}/work/a".to_string();
        let current = "p2\u{1f}/work/b".to_string();
        session.doc.checkouts.insert(
            current.clone(),
            CheckoutSession {
                section: "Files".into(),
                tabs: vec!["b.rs".into()],
                active: Some("b.rs".into()),
                saved_at: 2,
            },
        );
        let mut saved = SessionDoc {
            last: Some(old.clone()),
            ..Default::default()
        };
        saved.checkouts.insert(
            old.clone(),
            CheckoutSession {
                section: "Changes".into(),
                tabs: vec!["a.rs".into()],
                active: Some("a.rs".into()),
                saved_at: 1,
            },
        );
        session.load(Some(&saved.snapshot()), Some(&current));
        assert!(session.loaded);
        assert_eq!(session.doc.last.as_deref(), Some(current.as_str()));
        assert_eq!(session.doc.checkouts.len(), 2);
    }

    #[test]
    fn failed_or_refused_session_save_keeps_the_newest_snapshot() {
        let mut session = SessionState {
            pending: Some("new".into()),
            ..Default::default()
        };
        session.save_finished(false, 10.0);
        assert!(session.pending.is_none());
        assert_eq!(session.retry_at, 11.0);
        session.pending = Some("newer".into());
        session.save_finished(true, 12.0);
        assert_eq!(session.saved.as_deref(), Some("newer"));

        let mut state = crate::State::new(crate::test_handle());
        state.editor.session.load(None, None);
        state.editor.backend.shutdown(); // a refused queue cannot arm a pending save
        state.editor.checkout_key = Some("p\u{1f}/work/a".into());
        save_if_changed(&mut state.editor, 20.0);
        assert!(state.editor.session.pending.is_none());
        assert_eq!(state.editor.session.retry_at, 21.0);
    }

    #[test]
    fn tab_restore_reads_one_at_a_time_and_user_navigation_cancels_it() {
        let mut state = crate::State::new(crate::test_handle());
        let key = "p\u{1f}/work/a".to_string();
        state.editor.project_id = Some("p".into());
        state.editor.checkout = Some(PathBuf::from("/work/a"));
        state.editor.checkout_key = Some(key.clone());
        state.editor.session.doc.checkouts.insert(
            key.clone(),
            CheckoutSession {
                section: "History".into(),
                tabs: vec!["a.rs".into(), "b.rs".into()],
                active: Some("a.rs".into()),
                saved_at: 1,
            },
        );
        restore_checkout(&mut state.editor);
        advance_restore(&mut state.editor);
        assert_eq!(
            state
                .editor
                .doc_load
                .as_ref()
                .map(|(_, path)| path.as_str()),
            Some("a.rs")
        );
        assert_eq!(
            state
                .editor
                .session
                .restore
                .as_ref()
                .unwrap()
                .remaining
                .len(),
            1
        );
        let first = state.editor.doc_load.as_ref().unwrap().0;
        state.editor.apply_reply(Reply {
            req: Req::File {
                path: "a.rs".into(),
                token: first,
                line: None,
            },
            generation: 0,
            checkout_key: Some(key.clone()),
            result: Ok(ReplyData::File(app_core::git_view::GitViewFile {
                path: "a.rs".into(),
                kind: "text",
                text: Some("a".into()),
                truncated: false,
                size: 1,
            })),
        });
        assert_eq!(
            state
                .editor
                .doc_load
                .as_ref()
                .map(|(_, path)| path.as_str()),
            Some("b.rs")
        );
        let second = state.editor.doc_load.as_ref().unwrap().0;
        state.editor.apply_reply(Reply {
            req: Req::File {
                path: "b.rs".into(),
                token: second,
                line: None,
            },
            generation: 0,
            checkout_key: Some(key),
            result: Ok(ReplyData::File(app_core::git_view::GitViewFile {
                path: "b.rs".into(),
                kind: "text",
                text: Some("b".into()),
                truncated: false,
                size: 1,
            })),
        });
        assert!(state.editor.session.restore.is_none());
        assert_eq!(state.editor.tabs.order, vec!["a.rs", "b.rs"]);
        assert_eq!(
            state.editor.doc.as_ref().map(|d| d.path.as_str()),
            Some("a.rs")
        );
        assert_eq!(state.editor.section, Section::History);

        state.editor.tabs.clear();
        state.editor.doc = None;
        state
            .editor
            .session
            .doc
            .checkouts
            .get_mut("p\u{1f}/work/a")
            .unwrap()
            .tabs = vec!["missing.rs".into()];
        restore_checkout(&mut state.editor);
        advance_restore(&mut state.editor);
        assert_eq!(
            state
                .editor
                .doc_load
                .as_ref()
                .map(|(_, path)| path.as_str()),
            Some("missing.rs")
        );
        let mut tx = rune::Tx::default();
        navigation::navigate(
            &mut state,
            PendingNav::SetView(crate::View::Terminal),
            &mut tx,
        );
        assert!(state.editor.session.restore.is_none());
        assert!(state.editor.doc_load.is_none());
    }

    #[test]
    fn restore_opens_missing_and_binary_files_read_only_and_skips_duplicates() {
        let mut state = crate::State::new(crate::test_handle());
        let key = "p\u{1f}/work/a".to_string();
        state.editor.project_id = Some("p".into());
        state.editor.checkout = Some(PathBuf::from("/work/a"));
        state.editor.checkout_key = Some(key.clone());
        state.editor.session.doc.checkouts.insert(
            key.clone(),
            CheckoutSession {
                section: "Files".into(),
                tabs: vec!["gone.rs".into(), "gone.rs".into(), "asset.bin".into()],
                active: Some("gone.rs".into()),
                saved_at: 1,
            },
        );
        restore_checkout(&mut state.editor);
        advance_restore(&mut state.editor);
        for (path, kind) in [("gone.rs", "missing"), ("asset.bin", "binary")] {
            let (token, loading) = state.editor.doc_load.as_ref().unwrap();
            assert_eq!(loading, path);
            state.editor.apply_reply(Reply {
                req: Req::File {
                    path: path.into(),
                    token: *token,
                    line: None,
                },
                generation: 0,
                checkout_key: Some(key.clone()),
                result: Ok(ReplyData::File(app_core::git_view::GitViewFile {
                    path: path.into(),
                    kind,
                    text: None,
                    truncated: false,
                    size: 0,
                })),
            });
        }
        assert!(state.editor.session.restore.is_none());
        assert_eq!(state.editor.tabs.order, vec!["gone.rs", "asset.bin"]);
        assert_eq!(
            state.editor.doc.as_ref().map(|d| d.kind),
            Some(crate::editor::draft::DocKind::Missing)
        );
        assert!(!state.editor.doc.as_ref().unwrap().kind.editable());
        assert_eq!(
            state.editor.tabs.parked_doc("asset.bin").map(|d| d.kind),
            Some(crate::editor::draft::DocKind::Binary)
        );
    }

    #[test]
    fn refused_restore_read_drops_queue_without_latching_a_token() {
        let mut state = crate::State::new(crate::test_handle());
        state.editor.project_id = Some("p".into());
        state.editor.checkout = Some(PathBuf::from("/work/a"));
        let key = "p\u{1f}/work/a".to_string();
        state.editor.checkout_key = Some(key.clone());
        state.editor.session.doc.checkouts.insert(
            key,
            CheckoutSession {
                section: "Files".into(),
                tabs: vec!["one.rs".into()],
                active: None,
                saved_at: 1,
            },
        );
        state.editor.backend.shutdown();
        restore_checkout(&mut state.editor);
        advance_restore(&mut state.editor);
        assert!(state.editor.doc_load.is_none());
        assert!(state.editor.session.restore.is_none());
        assert!(
            state
                .editor
                .notice
                .as_ref()
                .unwrap()
                .text
                .contains("queue is full")
        );
    }

    #[test]
    fn a_changed_tab_list_is_written_once_not_every_poll() {
        let mut state = crate::State::new(crate::test_handle());
        let (backend, jobs) = backend::channel_backend();
        state.editor.backend = backend;
        state.editor.session.loaded = true;
        state.editor.session.saved = Some(snapshot(&state.editor));
        state.editor.checkout_key = Some("p\u{1f}/work/a".into());
        state.editor.tabs.order.push("Cargo.toml".into());
        save_if_changed(&mut state.editor, 1.0);
        assert!(jobs.try_recv().is_ok(), "the new tab list is saved");
        state.editor.session.save_finished(true, 1.0);
        // Later polls, a few milliseconds apart, see nothing new to write.
        for frame in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            save_if_changed(&mut state.editor, 1.0 + frame as f64);
            assert!(
                jobs.try_recv().is_err(),
                "poll {frame} wrote the session again"
            );
        }
    }

    #[test]
    fn quit_queues_current_snapshot_behind_an_older_pending_write() {
        let mut state = crate::State::new(crate::test_handle());
        let (backend, jobs) = backend::channel_backend();
        state.editor.backend = backend;
        state.editor.session.loaded = true;
        let current = snapshot(&state.editor);
        state.editor.session.saved = Some(current.clone());
        state.editor.session.pending = Some("a newer state now superseded".into());
        queue_save(&mut state.editor);
        let job = jobs
            .try_recv()
            .expect("the latest snapshot must follow the old write");
        assert!(
            matches!(job.req, Req::SetSetting { key, value } if key == SESSION_KEY && value == current)
        );
    }

    #[test]
    fn first_editor_entry_restores_last_only_without_a_focused_terminal() {
        let mut state = crate::State::new(crate::test_handle());
        let root = "/work/a";
        let key = format!("p\u{1f}{root}");
        state.editor.projects.push(app_core::projects::ProjectView {
            project: app_core::store::Project {
                id: "p".into(),
                name: "A".into(),
                root: root.into(),
                workspace_id: app_core::store::DEFAULT_WORKSPACE_ID.into(),
                created_at: 0,
            },
            missing: false,
            parent_project_id: None,
        });
        let mut doc = SessionDoc {
            last: Some(key.clone()),
            ..Default::default()
        };
        doc.checkouts.insert(
            key.clone(),
            CheckoutSession {
                section: "Files".into(),
                tabs: vec!["a.rs".into()],
                active: Some("a.rs".into()),
                saved_at: 1,
            },
        );
        state.editor.session.load(Some(&doc.snapshot()), None);
        state.editor.session.entered = true;
        assert!(!try_restore_last(&mut state), "the Terminal does no reads");
        state.view = View::Editor;
        assert!(try_restore_last(&mut state));
        assert_eq!(state.editor.checkout, Some(PathBuf::from(root)));
        assert_eq!(
            state
                .editor
                .session
                .restore
                .as_ref()
                .unwrap()
                .in_flight
                .as_deref(),
            Some("a.rs")
        );
        assert!(!state.editor.session.entered);

        let mut vanished = crate::State::new(crate::test_handle());
        vanished.editor.session.load(Some(&doc.snapshot()), None);
        vanished.view = View::Editor;
        vanished.editor.session.entered = true;
        assert!(!try_restore_last(&mut vanished));
        assert!(vanished.editor.checkout.is_none());
        assert_eq!(
            vanished.editor.session.doc.last.as_deref(),
            Some(key.as_str())
        );
    }

    #[test]
    fn saved_worktree_waits_for_its_list_and_never_runs_before_editor_entry() {
        let mut state = crate::State::new(crate::test_handle());
        let (backend, jobs) = backend::channel_backend();
        state.editor.backend = backend;
        state.editor.projects.push(app_core::projects::ProjectView {
            project: app_core::store::Project {
                id: "p".into(),
                name: "A".into(),
                root: "/work/root".into(),
                workspace_id: app_core::store::DEFAULT_WORKSPACE_ID.into(),
                created_at: 0,
            },
            missing: false,
            parent_project_id: None,
        });
        let key = "p\u{1f}/work/feature".to_string();
        let mut doc = SessionDoc {
            last: Some(key.clone()),
            ..Default::default()
        };
        doc.checkouts.insert(
            key.clone(),
            CheckoutSession {
                section: "Files".into(),
                tabs: vec!["src/a.rs".into()],
                active: Some("src/a.rs".into()),
                saved_at: 1,
            },
        );
        state.editor.session.load(Some(&doc.snapshot()), None);
        state.editor.session.entered = true;
        assert!(!try_restore_last(&mut state));
        assert!(jobs.try_recv().is_err());
        state.view = View::Editor;
        assert!(!try_restore_last(&mut state));
        assert!(state.editor.checkout.is_none(), "do not open the root");
        assert!(matches!(
            jobs.try_recv().unwrap().req,
            Req::Worktrees(ref pid) if pid == "p"
        ));
        state.apply_reply(Reply {
            req: Req::Worktrees("p".into()),
            generation: 0,
            checkout_key: None,
            result: Ok(ReplyData::Worktrees(app_core::worktrees::WorktreeList {
                repo: true,
                worktrees: vec![
                    app_core::worktrees::WorktreeInfo {
                        name: "root".into(),
                        path: "/work/root".into(),
                        branch: None,
                        head: String::new(),
                        is_root: true,
                        missing: false,
                        dirty: None,
                        changed: None,
                    },
                    app_core::worktrees::WorktreeInfo {
                        name: "feature".into(),
                        path: "/work/feature".into(),
                        branch: None,
                        head: String::new(),
                        is_root: false,
                        missing: false,
                        dirty: None,
                        changed: None,
                    },
                ],
            })),
        });
        assert!(try_restore_last(&mut state));
        assert_eq!(state.editor.checkout, Some(PathBuf::from("/work/feature")));
        assert_eq!(
            state
                .editor
                .session
                .restore
                .as_ref()
                .unwrap()
                .in_flight
                .as_deref(),
            Some("src/a.rs")
        );
    }
}
