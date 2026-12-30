//! Editor workspace state: real projects/checkouts, per-section data,
//! open documents and the worker/ACP handles. Pure data plus the small
//! helpers every section shares; behaviour lives in the sibling modules.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use app_core::acp::AcpAgent;
use app_core::git_view::{self, GitViewBranch, GitViewChanges, GitViewCommit, GitViewStash};
use app_core::projects::ProjectView;
use app_core::worktrees::WorktreeList;
use rune::edit::TextEdit;
use rune_kit::diff::DiffState;
use rune_kit::{FileNode, Kit, TreeModel};

use crate::State;
use crate::editor::acp::Acp;
use crate::editor::backend::Backend;
use crate::editor::code::CodeState;
use crate::editor::draft::OpenDoc;
use crate::editor::history_layout;
use crate::editor::indent::UnitChoice;
use crate::editor::lsp::Lsp;
use crate::editor::navigation::{self, Guard};
use crate::editor::session::SessionState;
use crate::editor::table::TableState;
use crate::editor::tabs::Tabs;

/// Identity of one checkout inside the editor: `project_id` + canonical path.
pub fn checkout_key(project_id: &str, checkout: &std::path::Path) -> String {
    format!("{project_id}\u{1f}{}", checkout.display())
}

/// The workspace's sections, in tab order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Section {
    Files,
    Changes,
    History,
    Stashes,
    Servers,
}

impl Section {
    pub const ALL: [Section; 5] = [
        Section::Files,
        Section::Changes,
        Section::History,
        Section::Stashes,
        Section::Servers,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Section::Files => "Files",
            Section::Changes => "Changes",
            Section::History => "History",
            Section::Stashes => "Stashes",
            Section::Servers => "Servers",
        }
    }
}

/// A one-line notice under the section bar: load failures keep cached data
/// visible (`stale`), hard failures show `error`.
#[derive(Clone, Debug)]
pub struct Notice {
    pub text: String,
    pub stale: bool,
}

/// How a changed-file list lays out its rows (the `View` context-menu
/// choice on the Changes list and the History commit detail's list).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ListView {
    /// Flat rows in the list's own order.
    List,
    /// Files nest under one folder row per directory, derived from each
    /// entry's path.
    #[default]
    Tree,
}

/// How the Changes changed-file list groups its rows (the `Group By`
/// context-menu choice).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ChangeGroup {
    /// The canonical groups in desktop order: conflicts → staged →
    /// unstaged → untracked.
    None,
    /// A `Tracked` group (staged, unstaged, conflicts) and an `Untracked`
    /// group.
    TrackedUntracked,
    /// A `Staged` group (staged, conflicts) and an `Unstaged` group
    /// (unstaged plus untracked); a path that is both staged and unstaged
    /// appears in both.
    #[default]
    StagedUnstaged,
}

/// An open view menu on a changed-file list — opened on empty space at a
/// secondary-press point or anchored under the header's view button, and
/// opened on a file row with `path` set so the menu also offers "Open File".
#[derive(Clone, Debug, PartialEq)]
pub enum ListMenu {
    Point {
        x: f32,
        y: f32,
        /// The row the menu was opened on; `None` for a list-level open.
        path: Option<String>,
    },
    Anchor,
}

impl ListMenu {
    /// The window point a point-opened menu shows at; `None` when it is
    /// anchored to an element instead.
    pub fn point(&self) -> Option<(f32, f32)> {
        match *self {
            ListMenu::Point { x, y, .. } => Some((x, y)),
            ListMenu::Anchor => None,
        }
    }

    /// The row path a row-opened menu acts on; `None` for a list-level open.
    pub fn path(&self) -> Option<&str> {
        match self {
            ListMenu::Point { path, .. } => path.as_deref(),
            ListMenu::Anchor => None,
        }
    }
}

/// How the Files tree treats a row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileMark {
    Tracked,
    /// Ignored by Git: openable, dimmed.
    Ignored,
    /// A wholly ignored directory, shown as a dimmed leaf folder.
    IgnoredDir,
    /// A folder created in the app that holds nothing yet.
    EmptyDir,
}

/// Text search's path filters and replacement fields.
pub struct SearchFields {
    pub include: TextEdit,
    pub exclude: TextEdit,
    pub replace: TextEdit,
}

impl Default for SearchFields {
    fn default() -> Self {
        SearchFields {
            include: TextEdit::new(""),
            exclude: TextEdit::new(""),
            replace: TextEdit::new(""),
        }
    }
}

pub struct FilesState {
    /// Every path `git ls-files` reported for the checkout (cached).
    pub paths: Vec<String>,
    /// What Git ignores (`dir/` for a collapsed directory), shown dimmed.
    pub ignored: Vec<String>,
    /// The folder file list hit its cap; the tree shows the truncation note.
    pub truncated: bool,
    /// The filename filter text (what the input edits).
    pub filter: TextEdit,
    /// Content-search query input (debounced into `search.pending`).
    pub search_edit: TextEdit,
    /// Text search's path filters and replacement (boxed: rarely used, and
    /// the state stays small on the stack).
    pub search_fields: Box<SearchFields>,
    /// The TreeModel the FileTree view renders; rebuilt from `paths`+`filter`.
    pub model: TreeModel<FileNode<FileMark>>,
    pub model_checkout: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    /// Content-search state (debounced query → worker).
    pub search: search_state::Search,
    /// Ignored directories the user opened: the entries one level below
    /// each, keyed by the directory's path. Cleared with the checkout.
    pub ignored_open: std::collections::BTreeMap<String, Vec<String>>,
    /// Folders created here that hold nothing yet (Git lists no empty
    /// folders). Cleared with the checkout.
    pub empty_dirs: std::collections::BTreeSet<String>,
    /// An entry to open the tree on once the next file list lands.
    pub reveal: Option<String>,
    /// The tree row to scroll into view once the tree shows.
    pub scroll_to: Option<String>,
    /// The checkout key and path of the active tab the tree last followed
    /// (`EditorState::follow_active_doc`); a tab change moves it on.
    pub followed: Option<(String, String)>,
    pub drag: Option<FileDrag>,
    /// The entry awaiting a Move-to-Trash confirmation.
    pub delete_prompt: Option<String>,
    /// The path awaiting the "stage with conflict markers" confirmation.
    pub stage_prompt: Option<String>,
    /// The open doc's path while "Reload from disk" asks before replacing
    /// unsaved edits.
    pub reload_prompt: Option<String>,
    /// The row context menu: the entry it was opened on and where.
    pub menu: Option<FileMenu>,
    pub actions_open: bool,
    /// The code surface's context menu: where the secondary press landed.
    pub code_menu: Option<(f32, f32)>,
    /// A name being typed in the tree itself: a new entry or a rename.
    pub inline: Option<InlineEdit>,
    /// Entries copied or cut in the tree, waiting for Paste.
    pub clipboard: Option<FileClip>,
    /// The folder files dragged in from another app would land in (`""` is
    /// the checkout root); `None` while no such drag is over the tree.
    pub drop_target: Option<String>,
}

/// The tree row that stands in for an entry being created, under its folder.
pub const NEW_ENTRY: &str = "\u{1}new";

/// A name typed in place in the Files tree.
pub struct InlineEdit {
    pub kind: InlineKind,
    pub edit: TextEdit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineKind {
    /// A new file or folder in `dir` (`""` is the root); the name may hold
    /// `/` to make folders on the way.
    New { dir: String, folder: bool },
    /// A new name for the entry `id`.
    Rename { id: String },
}

impl InlineKind {
    /// The tree row the field sits on.
    pub fn row_id(&self) -> String {
        match self {
            InlineKind::New { dir, .. } if dir.is_empty() => NEW_ENTRY.to_string(),
            InlineKind::New { dir, .. } => format!("{dir}/{NEW_ENTRY}"),
            InlineKind::Rename { id } => id.clone(),
        }
    }
}

/// Entries put on the tree's clipboard with Copy or Cut.
#[derive(Clone, Debug)]
pub struct FileClip {
    pub checkout_key: String,
    pub ids: Vec<String>,
    pub cut: bool,
}

/// A tree row's context menu, opened by a secondary press at (`x`, `y`).
pub struct FileMenu {
    pub id: String,
    pub x: f32,
    pub y: f32,
}

pub struct FileDrag {
    pub checkout_key: String,
    pub source: String,
    pub target: Option<String>,
}

/// Search bookkeeping kept beside the files section: the debounced query and
/// the last result set, both scoped to the checkout they were issued for.
pub mod search_state {
    use app_core::git_view::GitViewSearch;
    use std::collections::HashMap;

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub enum SearchMode {
        #[default]
        Content,
        Concept,
    }

    #[derive(Clone, Debug, Default, Eq, PartialEq)]
    pub enum IndexStatus {
        #[default]
        Idle,
        Building {
            done: usize,
            total: usize,
        },
        Truncated,
        Failed(String),
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct PassRecord {
        pub checkout_key: String,
        pub finished: f64,
        pub ok: bool,
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    pub enum SyncState {
        #[default]
        Idle,
        Waiting {
            query: String,
            deadline: f64,
        },
        Expired {
            query: String,
        },
    }

    #[derive(Default)]
    pub struct Search {
        /// Last query actually issued to the worker (staleness check).
        pub query: String,
        /// Debounce bookkeeping: (query, due-seconds on the poll clock).
        pub pending: Option<(String, f64)>,
        pub results: Option<GitViewSearch>,
        pub checkout: Option<String>,
        pub searching: bool,
        pub error: Option<String>,
        /// The Files aside shows the results instead of the tree. Set when a
        /// query is issued (or the go-to-definition fallback shows its
        /// results); cleared when the box is cleared or shortened, when the
        /// file filter is edited, and on a checkout switch.
        pub open: bool,
        pub mode: SearchMode,
        pub index: IndexStatus,
        /// One record per checkout key, so switching away and back keeps it.
        pub last_pass: HashMap<String, PassRecord>,
        pub sync: SyncState,
        /// The pane's `Aa`, `ab|` and `.*` toggles (Text mode).
        pub options: app_core::text_search::SearchOptions,
        /// The Text query last issued, with its toggles and path filters;
        /// a reply that answers another one is dropped.
        pub issued: Option<Box<app_core::project_search::ProjectQuery>>,
        /// The include/exclude and replace rows show.
        pub filters_open: bool,
        pub replace_open: bool,
        /// A Replace all waiting for its confirmation.
        pub replace_prompt: Option<Box<ReplacePrompt>>,
        /// A replace is being written.
        pub replacing: bool,
        /// Result groups folded by the user, by path.
        pub folded: std::collections::HashSet<String>,
    }

    /// What a Replace all will change, shown for confirmation.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ReplacePrompt {
        pub query: app_core::project_search::ProjectQuery,
        pub replacement: String,
        pub paths: Vec<String>,
        pub matches: usize,
        /// The results stopped at their cap, so files past it stay as they are.
        pub truncated: bool,
    }
}

impl ChangesState {
    /// Empty per-checkout state, used on checkout switches.
    pub fn empty() -> ChangesState {
        ChangesState {
            data: None,
            checkout: None,
            loading: false,
            error: None,
            selected: None,
            layer: None,
            patch_path: None,
            patch: None,
            diff: DiffState::new(Vec::new()),
            patch_loading: false,
            filter: TextEdit::new(""),
            collapsed: HashSet::new(),
            discard_prompt: None,
            abort_prompt: None,
            busy: None,
            group: ChangeGroup::default(),
            menu: None,
        }
    }

    /// Checkout-switch reset: `group` is a session preference and stays
    /// (the shared `EditorState::list_view` lives outside this struct);
    /// everything per-checkout returns to empty.
    pub fn reset(&mut self) {
        *self = ChangesState {
            group: self.group,
            ..ChangesState::empty()
        };
    }
}

pub struct ChangesState {
    pub data: Option<GitViewChanges>,
    pub checkout: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    /// Selected status path for the patch pane (`None` = repo overview layers).
    pub selected: Option<String>,
    /// Diff layer currently shown in the patch pane: `working`, `staged`,
    /// `unstaged`, `commit:<id>`, `stash@{n}`… — mirrors the desktop `layer`.
    pub layer: Option<String>,
    pub patch_path: Option<String>,
    /// Loaded patch for `layer`/`patch_path`.
    pub patch: Option<Patch>,
    /// rune-kit diff model backing the patch pane's `DiffView`; refreshed
    /// with `set_files(parse(&patch.raw))` when a matching diff reply lands.
    pub diff: DiffState,
    pub patch_loading: bool,
    /// Filename filter TextEdit for the changes list.
    pub filter: TextEdit,
    /// Collapsed group keys in the changes list.
    pub collapsed: HashSet<String>,
    /// Discard confirmation target (layer + path).
    pub discard_prompt: Option<(String, String)>,
    /// The in-progress operation awaiting its "Abort the {op}?"
    /// confirmation (`merge`/`rebase`/`cherry-pick`/`revert`).
    pub abort_prompt: Option<&'static str>,
    /// Commit message draft TextEdit lives in CommitState.
    pub busy: Option<&'static str>,
    /// `Group By` mode for the list — a session preference, so
    /// [`ChangesState::reset`] keeps it across checkout switches.
    pub group: ChangeGroup,
    /// Open context menu on the list (secondary-press point).
    pub menu: Option<ListMenu>,
}

/// A fetched unified diff plus its parsed rune-kit model inputs.
#[derive(Clone)]
pub struct Patch {
    pub label: String,
    pub raw: String,
    pub truncated: bool,
    pub binary: bool,
    pub files: Vec<app_core::git_view::StatusEntry>,
    pub detail: Option<git_view::GitViewCommitDetail>,
    /// Checkout key the patch was fetched for — `patch::patch_fresh` hides
    /// the pane when it no longer matches the live checkout.
    pub checkout: String,
}

pub struct HistoryState {
    pub commits: Vec<GitViewCommit>,
    pub next_skip: Option<u64>,
    pub checkout: Option<String>,
    pub branch: Option<String>,
    /// Checkout-relative file scope; `Some` shows that file's history.
    pub path: Option<String>,
    /// `true` shows the whole commit detail in a file scope; `false` limits it
    /// to the scoped file.
    pub show_all_files: bool,
    /// Branch filter options loaded for the picker.
    pub branches: Vec<GitViewBranch>,
    /// Open/search state of the branch `Combobox`.
    pub branch_picker: rune_kit::ComboboxState,
    pub loading: bool,
    pub loading_more: bool,
    /// The last page-one read found an unborn HEAD (no commits at all).
    pub empty_repo: bool,
    pub error: Option<String>,
    /// Selected commit id (detail pane).
    pub selected: Option<String>,
    /// Detail patch for the selected commit.
    pub detail: Option<Patch>,
    pub detail_loading: bool,
    /// `(commit id, error)` when the selected commit's patch failed to load;
    /// the detail pane shows it with Retry instead of "Select a commit".
    pub detail_error: Option<(String, String)>,
    /// Search text filtering commit subjects (desktop match dimming/jump).
    pub filter: TextEdit,
    /// Repo-wide matches for the filter, so the count and Prev/Next cover
    /// commits that are not loaded yet.
    pub search: HistorySearch,
    /// Persisted layout (columns px + detail height), loaded from settings.
    pub layout: history_layout::HistoryLayout,
    pub layout_dirty: bool,
    /// A `SetSetting` write for `layout` is on the worker lane; the reply
    /// (ok or err) releases it so a refused queue can retry bounded.
    pub layout_save_pending: bool,
    /// Jump target while a filter match is active (history view seam).
    pub jump_to: Option<String>,
    /// rune-kit diff model for the commit-detail patch pane.
    pub diff: DiffState,
    /// Table row/keyboard/column-width state for the history `Table`.
    pub table: TableState,
    /// History root height measured by `on_layout_tx`; feeds the detail
    /// pane's render clamp. Kept per-state so parallel `Runtime` instances
    /// (tests, multi-window) never share a stale measurement.
    pub measured_root_height: f32,
    /// History root width measured by `on_layout_tx`; feeds the Right
    /// position's detail-width render clamp.
    pub measured_root_width: f32,
    /// Toolbar height measured by `on_layout_tx`: 34 on one line, taller
    /// when a narrow pane wraps its controls. 0 until measured.
    pub measured_toolbar_height: f32,
    /// Measured width of a commit row's description cell; caps the ref
    /// pills so the subject keeps room. 0 until measured.
    pub desc_width: f32,
    /// Detail pane height measured by `on_layout_tx`; feeds the metadata
    /// scroll cap in `commit_detail`.
    pub measured_detail_height: f32,
    /// Open commit-row context menu: target commit id plus the secondary
    /// press point in window coordinates. `history::view` renders it with
    /// the kit `context_menu`; `on_close`/item picks and `history::poll`
    /// clear it.
    pub row_menu: Option<HistoryRowMenu>,
    /// Commit-detail copy feedback — `(commit id, copied-at)`; the header
    /// shows "Copied" for `commit_detail::COPY_FEEDBACK_MS` like desktop's
    /// `copyNote` timer, and `history::poll` expires it.
    pub copied_hash: Option<(String, std::time::Instant)>,
    /// Precomputed/cached commit lane graph; recomputed only when commits change.
    pub graph: Option<std::sync::Arc<crate::editor::history_graph::GraphLayout>>,
    /// Open context menu on the detail's changed-file list.
    pub file_menu: Option<ListMenu>,
    /// Collapsed directory paths in the detail's `Tree` view.
    pub collapsed_dirs: HashSet<String>,
    /// The commit whose message body the detail shows in full (`Show more`);
    /// every other commit's body is clamped.
    pub body_expanded: Option<String>,
    /// One-shot: scroll the installed commit patch to the file scope.
    pub scroll_pending: bool,
}

/// The repo-wide history filter search: the query being typed waits out a
/// short debounce, then one git walk answers it.
#[derive(Clone, Debug, Default)]
pub struct HistorySearch {
    /// The filter text last seen by `history::poll`, and when it is due to be
    /// searched (it moves out on every edit).
    pub typed: String,
    pub due: Option<f64>,
    /// The `(query, branch, path)` the read in flight or `result` answers.
    pub asked: Option<(String, Option<String>, Option<String>)>,
    pub loading: bool,
    pub error: Option<String>,
    /// Matching ids in list order, plus the same ids as a set for dimming.
    pub ids: Vec<String>,
    pub id_set: HashSet<String>,
    pub truncated: bool,
    /// `true` once `ids` answers `asked`.
    pub done: bool,
}

/// A secondary press on a commit row awaiting its menu choice.
#[derive(Clone, Debug)]
pub struct HistoryRowMenu {
    pub commit: String,
    pub x: f32,
    pub y: f32,
}

pub struct StashesState {
    pub stashes: Vec<GitViewStash>,
    pub checkout: Option<String>,
    /// `true` when the stash list is repository-wide (shared across worktrees).
    pub shared_repo: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub filter: TextEdit,
    /// Selected stash id (`stash@{n}` / oid).
    pub selected: Option<String>,
    pub detail: Option<Patch>,
    /// rune-kit diff model for the stash-detail patch pane.
    pub diff: DiffState,
    /// Open context menu on the detail's changed-file list.
    pub file_menu: Option<ListMenu>,
    pub detail_loading: bool,
}

pub struct CommitState {
    /// Commit message draft (TextEdit so undo/IME work like the desktop textarea).
    pub message: TextEdit,
    /// Generation in flight for this checkout.
    pub generating: bool,
    pub generate_error: Option<String>,
    /// The agent picked for Generate (empty = first configured agent).
    pub agent_id: Option<String>,
    /// The agent select (rune-kit's searchable Combobox), like every picker.
    pub agent_picker: rune_kit::ComboboxState,
    /// Commit/push busy labels.
    pub committing: bool,
    pub pushing: bool,
    pub error: Option<String>,
    /// Guards against a stale ACP completion overwriting an edited draft:
    /// the draft's text snapshot when Generate was issued.
    pub gen_snapshot: Option<String>,
    pub gen_checkout: Option<String>,
    /// "Merge message already offered" memory: set once the draft was
    /// prefilled from `MERGE_MSG` so a draft the user then cleared is not
    /// refilled during that merge; resets when no merge is in progress.
    pub merge_prefilled: bool,
}

/// A go-to-definition request in flight. `Import` first tries the checkout
/// file set, then ONE config lookup reads the ordered `tsconfig`/`jsconfig`
/// candidates for `paths` aliases before giving up; `Name` issues a content
/// search and picks the single declaration (or falls back to showing the
/// search pane).
pub struct GoToPending {
    /// Checkout-relative path of the document the request came from.
    pub from_path: String,
    pub stage: GoToStage,
}

#[derive(Clone, Debug)]
pub enum GoToStage {
    /// Waiting on config-file reads before the alias-aware resolve retry.
    AwaitConfigs { specifier: String },
    /// Content search issued for a plain identifier.
    SearchName { name: String },
}

/// One project's sidebar worktree state: the last `Req::Worktrees` answer
/// plus its in-flight/error flags. Kept on `EditorState` (keyed by project
/// id, never by position) so a late reply can only ever land on the project
/// it was asked for.
#[derive(Default)]
pub struct SidebarWorktrees {
    /// Last successful list; `None` until the first reply lands.
    pub list: Option<WorktreeList>,
    pub loading: bool,
    pub error: Option<String>,
}

pub struct EditorState {
    /// The shared rune-kit theme (dark palette matches `Ink`).
    pub kit: Kit,

    // -- project / checkout selection -------------------------------------
    pub projects: Vec<ProjectView>,
    pub projects_loading: bool,
    pub projects_error: Option<String>,
    pub project_id: Option<String>,
    /// Per-project worktree lists for the sidebar — every registered
    /// project gets its own entry so replies can't cross projects.
    pub sidebar_worktrees: HashMap<String, SidebarWorktrees>,
    pub worktrees: WorktreeList,
    pub worktrees_loading: bool,
    pub worktrees_error: Option<String>,
    /// The "New worktree" dialog (`worktree_form.rs`): `Some` while open.
    pub worktree_form: Option<crate::editor::worktree_form::Form>,
    /// Env-copy reports shown under each project's sidebar worktree group
    /// after a create resolves (partial success included), keyed by
    /// project id — the desktop's per-row `envResult` Alert.
    pub worktree_env: HashMap<String, crate::editor::worktree_form::EnvNotice>,
    /// Canonical validated checkout path backing every section.
    pub checkout: Option<PathBuf>,
    pub checkout_key: Option<String>,
    /// Checkout switches pending a draft-guard decision.
    pub pending_checkout: Option<(String, PathBuf)>,

    // -- sections ----------------------------------------------------------
    pub section: Section,
    /// The active checkout is a registered folder, not a Git worktree.
    pub folder_project: bool,
    /// Shared changed-file layout (`List`/`Tree`) for the Changes list and
    /// the History commit detail — one session preference for both sections,
    /// not persisted and not reset by section or checkout switches.
    pub list_view: ListView,
    /// Sections ever activated; their state (scroll, selection, caches) stays
    /// mounted so switching back is instant, like the desktop's visited set.
    pub visited: HashSet<Section>,
    pub notice: Option<Notice>,
    /// Checked trash targets waiting to be handed to Rune's
    /// `Tx::trash_paths` (see `editor::trash`).
    pub trash_queue: Vec<crate::editor::trash::Queued>,
    pub files: FilesState,
    /// The Concept search indexer: one thread, passes and syncs.
    pub indexer: crate::editor::search::Indexer,
    pub changes: ChangesState,
    pub branch: crate::editor::branch::BranchState,
    /// The Changes section's quiet background-refresh schedule
    /// (`autorefresh.rs`), keyed to the checkout it was armed for.
    pub autorefresh: crate::editor::autorefresh::AutoRefresh,
    pub history: HistoryState,
    pub stashes: StashesState,
    pub commit: CommitState,
    /// Width (px) of the currently mounted horizontal list/detail split
    /// row, measured by `pane_layout::watch_row_width`. Only one section's
    /// split mounts at a time, so a single value suffices; 0 until the
    /// first layout pass (treated as "unmeasured" by the drag clamp).
    pub pane_row_w: f32,

    // -- documents ---------------------------------------------------------
    /// The active document — one of the open tabs. Every other open file
    /// is parked in `tabs` with its buffer, undo history and caret intact.
    pub doc: Option<OpenDoc>,
    /// A scroll offset to apply to the active document's viewport on the next
    /// frame — a tab switch must not inherit the previous document's scroll.
    pub scroll_restore: Option<[f32; 2]>,
    /// Every open tab: open order, most-recently-used order and the parked
    /// documents. No limit on the number of tabs.
    pub tabs: Tabs,
    /// Clean checkout/section/tab paths, saved on the settings lane.
    pub session: SessionState,
    /// What a media preview needs (image cache, app waker), set in `setup`.
    pub media_host: Option<crate::editor::media::Host>,
    /// Scratch `CodeState` for the `Code` view's accessors when no document
    /// is open (the view is only mounted with a doc, so this is a fallback).
    pub scratch_code: CodeState,
    /// Persisted indent-unit override (`auto` resolves per document); every
    /// mounted [`CodeState`] mirrors it via [`Self::set_indent_choice`].
    pub indent_choice: UnitChoice,
    /// Whether inline blame is shown. Persisted under `goko.editor.blame`;
    /// the annotation itself additionally hides while the draft is dirty —
    /// it describes the file on disk.
    pub blame_enabled: bool,
    /// Whether the code field routes keys through the Vim engine. Persisted
    /// under `goko.editor.vim`; every mounted [`CodeState`] mirrors it.
    pub vim_enabled: bool,
    /// The unnamed Vim register, shared across tabs so a yank in one pastes
    /// in another.
    pub vim_register: crate::editor::vim::Register,
    /// Go-to-definition resolution in flight (one at a time).
    pub go_to: Option<GoToPending>,
    /// A search result being opened: its path, 1-based line, and the byte
    /// column and length of its match, selected once the line is revealed.
    pub reveal_match: Option<(String, u64, u32, u32)>,
    /// The find bar over a diff pane (boxed: the state stays small).
    pub diff_find: Box<crate::editor::patch::DiffFind>,
    /// Token guarding an in-flight file load against stale replies, plus
    /// the path it loads — a rename that moves the target drops the
    /// pending install so its reply cannot reopen the old name.
    pub doc_load: Option<(u64, String)>,
    /// Token of the in-flight "reload from disk" read (`Req::ReloadFile`);
    /// its reply replaces the doc only while this still matches.
    pub doc_reload: Option<u64>,
    /// Save that must resume a pending navigation when it lands.
    pub save_resume: Option<Guard>,

    // -- coordination ------------------------------------------------------
    pub backend: Backend,
    pub acp: Acp,
    /// Language-server subsystem: runtime thread + hub + document sync.
    pub lsp: Lsp,
    /// Set when the OS-level quit was vetoed; the guard shows Quit semantics.
    pub quit_vetoed: bool,
    /// Navigation guard awaiting Save/Discard/Cancel.
    pub guard: Option<Guard>,
    /// App handle for reopen-after-cancelled-close and worker wakeups.
    pub app: Option<rune::AppHandle<State>>,
    /// Set in `App::on_close` when a dirty draft cancelled the close; the
    /// window hides and `poll` reopens it once the guard resolves.
    pub reopen_after_close: bool,
    /// ACP agents discovered for the Generate picker.
    pub acp_agents: Vec<AcpAgent>,
    /// Monotonic token for file-load requests (stale replies drop).
    pub doc_seq: u64,
    /// Navigation a successful save should resume, applied by `poll`.
    pub pending_apply: Option<navigation::PendingNav>,
    /// Latest issued read generation per request kind (`changes`, `diff`,
    /// `history`, `branches`, `filelist`, `search`, `file`, `stashes`,
    /// `stashdiff`). Replies carrying an older generation for the same
    /// checkout are dropped even when the checkout key still matches.
    pub req_gens: HashMap<&'static str, u64>,
    /// Last modifier set reported by `App::on_modifiers`; the code owner's
    /// `CodeState` reads this for glyph-hit link overlays.
    pub modifiers: rune::Mods,
    /// The project and checkout selects (rune-kit's searchable Combobox);
    /// their `open` flags say whether one owns the keyboard.
    pub project_picker: rune_kit::ComboboxState,
    pub checkout_picker: rune_kit::ComboboxState,
    /// The New-worktree form's selects: start-from, existing branch, and the
    /// environment files' source checkout.
    pub worktree_base_picker: rune_kit::ComboboxState,
    pub worktree_existing_picker: rune_kit::ComboboxState,
    pub worktree_source_picker: rune_kit::ComboboxState,
    /// Global keyboard state: the highlight-only j/k list cursor plus the
    /// section/digit bookkeeping (`keyboard.rs`).
    pub keyboard: crate::editor::keyboard::KeyboardState,
    /// Cmd/Ctrl-P quick file picker (`quick_open.rs`).
    pub quick_open: crate::editor::quick_open::QuickOpenState,
}

impl EditorState {
    pub fn new(kit: Kit, app: rune::AppHandle<State>) -> EditorState {
        let backend = Backend::new(app.clone());
        let indexer = crate::editor::search::Indexer::new(app.clone());
        let acp = Acp::new(app.clone());
        EditorState {
            kit,
            projects: Vec::new(),
            projects_loading: false,
            projects_error: None,
            project_id: None,
            sidebar_worktrees: HashMap::new(),
            worktrees: WorktreeList {
                repo: false,
                worktrees: Vec::new(),
            },
            worktrees_loading: false,
            worktrees_error: None,
            worktree_form: None,
            worktree_env: HashMap::new(),
            checkout: None,
            checkout_key: None,
            pending_checkout: None,
            section: Section::Changes,
            folder_project: false,
            list_view: ListView::default(),
            visited: HashSet::from([Section::Changes]),
            notice: None,
            trash_queue: Vec::new(),
            files: FilesState {
                paths: Vec::new(),
                ignored: Vec::new(),
                truncated: false,
                filter: TextEdit::new(""),
                search_edit: TextEdit::new(""),
                search_fields: Box::default(),
                model: TreeModel::new(),
                model_checkout: None,
                loading: false,
                error: None,
                search: search_state::Search::default(),
                ignored_open: Default::default(),
                delete_prompt: None,
                stage_prompt: None,
                reload_prompt: None,
                empty_dirs: Default::default(),
                reveal: None,
                scroll_to: None,
                followed: None,
                drag: None,
                menu: None,
                actions_open: false,
                code_menu: None,
                inline: None,
                clipboard: None,
                drop_target: None,
            },
            indexer,
            branch: Default::default(),
            autorefresh: Default::default(),
            changes: ChangesState {
                data: None,
                checkout: None,
                loading: false,
                error: None,
                selected: None,
                layer: None,
                patch_path: None,
                patch: None,
                diff: DiffState::new(Vec::new()),
                patch_loading: false,
                filter: TextEdit::new(""),
                collapsed: HashSet::new(),
                discard_prompt: None,
                abort_prompt: None,
                busy: None,
                group: ChangeGroup::default(),
                menu: None,
            },
            history: HistoryState {
                commits: Vec::new(),
                next_skip: None,
                checkout: None,
                branch: None,
                path: None,
                show_all_files: false,
                branches: Vec::new(),
                branch_picker: rune_kit::ComboboxState::default(),
                loading: false,
                loading_more: false,
                empty_repo: false,
                error: None,
                selected: None,
                detail: None,
                detail_loading: false,
                detail_error: None,
                filter: TextEdit::new(""),
                search: HistorySearch::default(),
                layout: history_layout::HistoryLayout::default(),
                layout_dirty: false,
                layout_save_pending: false,
                jump_to: None,
                diff: DiffState::new(Vec::new()),
                table: TableState::new(),
                measured_root_height: 0.0,
                measured_root_width: 0.0,
                measured_toolbar_height: 0.0,
                desc_width: 0.0,
                measured_detail_height: 0.0,
                row_menu: None,
                copied_hash: None,
                graph: None,
                file_menu: None,
                collapsed_dirs: HashSet::new(),
                body_expanded: None,
                scroll_pending: false,
            },
            stashes: StashesState {
                stashes: Vec::new(),
                checkout: None,
                shared_repo: false,
                loading: false,
                error: None,
                filter: TextEdit::new(""),
                selected: None,
                detail: None,
                diff: DiffState::new(Vec::new()),
                file_menu: None,
                detail_loading: false,
            },
            pane_row_w: 0.0,
            commit: CommitState {
                message: TextEdit::new(""),
                generating: false,
                generate_error: None,
                agent_id: None,
                agent_picker: rune_kit::ComboboxState::default(),
                committing: false,
                pushing: false,
                error: None,
                gen_snapshot: None,
                gen_checkout: None,
                merge_prefilled: false,
            },
            doc: None,
            scroll_restore: None,
            tabs: Tabs::default(),
            session: SessionState::default(),
            media_host: None,
            scratch_code: CodeState::new("", ""),
            indent_choice: UnitChoice::Auto,
            blame_enabled: true,
            vim_enabled: false,
            vim_register: crate::editor::vim::Register::default(),
            go_to: None,
            reveal_match: None,
            diff_find: Box::default(),
            doc_load: None,
            doc_reload: None,
            save_resume: None,
            backend,
            acp,
            lsp: Lsp::new(),
            quit_vetoed: false,
            guard: None,
            app: Some(app),
            reopen_after_close: false,
            acp_agents: Vec::new(),
            doc_seq: 0,
            pending_apply: None,
            req_gens: HashMap::new(),
            modifiers: rune::Mods::default(),
            project_picker: rune_kit::ComboboxState::default(),
            checkout_picker: rune_kit::ComboboxState::default(),
            worktree_base_picker: rune_kit::ComboboxState::default(),
            worktree_existing_picker: rune_kit::ComboboxState::default(),
            worktree_source_picker: rune_kit::ComboboxState::default(),
            keyboard: Default::default(),
            quick_open: Default::default(),
        }
    }

    /// `true` while any open document has unsaved edits — the active one
    /// or a parked tab.
    pub fn has_dirty_doc(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.dirty()) || self.tabs.parked.values().any(|d| d.dirty())
    }

    /// Dirty tabs in tab order — the active document and the parked ones.
    /// A doc installed without `tabs` bookkeeping (tests set `doc`
    /// directly) still counts, appended after the ordered paths.
    pub fn dirty_paths(&self) -> Vec<String> {
        let mut paths = self.tabs.dirty_paths(&self.doc);
        if let Some(d) = self.doc.as_ref().filter(|d| d.dirty())
            && !paths.iter().any(|p| p == &d.path)
        {
            paths.push(d.path.clone());
        }
        paths
    }

    /// `true` when `path` has an open document holding unsaved edits —
    /// active or parked — the one answer to "does this path have a draft",
    /// so the whole-file writes (resolve actions, trash, rename) can
    /// refuse to clobber it.
    pub fn path_is_dirty(&self, path: &str) -> bool {
        self.doc
            .as_ref()
            .is_some_and(|d| d.path == path && d.dirty())
            || self.tabs.parked.get(path).is_some_and(|d| d.dirty())
    }

    /// The open document, if any. Kept as an accessor so callers don't
    /// depend on the slot's representation.
    pub fn active_doc_mut(&mut self) -> Option<&mut OpenDoc> {
        self.doc.as_mut()
    }
    pub fn active_doc(&self) -> Option<&OpenDoc> {
        self.doc.as_ref()
    }

    /// `App::on_modifiers` entry point: keep the raw snapshot and mirror the
    /// platform go-to modifier (⌘/Ctrl) onto the active document's code
    /// surface so its glyph-hit link overlay mounts/unmounts.
    pub fn set_modifiers(&mut self, mods: rune::Mods) {
        self.modifiers = mods;
        if let Some(doc) = self.doc.as_mut() {
            doc.code.go_to_mod = mods.cmd;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_file(text: &str) -> app_core::git_view::GitViewFile {
        app_core::git_view::GitViewFile {
            path: "x".into(),
            kind: "text",
            text: Some(text.into()),
            truncated: false,
            size: text.len() as u64,
        }
    }

    /// A dirty parked tab counts for `has_dirty_doc` and `path_is_dirty`;
    /// a clean or unknown path stays false.
    #[test]
    fn has_dirty_doc_and_path_is_dirty_see_parked_documents() {
        let mut e = EditorState::new(Kit::neutral(true), crate::test_handle());
        e.tabs
            .open(&mut e.doc, OpenDoc::new("a.txt", &text_file("a")));
        e.doc.as_mut().unwrap().code.edit.insert("x");
        e.tabs
            .open(&mut e.doc, OpenDoc::new("b.txt", &text_file("b")));
        assert!(e.has_dirty_doc(), "the parked dirty tab counts");
        assert!(e.path_is_dirty("a.txt"), "parked + dirty → true");
        assert!(!e.path_is_dirty("b.txt"), "active but clean → false");
        assert!(!e.path_is_dirty("c.txt"), "unknown path → false");
    }
}
