//! The native Settings page — a compact port of `main`'s
//! `features/settings/SettingsPage.tsx`: a section rail on the left
//! (Editor, Appearance, Accounts, ACP agents) and the active section on
//! the right. The Editor section carries the native indent, Vim and
//! scroll/done-sound preferences. All mutations — settings rows, accounts,
//! ACP overrides — ride the existing worker lanes, never the UI thread.

use std::collections::HashMap;

use app_core::accounts::AgentView;
use app_core::acp::AcpAgent;
use rune::{El, ScrollSpec, Tx, col, el, row};

use crate::editor::backend::{self, Job, Req};
use crate::editor::indent::{self, UnitChoice};
use crate::sidebar;
use crate::theme::{self, Ink, T11, T11M, T12, T12M, T14M};
use crate::{State, theme::Theme};

/// The section rail's entries — SettingsPage.tsx's `SECTIONS`, in the same
/// order.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Section {
    #[default]
    Editor,
    Appearance,
    Accounts,
    AcpAgents,
    Updates,
}

impl Section {
    pub(crate) const ALL: [Section; 5] = [
        Section::Editor,
        Section::Appearance,
        Section::Accounts,
        Section::AcpAgents,
        Section::Updates,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Editor => "Editor",
            Section::Appearance => "Appearance",
            Section::Accounts => "Accounts",
            Section::AcpAgents => "ACP agents",
            Section::Updates => "Updates",
        }
    }
}

/// One ACP agent's draft: the command/prompt text fields plus the enabled
/// flag, with the last values the store published so a refresh can resync
/// fields the user isn't editing (the desktop's `synced` record).
#[derive(Debug, Default)]
pub struct AcpDraft {
    pub command: rune::edit::TextEdit,
    pub prompt: rune::edit::TextEdit,
    pub enabled: bool,
    pub synced: (String, String, bool),
}

/// The settings page's own state.
#[derive(Default)]
pub struct SettingsState {
    pub section: Section,
    /// Appearance: the theme select (rune-kit's searchable Combobox).
    pub theme_picker: rune_kit::ComboboxState,
    /// Editor: the indent select.
    pub indent_picker: rune_kit::ComboboxState,
    /// Editor: the scroll speed select.
    pub scroll_speed_picker: rune_kit::ComboboxState,
    /// Accounts: the agent whose add form is open.
    add_open: Option<String>,
    add_name: rune::edit::TextEdit,
    add_dir: rune::edit::TextEdit,
    /// The add submission in flight: its token matches the reply that may
    /// clear the form.
    add_pending: Option<u64>,
    /// Why the last add failed — the drafts stay on screen with it.
    add_error: Option<String>,
    /// The account being renamed inline: `(agent, id)`.
    rename_open: Option<(String, String)>,
    rename_text: rune::edit::TextEdit,
    /// The rename submission in flight.
    rename_pending: Option<u64>,
    /// Why the last rename failed — the inline editor stays open with it.
    rename_error: Option<String>,
    /// The account awaiting remove confirmation: `(agent, id, name)`.
    remove_confirm: Option<(String, String, String)>,
    /// The account whose "More" menu is open: `(agent, id)`.
    pub account_menu: Option<(String, String)>,
    /// ACP drafts keyed by agent id.
    acp_drafts: HashMap<String, AcpDraft>,
    /// The next account submission token — monotonic, so every reply
    /// names exactly one submission.
    account_token: u64,
}

impl SettingsState {
    /// Start an account submission and return its token. The drafts stay
    /// on screen until the matching reply arrives.
    pub fn begin_account_add(&mut self) -> u64 {
        self.account_token = self.account_token.wrapping_add(1);
        self.add_pending = Some(self.account_token);
        self.add_error = None;
        self.account_token
    }

    /// The queue refused the job: nothing was sent, so the drafts stay and
    /// the reason is shown inline.
    pub fn cancel_account_add(&mut self, token: u64, message: String) {
        if self.add_pending == Some(token) {
            self.add_pending = None;
        }
        self.add_error = Some(message);
    }

    /// The matching add succeeded: close the form and clear the drafts.
    /// A stale reply (`false`) leaves the current form alone.
    pub fn finish_account_add(&mut self, token: u64) -> bool {
        if self.add_pending != Some(token) {
            return false;
        }
        self.add_pending = None;
        self.add_open = None;
        self.add_name = rune::edit::TextEdit::new("");
        self.add_dir = rune::edit::TextEdit::new("");
        self.add_error = None;
        true
    }

    /// The matching add failed: keep the drafts, show the reason.
    pub fn fail_account_add(&mut self, token: u64, message: String) -> bool {
        if self.add_pending != Some(token) {
            return false;
        }
        self.add_pending = None;
        self.add_error = Some(message);
        true
    }

    /// Start a rename submission and return its token.
    pub fn begin_account_rename(&mut self) -> u64 {
        self.account_token = self.account_token.wrapping_add(1);
        self.rename_pending = Some(self.account_token);
        self.rename_error = None;
        self.account_token
    }

    /// The queue refused the rename: the inline editor stays open.
    pub fn cancel_account_rename(&mut self, token: u64, message: String) {
        if self.rename_pending == Some(token) {
            self.rename_pending = None;
        }
        self.rename_error = Some(message);
    }

    /// The matching rename succeeded: close the inline editor.
    pub fn finish_account_rename(&mut self, token: u64) -> bool {
        if self.rename_pending != Some(token) {
            return false;
        }
        self.rename_pending = None;
        self.rename_open = None;
        self.rename_error = None;
        true
    }

    /// The matching rename failed: keep the inline editor and the draft.
    pub fn fail_account_rename(&mut self, token: u64, message: String) -> bool {
        if self.rename_pending != Some(token) {
            return false;
        }
        self.rename_pending = None;
        self.rename_error = Some(message);
        true
    }

    /// An add submission is in flight — the form must not send a second
    /// one while the first is unanswered.
    pub fn add_busy(&self) -> bool {
        self.add_pending.is_some()
    }

    /// A rename submission is in flight.
    pub fn rename_busy(&self) -> bool {
        self.rename_pending.is_some()
    }

    /// The last add failure, shown under the form.
    pub fn add_error(&self) -> Option<&str> {
        self.add_error.as_deref()
    }

    /// The last rename failure, shown under the inline editor.
    pub fn rename_error(&self) -> Option<&str> {
        self.rename_error.as_deref()
    }
}

/// Create/resync the ACP drafts from the published agent list — cheap
/// enough to run every poll tick: fields the user hasn't touched track the
/// store (the desktop's `synced` record), edited fields keep their text.
pub fn sync_acp_drafts(s: &mut State) {
    for agent in &s.editor.acp.agents {
        match s.settings.acp_drafts.get_mut(&agent.id) {
            Some(draft) => {
                let synced = (agent.command.clone(), agent.prompt.clone(), agent.enabled);
                if synced != draft.synced {
                    // The store moved: carry it into untouched fields.
                    if draft.command.text == draft.synced.0 {
                        draft.command = rune::edit::TextEdit::new(&agent.command);
                    }
                    if draft.prompt.text == draft.synced.1 {
                        draft.prompt = rune::edit::TextEdit::new(&agent.prompt);
                    }
                    if draft.enabled == draft.synced.2 {
                        draft.enabled = agent.enabled;
                    }
                    draft.synced = synced;
                }
            }
            None => {
                s.settings
                    .acp_drafts
                    .insert(agent.id.clone(), acp_draft_of_agent(agent));
            }
        }
    }
    // Agents that left the preset list lose their drafts too.
    let ids: Vec<String> = s.editor.acp.agents.iter().map(|a| a.id.clone()).collect();
    s.settings.acp_drafts.retain(|id, _| ids.contains(id));
}

/// The OS appearance answer landed while `System` is selected: remember it
/// and rebuild the palette when it actually flipped. Returns whether a
/// repaint is due — the poll has to know even when nothing else changed.
pub fn apply_os_appearance(s: &mut State, dark: bool) -> bool {
    if dark == s.os_dark {
        return false;
    }
    s.os_dark = dark;
    s.apply_theme();
    true
}

/// `view` hook: Rune keeps `Cx::system_dark` in step with the OS (it rereads
/// the appearance when macOS or Windows says it changed, and asks the desktop
/// portal on Linux). When it differs from `os_dark`, ask once for an update
/// that rebuilds the palette.
pub fn follow_os_appearance(s: &State, dark: bool) {
    if dark == s.os_dark || s.os_dark_asked.get() == Some(dark) {
        return;
    }
    s.os_dark_asked.set(Some(dark));
    if let Some(app) = crate::APP_HANDLE.get() {
        app.update(move |s: &mut State, _tx| {
            s.os_dark_asked.set(None);
            apply_os_appearance(s, dark);
        });
    }
}

// ---------------------------------------------------------------------------
// Account actions — all through the editor backend's worker lane.
// ---------------------------------------------------------------------------

impl State {
    fn account_job(&mut self, req: Req) {
        let _ = backend::enqueue(&mut self.editor.backend, Job::project(req));
    }

    fn add_account(&mut self, agent: &str) {
        if self.settings.add_busy() {
            self.settings.add_error = Some("the account is still being added".into());
            return;
        }
        let name = self.settings.add_name.text.trim().to_string();
        let dir = self.settings.add_dir.text.trim().to_string();
        if name.is_empty() {
            self.settings.add_error = Some("the account name is empty".into());
            return;
        }
        if dir.is_empty() {
            self.settings.add_error = Some(format!(
                "enter a new folder, e.g. {}",
                account_folder_example(agent)
            ));
            return;
        }
        // The drafts stay until the matching reply arrives: a refused or
        // failed add must not lose what the user typed.
        let token = self.settings.begin_account_add();
        let queued = backend::enqueue(
            &mut self.editor.backend,
            Job::project(Req::AccountAdd {
                agent: agent.to_string(),
                name,
                dir,
                token,
            }),
        );
        if !queued {
            self.settings.cancel_account_add(
                token,
                "the editor queue is full; the account was not added".into(),
            );
        }
    }

    /// Open a terminal running the agent's own status command for this
    /// account, so the user can see which login the profile holds.
    fn check_account(&mut self, agent: &str, dir: &str, name: &str, is_default: bool) {
        self.launch_account_script(
            dir,
            is_default,
            format!("Check login · {name}"),
            account_script(agent, dir, is_default, AccountAction::Check),
        );
    }

    /// Sign the Default account in again after its login expired, in a
    /// terminal running the agent's own login command. Default's login is the
    /// one the user's own terminals use, so it runs with Goko's environment
    /// as it is, like a Default tab.
    fn sign_in_default(&mut self, agent: &str, dir: &str) {
        self.launch_account_script(
            dir,
            true,
            "Sign in · Default".to_string(),
            account_script(agent, dir, true, AccountAction::SignIn),
        );
    }

    /// Log out of this profile, then sign in again with another account.
    fn reauth_account(&mut self, agent: &str, dir: &str, name: &str) {
        self.launch_account_script(
            dir,
            false,
            format!("Re-auth · {name}"),
            account_script(agent, dir, false, AccountAction::Reauth),
        );
    }

    fn launch_account_script(
        &mut self,
        dir: &str,
        is_default: bool,
        title: String,
        script: String,
    ) {
        let cwd = if is_default {
            std::env::var("HOME").unwrap_or_else(|_| dir.to_string())
        } else {
            dir.to_string()
        };
        self.launch_session(crate::sessions::SessionLaunch {
            argv: shell_script_argv(backend::default_shell(), script),
            cwd,
            project_id: None,
            agent: "custom".to_string(),
            title,
        });
        self.view = crate::View::Terminal;
    }

    fn rename_account(&mut self, agent: &str, id: &str) {
        if self.settings.rename_busy() {
            self.settings.rename_error = Some("the account is still being renamed".into());
            return;
        }
        let name = self.settings.rename_text.text.trim().to_string();
        if name.is_empty() {
            self.settings.rename_error = Some("the account name is empty".into());
            return;
        }
        // The inline editor stays open until the matching reply arrives.
        let token = self.settings.begin_account_rename();
        let queued = backend::enqueue(
            &mut self.editor.backend,
            Job::project(Req::AccountRename {
                agent: agent.to_string(),
                id: id.to_string(),
                name,
                token,
            }),
        );
        if !queued {
            self.settings.cancel_account_rename(
                token,
                "the editor queue is full; the account was not renamed".into(),
            );
        }
    }

    /// Reset one ACP agent: drop the local draft and remove the stored
    /// override, so the next store read shows the preset again. Dropping
    /// only the draft would let the next sync recreate the saved row.
    fn reset_acp_agent(&mut self, id: &str) {
        self.settings.acp_drafts.remove(id);
        if let Some(command) = app_core::acp::preset_command(id) {
            crate::bots::state::follow_agent_changes(
                self,
                &[app_core::acp::AcpOverride {
                    id: id.to_owned(),
                    command: command.to_owned(),
                    // Only the effective command matters to bots.
                    enabled: true,
                    prompt: String::new(),
                }],
            );
        }
        self.editor.acp.reset_agent(id);
    }
}

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

/// The settings view: section rail + the active section's card.
pub fn view(s: &State, ink: &Ink) -> El {
    let mut layer = Vec::new();
    let mut rail = col().w(176.0).h_full().min_h(0.0).gap(2.0).padding(12.0);
    for section in Section::ALL {
        let active = s.settings.section == section;
        let tone = if active { ink.text } else { ink.muted };
        let hover_tone = ink.text;
        let mut b = row()
            .key(format!("settings-section:{}", section.label()))
            .w_full()
            .h(28.0)
            .px(8.0)
            .items_center()
            .radius(6.0)
            .hover_group()
            .hover(if active {
                rune::Color::TRANSPARENT
            } else {
                ink.text.alpha(0.06)
            })
            .press_scale(0.96)
            .motion(theme::STATE_SPRING)
            .role("tab")
            .label(section.label())
            .focusable(true)
            .focus_selected(active)
            .focus_ring(2.0, 1.0, ink.accent);
        if active {
            b = b.child(
                el().key("thumb")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .radius(6.0)
                    .fill(ink.text.alpha(0.10))
                    .matched("settings-section-thumb"),
            );
        }
        b = b
            .child(
                theme::txt(section.label(), T12M, tone)
                    .key("label")
                    .group_color(hover_tone),
            )
            .on_press(move |s: &mut State| {
                s.settings.section = section;
            });
        rail = rail.child(b);
    }

    let root = row()
        .grow(1.0)
        .w_full()
        .h_full()
        .fill(ink.bg)
        .child(
            col()
                .w(176.0)
                .h_full()
                .fill(ink.panel)
                .border_sides([0.0, 1.0, 0.0, 0.0], ink.border)
                .child(rail),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .gap(16.0)
                .padding(24.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(theme::txt(s.settings.section.label(), T14M, ink.text))
                .child(section_body(s, ink, &mut layer)),
        );
    rune_kit::root(root, layer).grow(1.0).min_w(0.0).min_h(0.0)
}

fn section_body(s: &State, ink: &Ink, layer: &mut Vec<El>) -> El {
    match s.settings.section {
        Section::Editor => editor_section(s, ink, layer),
        Section::Appearance => appearance_section(s, ink, layer),
        Section::Accounts => accounts_section(s, ink),
        Section::AcpAgents => acp_section(s, ink),
        Section::Updates => updates_section(s, ink),
    }
}

/// A labelled field row: the desktop's `<Field>` — label, control, muted
/// description underneath.
pub fn field(label: &str, description: &str, control: El, ink: &Ink) -> El {
    col()
        .w_full()
        .gap(4.0)
        .child(theme::txt(label, T12M, ink.text))
        .child(control)
        .child(theme::msg(description, T11M.lh(16.0), ink.muted))
}

/// A small ghost button for the settings actions (`btn_sm` outline).
/// The one filled button on a card with unsaved edits.
fn save_button(ink: &Ink) -> El {
    row()
        .h(28.0)
        .px(12.0)
        .items_center()
        .radius(8.0)
        .fill(ink.primary)
        .hover(ink.primary.alpha(0.85))
        .press_scale(0.97)
        .role("button")
        .label("Save")
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .child(theme::txt("Save", theme::T128, ink.white))
}

/// The Vim mode hint: the input-source advice names the OS it applies to.
fn vim_mode_help() -> &'static str {
    if cfg!(target_os = "macos") {
        "Modal editing in the code editor. In Normal mode, switch the macOS input source to ABC; Vietnamese input works in Insert mode."
    } else {
        "Modal editing in the code editor. In Normal mode, switch your keyboard to an English layout; Vietnamese input works in Insert mode."
    }
}

fn ghost(label: &str, ink: &Ink) -> El {
    theme::btn_sm(label, None, true, ink)
}

fn text_input(
    edit: impl Fn(&mut State) -> &mut rune::edit::TextEdit + Clone + 'static,
    state: &rune::edit::TextEdit,
    placeholder: &'static str,
    s: &State,
) -> El {
    rune_kit::TextInput::new(state)
        .placeholder(placeholder)
        .width(Some(320.0))
        .on_edit(edit)
        .build(&s.editor.kit)
}

/// A text field that fills its card, for long values like commands.
fn wide_text_input(
    edit: impl Fn(&mut State) -> &mut rune::edit::TextEdit + Clone + 'static,
    state: &rune::edit::TextEdit,
    placeholder: &'static str,
    s: &State,
) -> El {
    rune_kit::TextInput::new(state)
        .placeholder(placeholder)
        .width(None)
        .on_edit(edit)
        .build(&s.editor.kit)
}

/// The draft a field edits — `poll` keeps every preset agent's draft alive,
/// so the accessor and the display point at the same `TextEdit`.
fn acp_draft_for<'a>(s: &'a State, id: &str) -> &'a AcpDraft {
    s.settings
        .acp_drafts
        .get(id)
        .unwrap_or_else(|| acp_empty_draft())
}

fn acp_empty_draft() -> &'static AcpDraft {
    static EMPTY: std::sync::OnceLock<AcpDraft> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| AcpDraft {
        command: rune::edit::TextEdit::new(""),
        prompt: rune::edit::TextEdit::new(""),
        enabled: false,
        synced: Default::default(),
    })
}

// ---------------------------------------------------------------------------
// Editor — the native editor preferences: indent, Vim, list position, scroll
// speed and the done sound.
// ---------------------------------------------------------------------------

fn editor_section(s: &State, ink: &Ink, layer: &mut Vec<El>) -> El {
    let indent_options: Vec<String> = INDENT_OPTIONS.iter().map(|(_, l)| l.to_string()).collect();
    let indent_current = INDENT_OPTIONS
        .iter()
        .find(|(choice, _)| *choice == s.editor.indent_choice)
        .map(|(_, l)| *l)
        .unwrap_or("Auto-detect");

    let speed_options: Vec<String> = SCROLL_SPEED_OPTIONS
        .iter()
        .map(|(_, l)| l.to_string())
        .collect();
    let speed_current = SCROLL_SPEED_OPTIONS
        .iter()
        .find(|(val, _)| (*val - s.scroll_speed).abs() < 0.01)
        .map(|(_, l)| *l)
        .unwrap_or("1.0× (Normal)");

    col()
        .w_full()
        .gap(20.0)
        .child(field(
            "Indentation",
            "How the editor indents: Auto-detect sniffs the file, the rest pin a style.",
            rune_kit::Combobox::new(
                "settings-indent",
                &s.settings.indent_picker,
                &crate::picker::options(&indent_options),
                |s: &mut State| &mut s.settings.indent_picker,
            )
            .current(Some(indent_current))
            .placeholder("Auto-detect")
            .label("Indentation")
            .search_placeholder("Search indentation")
            .width(176.0)
            .popover_width(crate::picker::list_width(176.0))
            .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                if let Some((choice, _)) = INDENT_OPTIONS.iter().find(|(_, l)| *l == label) {
                    s.editor.set_indent_choice(*choice);
                }
            })
            .build(&s.editor.kit, layer),
            ink,
        ))
        .child(field(
            "Vim mode",
            vim_mode_help(),
            rune_kit::Checkbox::new(s.editor.vim_enabled)
                .label("Enable Vim mode")
                .on_toggle(|s: &mut State| {
                    let next = !s.editor.vim_enabled;
                    s.editor.set_vim_enabled(next);
                })
                .build(&s.editor.kit),
            ink,
        ))
        .child(field(
            "List position",
            "Where the Files tree, Changes list and Stashes list dock in their views: on the left, or docked on the right.",
            rune_kit::SegmentedControl::new(
                &["Left", "Right"],
                Some(usize::from(s.list_aside_side == sidebar::Side::Right)),
            )
            .label("List position")
            .width(Some(200.0))
            .on_pick(|s: &mut State, index: usize, _tx: &mut Tx| {
                let side = if index == 0 {
                    sidebar::Side::Left
                } else {
                    sidebar::Side::Right
                };
                s.set_list_aside_side(side);
            })
            .build(&s.editor.kit),
            ink,
        ))
        .child(field(
            "Scroll Speed",
            "Multiplier for mouse wheel scrolling in terminal panes and views.",
            rune_kit::Combobox::new(
                "settings-scroll-speed",
                &s.settings.scroll_speed_picker,
                &crate::picker::options(&speed_options),
                |s: &mut State| &mut s.settings.scroll_speed_picker,
            )
            .current(Some(speed_current))
            .placeholder("1.0× (Normal)")
            .label("Scroll Speed")
            .search_placeholder("Search speeds")
            .width(176.0)
            .popover_width(crate::picker::list_width(176.0))
            .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                if let Some((speed, _)) = SCROLL_SPEED_OPTIONS.iter().find(|(_, l)| *l == label) {
                    s.scroll_speed = *speed;
                    s.account_job(Req::SetSetting {
                        key: SCROLL_SPEED_KEY.to_string(),
                        value: speed.to_string(),
                    });
                }
            })
            .build(&s.editor.kit, layer),
            ink,
        ))
        .child(field(
            "Done Sound",
            "Play a sound when a session finishes while Goko is in the background.",
            rune_kit::Checkbox::new(s.sound_done)
                .label("Play when a session finishes")
                .on_toggle(|s: &mut State| {
                    s.sound_done = !s.sound_done;
                    s.account_job(Req::SetSetting {
                        key: SOUND_DONE_KEY.to_string(),
                        value: if s.sound_done { "1" } else { "0" }.to_string(),
                    });
                })
                .build(&s.editor.kit),
            ink,
        ))
}

/// The indent picker's options: the labels UnitChoice parses back from.
const INDENT_OPTIONS: [(UnitChoice, &str); 5] = [
    (UnitChoice::Auto, "Auto-detect"),
    (UnitChoice::Fixed(indent::IndentUnit::Spaces(2)), "2 spaces"),
    (UnitChoice::Fixed(indent::IndentUnit::Spaces(4)), "4 spaces"),
    (UnitChoice::Fixed(indent::IndentUnit::Spaces(8)), "8 spaces"),
    (UnitChoice::Fixed(indent::IndentUnit::Tab), "Tabs"),
];

/// The key under which scroll speed multiplier is stored.
pub const SCROLL_SPEED_KEY: &str = "goko.scroll_speed";

/// The key under which the done sound is stored; absent means on.
pub const SOUND_DONE_KEY: &str = "goko.sound_done";

/// Scroll speed multiplier options: (multiplier, label).
pub const SCROLL_SPEED_OPTIONS: [(f32, &str); 6] = [
    (0.5, "0.5× (Slow)"),
    (0.75, "0.75× (Comfortable)"),
    (1.0, "1.0× (Normal)"),
    (1.25, "1.25× (Fast)"),
    (1.5, "1.5× (Faster)"),
    (2.0, "2.0× (Very Fast)"),
];

// ---------------------------------------------------------------------------
// Appearance — `goko.theme`, persisted through the settings lane.
// ---------------------------------------------------------------------------

fn appearance_section(s: &State, ink: &Ink, layer: &mut Vec<El>) -> El {
    let options: Vec<String> = Theme::OPTIONS
        .iter()
        .map(|t| t.label().to_string())
        .collect();
    col()
        .w_full()
        .gap(20.0)
        .child(field(
            "Theme",
            "Dark+ is the default. System follows the OS appearance.",
            rune_kit::Combobox::new(
                "settings-theme",
                &s.settings.theme_picker,
                &crate::picker::options(&options),
                |s: &mut State| &mut s.settings.theme_picker,
            )
            .current(Some(s.theme_choice.label()))
            .placeholder("System")
            .label("Theme")
            .search_placeholder("Search themes")
            .width(176.0)
            .popover_width(crate::picker::list_width(176.0))
            .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                if let Some(choice) = Theme::OPTIONS.iter().find(|t| t.label() == label) {
                    s.theme_choice = *choice;
                    s.apply_theme();
                    s.account_job(Req::SetSetting {
                        key: theme::THEME_KEY.to_string(),
                        value: choice.id().to_string(),
                    });
                }
            })
            .build(&s.editor.kit, layer),
            ink,
        ))
        .child(field(
            "Sidebar position",
            "Where the project sidebar sits, like VS Code's side bar.",
            rune_kit::SegmentedControl::new(
                &["Left", "Right"],
                Some(usize::from(s.sidebar_side == sidebar::Side::Right)),
            )
            .label("Sidebar position")
            .width(Some(200.0))
            .on_pick(|s: &mut State, index: usize, _tx: &mut Tx| {
                let side = if index == 0 {
                    sidebar::Side::Left
                } else {
                    sidebar::Side::Right
                };
                s.set_sidebar_side(side);
            })
            .build(&s.editor.kit),
            ink,
        ))
}

// ---------------------------------------------------------------------------
// Updates — the running version and whether a newer release is out.
// ---------------------------------------------------------------------------

fn updates_section(s: &State, ink: &Ink) -> El {
    use crate::update::{self, Status};

    let (line, color) = match &s.update {
        Status::Unknown if s.update_auto => (
            "Goko looks for a newer release when it starts.".to_string(),
            ink.muted,
        ),
        Status::Unknown => (
            "Goko does not look for updates by itself.".to_string(),
            ink.muted,
        ),
        Status::Checking => ("Checking…".to_string(), ink.muted),
        Status::UpToDate => ("You are on the latest version.".to_string(), ink.muted),
        Status::Available(release) => (
            format!("Goko {} is available.", release.version),
            ink.accent,
        ),
        Status::Installing(release) => {
            (format!("Updating to Goko {}…", release.version), ink.muted)
        }
        Status::Installed(release) => (
            format!(
                "Goko {} is installed — restart Goko to use it.",
                release.version
            ),
            ink.accent,
        ),
        Status::Failed(error) => (format!("Could not check: {error}"), ink.danger),
    };
    let mut actions = row().gap(8.0).items_center().child(
        ghost("Check for updates", ink)
            .key("update-check")
            .on_press(|s: &mut State| s.check_for_update()),
    );
    if matches!(s.update, Status::Available(_)) {
        actions = actions.child(if s.update_dir.is_some() {
            ghost("Update now", ink)
                .key("update-now")
                .on_press(|s: &mut State| s.install_update())
        } else {
            ghost("Copy install command", ink)
                .key("update-copy")
                .on_press(|s: &mut State, tx: &mut Tx| {
                    tx.copy(update::INSTALL_COMMAND.to_string());
                    s.notice = Some(format!(
                        "Install command copied — paste it in {}",
                        update::INSTALL_SHELL
                    ));
                })
        });
    }
    let mut status = col()
        .w_full()
        .gap(8.0)
        .child(theme::msg(&line, T12, color))
        .child(actions);
    if let Some(release) = s.update.release().filter(|r| !r.notes.is_empty()) {
        status = status.child(notes_view(release, ink));
    }
    let how = if s.update_dir.is_some() {
        "Update now installs the new version over this copy; reopen Goko afterwards.".to_string()
    } else {
        format!(
            "To update, run the install command in {}, then reopen Goko.",
            update::INSTALL_SHELL
        )
    };
    col()
        .w_full()
        .gap(20.0)
        .child(field(
            "Version",
            "The version of Goko that is running.",
            theme::txt(&format!("Goko {}", update::CURRENT), T14M, ink.text),
            ink,
        ))
        .child(field("Updates", &how, status, ink))
        .child(field(
            "Automatic Check",
            "At startup and every few hours. Nothing installs until you choose Update.",
            rune_kit::Checkbox::new(s.update_auto)
                .label("Check for updates automatically")
                .on_toggle(|s: &mut State| s.set_update_auto(!s.update_auto))
                .build(&s.editor.kit),
            ink,
        ))
}

/// What changed in `release`: its changelog entry, a heading per kind of change
/// and a paragraph per bullet.
fn notes_view(release: &crate::update::Release, ink: &Ink) -> El {
    use crate::update::note_rows;

    let mut rows = col().w_full().gap(6.0).child(theme::txt(
        &format!("What's new in Goko {}", release.version),
        T12M,
        ink.text,
    ));
    for (heading, text) in note_rows(&release.notes) {
        rows = rows.child(if heading {
            theme::txt(&text, T12M, ink.text)
        } else {
            theme::txt(&format!("• {text}"), T11M.lh(16.0), ink.muted)
                .wrap()
                .w_full()
        });
    }
    rows
}

// ---------------------------------------------------------------------------
// Accounts — per-agent lists plus add/rename/remove/set-active/sign-in.
// ---------------------------------------------------------------------------

fn agent_accounts<'a>(s: &'a State, agent: &str) -> Option<&'a AgentView> {
    s.data.accounts.as_ref()?.agent(agent)
}

fn accounts_section(s: &State, ink: &Ink) -> El {
    let note = if cfg!(windows) {
        "Named accounts are not supported on Windows yet: every tab uses each agent's \
         Default sign-in."
    } else {
        "Sign in once per account and Goko keeps the login for later. Start a tab on any \
         account from the New tab menu. The green dot marks the account an agent's own \
         start buttons use; click another dot to switch."
    };
    let mut body = col()
        .w_full()
        .gap(20.0)
        .child(theme::txt(note, T12.lh(18.0), ink.muted).w_full().wrap());
    for (agent, title) in [("claude", "Claude Code"), ("codex", "Codex")] {
        body = body.child(agent_card(s, ink, agent, title));
    }
    if app_core::accounts::DEVIN_ACCOUNTS_SUPPORTED {
        body = body.child(agent_card(s, ink, "devin", "Devin"));
    }
    body
}

#[derive(Clone, Copy)]
enum AccountAction {
    Check,
    SignIn,
    Reauth,
}

/// A shell script that runs one account's own auth command. The login
/// shell is used so the CLI is found on the user's PATH; a named account
/// exports its profile first.
/// The argv that runs `script` in `shell`: `cmd.exe /C` and PowerShell's
/// `-Command` on Windows, where `%COMSPEC%` is the default shell, and a
/// login shell's `-lc` everywhere else.
fn shell_script_argv(shell: String, script: String) -> Vec<String> {
    // Split on both separators so a Windows path reads the same everywhere.
    let file = shell.rsplit(['/', '\\']).next().unwrap_or(&shell);
    let name = file.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let flag = match name {
        "cmd" => "/C",
        "powershell" | "pwsh" => "-Command",
        _ => "-lc",
    };
    vec![shell, flag.to_string(), script]
}

fn account_script(agent: &str, dir: &str, is_default: bool, action: AccountAction) -> String {
    let mut script = String::new();
    if !is_default {
        match agent {
            "claude" => {
                script.push_str(&format!("export CLAUDE_CONFIG_DIR={}; ", shell_quote(dir)))
            }
            "codex" => script.push_str(&format!("export CODEX_HOME={}; ", shell_quote(dir))),
            "devin" => {
                script.push_str("unset WINDSURF_API_KEY; ");
                script.push_str(&format!("export XDG_DATA_HOME={}; ", shell_quote(dir)));
                script.push_str(&format!(
                    "export XDG_CONFIG_HOME={}; ",
                    shell_quote(&format!("{dir}/config"))
                ));
                script.push_str(&format!(
                    "export XDG_CACHE_HOME={}; ",
                    shell_quote(&format!("{dir}/cache"))
                ));
            }
            _ => {}
        }
    }
    let (check, logout, login) = match agent {
        "claude" => (
            "claude auth status",
            "claude auth logout",
            "claude auth login",
        ),
        "codex" => ("codex login status", "codex logout", "codex login"),
        "devin" => ("devin auth status", "devin auth logout", "devin auth login"),
        _ => ("true", "true", "true"),
    };
    match action {
        AccountAction::Check => script.push_str(check),
        AccountAction::SignIn => script.push_str(login),
        AccountAction::Reauth => script.push_str(&format!("{logout}; {login}")),
    }
    script
}

/// A single-quoted shell word, safe for a path with spaces or quotes.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// An example account folder for the add form, per agent.
fn account_folder_example(agent: &str) -> &'static str {
    match agent {
        "claude" => "~/.claude-work",
        "codex" => "~/.codex-work",
        "devin" => "~/.devin-acc2",
        _ => "~/.goko-account",
    }
}

/// A suggested folder for a named account: `~/<agent>-<slug>`.
fn suggested_account_folder(agent: &str, name: &str) -> Option<String> {
    let slug = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let slug = slug
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    (!slug.is_empty()).then(|| format!("~/.{agent}-{slug}"))
}

/// What every account of `agent` shares with Default, and what stays its own.
fn shared_note(agent: &str) -> &'static str {
    match agent {
        "claude" => {
            "Shared with Default: settings, CLAUDE.md, skills, commands, agents, plugins, \
             hooks, output styles, chat history and MCP servers. Each account keeps its own \
             login."
        }
        "codex" => {
            "Shared with Default: config.toml (models and MCP servers), AGENTS.md, skills, \
             prompts and prompt history. Each account keeps its own login and conversations."
        }
        _ => "Each account keeps its own login and data.",
    }
}

fn agent_card(s: &State, ink: &Ink, agent: &str, title: &str) -> El {
    let mut card = col()
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(8.0)
        .border(1.0, ink.border)
        .fill(ink.panel)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(theme::line(title, T12M, ink.text))
                        .child(
                            theme::txt(shared_note(agent), T11M.lh(16.0), ink.muted)
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(
                    if cfg!(windows) || s.settings.add_open.as_deref() == Some(agent) {
                        el().size(0.0, 0.0)
                    } else {
                        ghost("Add account", ink).on_press({
                            let agent = agent.to_string();
                            move |s: &mut State, _tx: &mut Tx| {
                                s.settings.add_open = Some(agent.clone());
                                s.settings.add_name = rune::edit::TextEdit::new("");
                                s.settings.add_dir = rune::edit::TextEdit::new("");
                                s.settings.add_error = None;
                            }
                        })
                    },
                ),
        );
    let view = agent_accounts(s, agent);
    match view {
        None => {
            card = card.child(theme::txt("Accounts are loading…", T12, ink.muted));
        }
        Some(view) => {
            for item in &view.items {
                card = card.child(account_row(s, ink, agent, view, item));
            }
        }
    }
    if s.settings.add_open.as_deref() == Some(agent) {
        card = card.child(add_form(s, ink, agent));
    }
    card
}

/// Shown for an account's login when it has none.
const NOT_SIGNED_IN: &str = "not signed in";

/// Shown before who an account was signed in as once its login expired.
const LOGIN_EXPIRED: &str = "login expired";

/// Whether the row offers Sign in: any account whose login expired, or a
/// named account with no login or one whose login Goko cannot read. Default
/// otherwise signs in from a terminal — `accounts::sign_in_launch` refuses
/// it.
fn needs_sign_in(item: &app_core::accounts::AccountView) -> bool {
    item.login_expired
        || (!item.is_default
            && item
                .login
                .as_deref()
                .is_none_or(|login| login == NOT_SIGNED_IN))
}

/// What an account's "More" menu holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccountMenuItem {
    /// Open the agent's own status command: only where Goko cannot read the
    /// login itself, since the row already says who it is signed in as.
    CheckLogin,
    /// Log out and sign in again with another login.
    Reauth,
    Rename,
    Remove,
}

fn account_menu_items(item: &app_core::accounts::AccountView) -> Vec<AccountMenuItem> {
    let mut items = Vec::new();
    if item.login.is_none() {
        items.push(AccountMenuItem::CheckLogin);
    }
    // An expired login already shows Sign in, which serves the same end.
    if !item.is_default
        && !item.login_expired
        && item
            .login
            .as_deref()
            .is_some_and(|login| login != NOT_SIGNED_IN)
    {
        items.push(AccountMenuItem::Reauth);
    }
    if !item.is_default {
        items.push(AccountMenuItem::Rename);
        items.push(AccountMenuItem::Remove);
    }
    items
}

fn account_menu_anchor(agent: &str, id: &str) -> String {
    format!("settings-account-more:{agent}:{id}")
}

/// The dot before an account's name: green for the account new tabs use,
/// and a button on any other row that makes it that account.
fn active_dot(ink: &Ink, agent: &str, item: &app_core::accounts::AccountView, active: bool) -> El {
    let dot = el().size(8.0, 8.0).radius(4.0).fill(if active {
        ink.success
    } else {
        ink.muted.alpha(0.35)
    });
    let target = el()
        .key(format!("settings-account-use:{agent}:{}", item.id))
        .size(20.0, 20.0)
        .center()
        .radius(10.0)
        .child(dot);
    if active {
        return target.help("New tabs use this account");
    }
    let agent = agent.to_string();
    let id = item.id.clone();
    target
        .role("button")
        .label(format!("Use {} for new tabs", item.name))
        .help("Use for new tabs")
        .focusable(true)
        .hover(ink.text.alpha(0.10))
        .press(ink.text.alpha(0.16))
        .on_press(move |s: &mut State| {
            s.account_job(Req::AccountSetActive {
                agent: agent.clone(),
                id: id.clone(),
            });
        })
}

/// The open account's "More" menu, as a kit layer. `None` when closed, or
/// when the account it was opened for is gone.
pub fn account_menu_layer(s: &State, layer: &mut Vec<El>) -> Option<El> {
    let (agent, id) = s.settings.account_menu.clone()?;
    let item = s
        .data
        .accounts
        .as_ref()?
        .agent(&agent)?
        .items
        .iter()
        .find(|item| item.id == id)?
        .clone();
    let mut menu = rune_kit::Menu::new("settings-account-menu")
        .anchor(account_menu_anchor(&agent, &id))
        .placement(rune_kit::Placement::BottomEnd)
        .min_width(200.0)
        .open(true);
    for entry in account_menu_items(&item) {
        let agent = agent.clone();
        let item = item.clone();
        if entry == AccountMenuItem::Remove {
            menu = menu.separator();
        }
        let label = match entry {
            AccountMenuItem::CheckLogin => "Check login",
            AccountMenuItem::Reauth => "Switch login",
            AccountMenuItem::Rename => "Rename",
            AccountMenuItem::Remove => "Remove…",
        };
        let entry_item = rune_kit::MenuItem::new(label).danger(entry == AccountMenuItem::Remove);
        menu = menu.item(entry_item.on_select(move |s: &mut State| {
            s.settings.account_menu = None;
            match entry {
                AccountMenuItem::CheckLogin => {
                    s.check_account(&agent, &item.dir, &item.name, item.is_default);
                }
                AccountMenuItem::Reauth => s.reauth_account(&agent, &item.dir, &item.name),
                AccountMenuItem::Rename => {
                    s.settings.rename_open = Some((agent.clone(), item.id.clone()));
                    s.settings.rename_text = rune::edit::TextEdit::new(&item.name);
                    s.settings.rename_error = None;
                }
                AccountMenuItem::Remove => {
                    s.settings.remove_confirm =
                        Some((agent.clone(), item.id.clone(), item.name.clone()));
                }
            }
        }));
    }
    Some(
        menu.on_close(|s: &mut State| s.settings.account_menu = None)
            .build(&s.editor.kit, layer),
    )
}

fn account_row(
    s: &State,
    ink: &Ink,
    agent: &str,
    view: &AgentView,
    item: &app_core::accounts::AccountView,
) -> El {
    let active = item.id == view.active;
    let row_el = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(active_dot(ink, agent, item, active))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child({
                    // The name, then who it is signed in as when the agent
                    // keeps a readable identity; signed out or an expired
                    // login reads as a warning.
                    let mut line = row()
                        .min_w(0.0)
                        .gap(6.0)
                        .items_center()
                        .child(theme::line(&item.name, T12M, ink.text));
                    if item.login_expired {
                        line = line.child(
                            theme::txt(LOGIN_EXPIRED, T12, ink.warning)
                                .help("The agent could not renew this login; sign in again"),
                        );
                    }
                    if let Some(login) = &item.login {
                        let tone = if login == NOT_SIGNED_IN {
                            ink.warning
                        } else {
                            ink.muted
                        };
                        line = line.child(
                            theme::txt(login, T12, tone)
                                .min_w(0.0)
                                .truncate_middle()
                                .help_when_truncated(login.clone()),
                        );
                    }
                    line
                })
                .child({
                    theme::txt(&item.dir, T11M.lh(16.0), ink.muted)
                        .min_w(0.0)
                        .truncate_middle()
                        .help_when_truncated(item.dir.clone())
                }),
        );
    if let Some((rename_agent, rename_id)) = &s.settings.rename_open
        && rename_agent == agent
        && rename_id == &item.id
    {
        let agent = agent.to_string();
        let id = item.id.clone();
        let mut editor = col().w_full().gap(4.0).child(row_el).child(
            row()
                .gap(8.0)
                .items_center()
                .child(text_input(
                    |s: &mut State| &mut s.settings.rename_text,
                    &s.settings.rename_text,
                    "Account name",
                    s,
                ))
                .child(ghost("Save", ink).on_press(move |s: &mut State| {
                    s.rename_account(&agent, &id);
                }))
                .child(ghost("Cancel", ink).on_press(|s: &mut State| {
                    s.settings.rename_open = None;
                    s.settings.rename_error = None;
                })),
        );
        // A failed rename keeps the inline editor and the typed name.
        if let Some(error) = s.settings.rename_error() {
            editor = editor.child(theme::msg(error, T11M.lh(16.0), ink.danger));
        }
        return editor;
    }
    if let Some((agent_r, id_r, name_r)) = &s.settings.remove_confirm
        && agent_r == agent
        && id_r == &item.id
    {
        let agent = agent.to_string();
        let id = item.id.clone();
        return col().w_full().gap(4.0).child(row_el).child(
            row()
                .gap(8.0)
                .items_center()
                .child(theme::txt(
                    &format!("Remove {name_r}? Its folder and sign-in stay on disk."),
                    T12,
                    ink.muted,
                ))
                .child(ghost("Remove", ink).on_press(move |s: &mut State| {
                    s.settings.remove_confirm = None;
                    s.account_job(Req::AccountRemove {
                        agent: agent.clone(),
                        id: id.clone(),
                    });
                }))
                .child(ghost("Cancel", ink).on_press(|s: &mut State| {
                    s.settings.remove_confirm = None;
                })),
        );
    }
    // At most one button per row: Sign in while the account has no login,
    // Goko cannot read it, or it expired. Everything else waits in the row's menu, and
    // the dot picks the account for new tabs.
    let mut actions = row().gap(4.0).items_center();
    if needs_sign_in(item) {
        let agent = agent.to_string();
        let id = item.id.clone();
        let dir = item.dir.clone();
        let is_default = item.is_default;
        let mut button = ghost("Sign in", ink);
        if item.login_expired {
            button = button.help("The login expired: sign in again in a terminal");
        }
        actions = actions.child(button.on_press(move |s: &mut State| {
            if is_default {
                s.sign_in_default(&agent, &dir);
            } else {
                s.request_sign_in(&agent, &id);
            }
        }));
    }
    if !account_menu_items(item).is_empty() {
        let agent = agent.to_string();
        let id = item.id.clone();
        let open = s.settings.account_menu.as_ref() == Some(&(agent.clone(), id.clone()));
        actions = actions.child(
            el().key(account_menu_anchor(&agent, &id))
                .size(24.0, 24.0)
                .center()
                .radius(6.0)
                .fill(if open {
                    ink.text.alpha(0.10)
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(ink.text.alpha(0.10))
                .press(ink.text.alpha(0.16))
                .role("button")
                .label(format!("More for {}", item.name))
                .help("More")
                .expanded(open)
                .focusable(true)
                .child(theme::ic(&theme::MORE, 14.0, ink.muted))
                .on_press(move |s: &mut State| {
                    s.settings.account_menu = Some((agent.clone(), id.clone()));
                }),
        );
    }
    let row_el = row_el.child(actions);
    if item.unshared.is_empty() {
        return row_el;
    }
    // Something this account should share with Default became its own copy
    // (the agent rewrote a linked file, or the folder had one before): say
    // what, and offer to share Default's again without losing the copy.
    let agent = agent.to_string();
    let id = item.id.clone();
    col().w_full().gap(4.0).child(row_el).child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .padding(6.0)
            .radius(6.0)
            .fill(ink.warning.alpha(0.08))
            .child(
                theme::txt(
                    &format!(
                        "Not shared with Default: {}. This account uses its own copy.",
                        item.unshared.join(", ")
                    ),
                    T11M.lh(16.0),
                    ink.warning,
                )
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
            )
            .child(
                ghost("Share Default's", ink)
                    .help(
                        "Link Default's again; this account's copy is kept as a .goko-backup file",
                    )
                    .on_press(move |s: &mut State| {
                        s.account_job(Req::AccountReshare {
                            agent: agent.clone(),
                            id: id.clone(),
                        });
                    }),
            ),
    )
}

/// The add-account form: name, folder (typed or picked), Add/Cancel. The
/// add leaves the account active and the UI asks the worker for its
/// sign-in command automatically — main's add→sign-in flow.
fn add_form(s: &State, ink: &Ink, agent: &str) -> El {
    let agent = agent.to_string();
    let example = account_folder_example(&agent);
    let mut form = col()
        .w_full()
        .gap(8.0)
        .padding(8.0)
        .radius(6.0)
        .border(1.0, ink.border)
        .child(theme::txt("New account", T12M, ink.text))
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(text_input(
                    |s: &mut State| &mut s.settings.add_name,
                    &s.settings.add_name,
                    "Account name",
                    s,
                ))
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(
                            text_input(
                                |s: &mut State| &mut s.settings.add_dir,
                                &s.settings.add_dir,
                                example,
                                s,
                            )
                            .grow(1.0)
                            .min_w(0.0),
                        )
                        .child(ghost("Choose…", ink).on_press({
                            let agent = agent.clone();
                            move |_s: &mut State, tx: &mut Tx| {
                                tx.open_folder(
                                    rune::file_dialog::FileDialogOptions {
                                        title: "Choose the account folder".into(),
                                        ..Default::default()
                                    },
                                    {
                                        let agent = agent.clone();
                                        move |s: &mut State, result, _tx: &mut Tx| {
                                            match result {
                                                Ok(Some(path)) => {
                                                    s.settings.add_dir.text =
                                                        path.display().to_string();
                                                }
                                                Ok(None) => {}
                                                Err(e) => s.notice = Some(e.to_string()),
                                            }
                                            let _ = agent;
                                        }
                                    },
                                );
                            }
                        }))
                        .child(ghost("Use suggested", ink).on_press({
                            let agent = agent.clone();
                            move |s: &mut State| match suggested_account_folder(
                                &agent,
                                &s.settings.add_name.text,
                            ) {
                                Some(dir) => {
                                    s.settings.add_dir.text = dir;
                                    s.settings.add_error = None;
                                }
                                None => {
                                    s.settings.add_error =
                                        Some("enter an account name first".into());
                                }
                            }
                        })),
                ),
        )
        .child(theme::txt(
            &format!(
                "New folder for this account; Goko creates it. Example: {}",
                example
            ),
            T11M.lh(16.0),
            ink.muted,
        ))
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(ghost("Add", ink).on_press({
                    let agent = agent.clone();
                    move |s: &mut State| s.add_account(&agent)
                }))
                .child(ghost("Cancel", ink).on_press(|s: &mut State| {
                    s.settings.add_open = None;
                    s.settings.add_error = None;
                })),
        );
    // The failure stays with the drafts: the user can fix the name or the
    // folder and press Add again.
    if let Some(error) = s.settings.add_error() {
        form = form.child(theme::msg(error, T11M.lh(16.0), ink.danger));
    }
    form
}

// ---------------------------------------------------------------------------
// ACP agents — enabled toggle + command + prompt drafts, saved together
// through `acp::agents_set` on the ACP runtime (it owns the hub).
// ---------------------------------------------------------------------------

fn acp_section(s: &State, ink: &Ink) -> El {
    let mut body = col().w_full().gap(12.0);
    for agent in &s.editor.acp.agents {
        body = body.child(acp_card(s, ink, agent));
    }
    if s.editor.acp.agents.is_empty() {
        body = body.child(theme::txt("ACP agents are loading…", T12, ink.muted));
    }
    body
}

/// How an ACP agent's row reads: whether it can run here, and whether it is
/// connected. "Disconnected" alone read as broken, though an agent only
/// connects when something uses it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AcpTone {
    Muted,
    Good,
    Warn,
    Bad,
}

fn acp_status_label(
    agent: &AcpAgent,
    status: Option<&app_core::acp::AcpStatus>,
) -> (String, AcpTone) {
    use app_core::acp::AgentState;
    if !agent.available {
        return ("Not installed".into(), AcpTone::Warn);
    }
    match status.map(|status| (status.state, status.message.as_deref())) {
        Some((AgentState::Connected, _)) => ("Connected".into(), AcpTone::Good),
        Some((AgentState::Connecting, _)) => ("Connecting…".into(), AcpTone::Muted),
        Some((AgentState::Error, Some(message))) if !message.trim().is_empty() => {
            (format!("Error: {}", message.trim()), AcpTone::Bad)
        }
        Some((AgentState::Error, _)) => ("Error".into(), AcpTone::Bad),
        Some((AgentState::Disconnected, _)) | None => ("Ready".into(), AcpTone::Muted),
    }
}

/// Whether the draft differs from what was last stored.
fn acp_draft_dirty(draft: &AcpDraft) -> bool {
    let (command, prompt, enabled) = &draft.synced;
    draft.command.text != *command || draft.prompt.text != *prompt || draft.enabled != *enabled
}

fn acp_card(s: &State, ink: &Ink, agent: &AcpAgent) -> El {
    let draft = acp_draft_for(s, &agent.id);
    let (status, tone) = acp_status_label(agent, s.editor.acp.statuses.get(&agent.id));
    let tone_color = match tone {
        AcpTone::Muted => ink.muted,
        AcpTone::Good => ink.success,
        AcpTone::Warn => ink.warning,
        AcpTone::Bad => ink.danger,
    };
    let dirty = acp_draft_dirty(draft);
    let id = agent.id.clone();
    let mut actions = row().w_full().gap(8.0).items_center();
    if dirty {
        actions = actions
            .child(save_button(ink).on_press({
                move |s: &mut State| {
                    let mut overrides = Vec::new();
                    for agent in &s.editor.acp.agents {
                        let draft = s.settings.acp_drafts.get(&agent.id);
                        overrides.push(app_core::acp::AcpOverride {
                            id: agent.id.clone(),
                            enabled: draft.map(|d| d.enabled).unwrap_or(agent.enabled),
                            command: draft
                                .map(|d| d.command.text.clone())
                                .unwrap_or_else(|| agent.command.clone()),
                            prompt: draft
                                .map(|d| d.prompt.text.clone())
                                .unwrap_or_else(|| agent.prompt.clone()),
                        });
                    }
                    // A bot on this agent follows its new effective command.
                    crate::bots::state::follow_agent_changes(s, &overrides);
                    s.editor.acp.set_agents(overrides);
                }
            }))
            .child(theme::txt("Unsaved changes", T11M.lh(16.0), ink.muted));
    } else if agent.available && agent.enabled {
        actions = actions.child(ghost("Test connection", ink).on_press({
            let id = id.clone();
            move |s: &mut State| s.editor.acp.connect(&id)
        }));
    }
    if dirty || !agent.is_default {
        actions = actions.child(
            ghost("Reset to default", ink)
                .help("Restore this agent's preset command, prompt and toggle")
                .on_press({
                    let id = id.clone();
                    move |s: &mut State| {
                        // Discard the edits and remove the stored override:
                        // dropping only the local draft lets the next store
                        // sync recreate the customized row.
                        s.reset_acp_agent(&id);
                    }
                }),
        );
    }
    let mut card = col()
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(8.0)
        .border(1.0, ink.border)
        .fill(ink.panel)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .min_w(0.0)
                        .shrink()
                        .child(theme::line(&agent.label, T12M, ink.text))
                        .child(
                            row()
                                .gap(5.0)
                                .items_center()
                                .child(el().w(6.0).h(6.0).radius(3.0).fill(tone_color))
                                .min_w(0.0)
                                .shrink()
                                .child(theme::line(&status, T11M.lh(16.0), tone_color)),
                        ),
                )
                .child(
                    rune_kit::Checkbox::new(draft.enabled)
                        .label("Enabled")
                        .on_toggle({
                            let id = id.clone();
                            move |s: &mut State| {
                                s.settings.acp_drafts.entry(id.clone()).or_default().enabled =
                                    !s.settings.acp_drafts[&id].enabled;
                            }
                        })
                        .build(&s.editor.kit),
                ),
        );
    if !agent.available {
        card = card.child(theme::txt(
            "Its command was not found on PATH. Install the agent, or point Command at it.",
            T11.lh(16.0),
            ink.muted,
        ));
    }
    card.child(theme::txt("Command", T11M.lh(16.0), ink.muted))
        .child(wide_text_input(
            {
                let id = id.clone();
                move |s: &mut State| -> &mut rune::edit::TextEdit {
                    &mut s.settings.acp_drafts.entry(id.clone()).or_default().command
                }
            },
            &draft.command,
            "Command that starts the agent in ACP mode",
            s,
        ))
        .child(theme::txt("Extra instructions", T11M.lh(16.0), ink.muted))
        .child(wide_text_input(
            {
                let id = id.clone();
                move |s: &mut State| -> &mut rune::edit::TextEdit {
                    &mut s.settings.acp_drafts.entry(id.clone()).or_default().prompt
                }
            },
            &draft.prompt,
            "Optional instructions sent with every request",
            s,
        ))
        .child(actions)
}

fn acp_draft_of_agent(agent: &AcpAgent) -> AcpDraft {
    AcpDraft {
        command: rune::edit::TextEdit::new(&agent.command),
        prompt: rune::edit::TextEdit::new(&agent.prompt),
        enabled: agent.enabled,
        synced: (agent.command.clone(), agent.prompt.clone(), agent.enabled),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::backend::ReplyData;

    fn agent(id: &str, enabled: bool, command: &str, prompt: &str) -> AcpAgent {
        AcpAgent {
            id: id.into(),
            label: id.into(),
            enabled,
            command: command.into(),
            prompt: prompt.into(),
            available: true,
            is_default: false,
        }
    }

    #[test]
    fn acp_rows_say_whether_an_agent_can_run_and_what_changed() {
        use app_core::acp::{AcpStatus, AgentState};
        let mut missing = agent("devin", true, "devin acp", "");
        missing.available = false;
        assert_eq!(acp_status_label(&missing, None).0, "Not installed");

        let ready = agent("claude", true, "claude-code-acp", "");
        let status = |state, message: Option<&str>| AcpStatus {
            state,
            message: message.map(str::to_string),
        };
        // Not connected yet is the normal resting state, not a fault.
        assert_eq!(
            acp_status_label(&ready, Some(&status(AgentState::Disconnected, None))),
            ("Ready".to_string(), AcpTone::Muted)
        );
        assert_eq!(acp_status_label(&ready, None).0, "Ready");
        assert_eq!(
            acp_status_label(&ready, Some(&status(AgentState::Connected, None))).1,
            AcpTone::Good
        );
        assert_eq!(
            acp_status_label(
                &ready,
                Some(&status(AgentState::Error, Some("spawn failed")))
            ),
            ("Error: spawn failed".to_string(), AcpTone::Bad)
        );

        let mut draft = acp_draft_of_agent(&ready);
        assert!(
            !acp_draft_dirty(&draft),
            "a fresh draft has nothing to save"
        );
        draft.prompt = rune::edit::TextEdit::new("be brief");
        assert!(acp_draft_dirty(&draft));
        draft.prompt = rune::edit::TextEdit::new("");
        draft.enabled = false;
        assert!(acp_draft_dirty(&draft));
    }

    #[test]
    fn acp_drafts_track_the_published_agents_and_keep_edits() {
        let mut s = State::new(crate::test_handle());
        s.editor.acp.agents = vec![agent("opencode", true, "opencode acp", "p")];
        sync_acp_drafts(&mut s);
        assert!(s.settings.acp_drafts.contains_key("opencode"));

        // A user edit survives a resync of the same store values.
        let draft = s.settings.acp_drafts.get_mut("opencode").unwrap();
        draft.command = rune::edit::TextEdit::new("custom cmd");
        sync_acp_drafts(&mut s);
        assert_eq!(s.settings.acp_drafts["opencode"].command.text, "custom cmd");

        // A store-side change lands in untouched fields only.
        s.editor.acp.agents = vec![agent("opencode", true, "opencode acp --new", "p2")];
        sync_acp_drafts(&mut s);
        let draft = &s.settings.acp_drafts["opencode"];
        assert_eq!(draft.command.text, "custom cmd", "the edit is kept");
        assert_eq!(
            draft.prompt.text, "p2",
            "untouched prompt followed the store"
        );

        // A removed preset drops its draft.
        s.editor.acp.agents = vec![];
        sync_acp_drafts(&mut s);
        assert!(s.settings.acp_drafts.is_empty());
    }

    #[test]
    fn theme_labels_round_trip_the_option_list() {
        for theme in Theme::OPTIONS {
            assert_eq!(Theme::parse(theme.id()), theme);
        }
    }

    #[test]
    fn scroll_speed_options_include_normal_and_parseable_floats() {
        assert!(
            SCROLL_SPEED_OPTIONS
                .iter()
                .any(|(speed, label)| *speed == 1.0 && label.contains("Normal"))
        );
        for (speed, label) in SCROLL_SPEED_OPTIONS {
            assert!(speed > 0.0 && speed <= 10.0);
            assert!(!label.is_empty());
        }
    }

    #[test]
    fn a_system_appearance_flip_repaints_only_on_change() {
        let mut s = State::new(crate::test_handle());
        s.theme_choice = Theme::System;
        s.os_dark = true;
        assert!(
            !apply_os_appearance(&mut s, true),
            "the same answer needs no repaint"
        );
        assert!(apply_os_appearance(&mut s, false), "a flip repaints");
        assert!(!s.os_dark);
        assert_eq!(s.ink.bg, Ink::for_theme(Theme::Light).bg);
        assert!(
            !apply_os_appearance(&mut s, false),
            "settled again: no repaint"
        );
    }

    // -- accounts: the drafts survive a refused or failed submission -------

    fn accounts_view() -> app_core::accounts::AccountsView {
        app_core::accounts::AccountsView {
            claude: app_core::accounts::AgentView {
                active: "default".into(),
                items: vec![app_core::accounts::AccountView {
                    id: "default".into(),
                    name: "Default".into(),
                    dir: "/me/.claude".into(),
                    is_default: true,
                    login: None,
                    login_expired: false,
                    unshared: Vec::new(),
                }],
            },
            codex: app_core::accounts::AgentView {
                active: "default".into(),
                items: vec![app_core::accounts::AccountView {
                    id: "default".into(),
                    name: "Default".into(),
                    dir: "/me/.codex".into(),
                    is_default: true,
                    login: None,
                    login_expired: false,
                    unshared: Vec::new(),
                }],
            },
            ..app_core::accounts::view_with(&Default::default(), None, None, None)
        }
    }

    fn add_reply(token: u64, result: Result<ReplyData, String>) -> crate::editor::backend::Reply {
        crate::editor::backend::Reply {
            req: Req::AccountAdd {
                agent: "claude".into(),
                name: "work".into(),
                dir: "/accts/work".into(),
                token,
            },
            generation: 0,
            checkout_key: None,
            result,
        }
    }

    /// A failed add keeps what the user typed and shows why.
    #[test]
    fn a_failed_add_keeps_the_drafts_and_shows_the_reason() {
        let mut s = State::new(crate::test_handle());
        s.settings.add_open = Some("claude".into());
        s.settings.add_name = rune::edit::TextEdit::new("work");
        s.settings.add_dir = rune::edit::TextEdit::new("/accts/work");
        let token = s.settings.begin_account_add();
        assert!(s.settings.add_busy(), "the submission is in flight");

        s.apply_reply(add_reply(token, Err("the account name is taken".into())));

        assert_eq!(s.settings.add_name.text, "work", "the name survives");
        assert_eq!(
            s.settings.add_dir.text, "/accts/work",
            "the folder survives"
        );
        assert_eq!(
            s.settings.add_error(),
            Some("the account name is taken"),
            "the reason is shown"
        );
        assert_eq!(s.notice.as_deref(), Some("the account name is taken"));
        assert!(s.settings.add_open.is_some(), "the form stays open");
        assert!(!s.settings.add_busy());
    }

    /// A queue refusal never reaches the worker: the drafts stay and the
    /// reason is shown.
    #[test]
    fn a_refused_add_keeps_the_drafts() {
        let mut s = State::new(crate::test_handle());
        s.settings.add_open = Some("claude".into());
        s.settings.add_name = rune::edit::TextEdit::new("work");
        s.settings.add_dir = rune::edit::TextEdit::new("/accts/work");
        let token = s.settings.begin_account_add();
        s.settings
            .cancel_account_add(token, "the editor queue is full".into());
        assert_eq!(s.settings.add_name.text, "work");
        assert_eq!(s.settings.add_dir.text, "/accts/work");
        assert_eq!(s.settings.add_error(), Some("the editor queue is full"));
        assert!(!s.settings.add_busy());
    }

    #[test]
    fn a_suggested_account_folder_uses_the_agent_and_the_name() {
        assert_eq!(
            suggested_account_folder("devin", "acc2").as_deref(),
            Some("~/.devin-acc2")
        );
        assert_eq!(
            suggested_account_folder("claude", " Work 2 ").as_deref(),
            Some("~/.claude-work-2")
        );
        assert_eq!(suggested_account_folder("codex", "   "), None);
    }

    #[test]
    fn account_scripts_run_with_each_shells_own_command_flag() {
        let script = "claude auth login".to_string();
        assert_eq!(
            shell_script_argv("/bin/zsh".into(), script.clone()),
            ["/bin/zsh", "-lc", "claude auth login"]
        );
        assert_eq!(
            shell_script_argv(r"C:\Windows\system32\cmd.exe".into(), script.clone()),
            [r"C:\Windows\system32\cmd.exe", "/C", "claude auth login"]
        );
        assert_eq!(
            shell_script_argv("powershell.exe".into(), script.clone())[1],
            "-Command"
        );
        assert_eq!(shell_script_argv("pwsh".into(), script)[1], "-Command");
    }

    #[test]
    fn account_scripts_use_each_providers_profile_and_auth_command() {
        let claude = account_script("claude", "/tmp/work", false, AccountAction::Check);
        assert!(claude.contains("CLAUDE_CONFIG_DIR='/tmp/work'"));
        assert!(claude.ends_with("claude auth status"));

        let codex = account_script("codex", "/tmp/work", false, AccountAction::Check);
        assert!(codex.contains("CODEX_HOME='/tmp/work'"));
        assert!(codex.ends_with("codex login status"));

        let devin = account_script("devin", "/tmp/work", false, AccountAction::Check);
        assert!(devin.contains("XDG_DATA_HOME='/tmp/work'"));
        assert!(devin.contains("XDG_CONFIG_HOME='/tmp/work/config'"));
        assert!(devin.contains("XDG_CACHE_HOME='/tmp/work/cache'"));
        assert!(devin.ends_with("devin auth status"));

        let default = account_script("devin", "/tmp/work", true, AccountAction::Check);
        assert_eq!(default, "devin auth status");
    }

    #[test]
    fn a_reauth_script_logs_out_before_logging_in() {
        let claude = account_script("claude", "/me/.claude", true, AccountAction::SignIn);
        assert_eq!(
            claude, "claude auth login",
            "Default keeps Goko's own environment"
        );
        let codex = account_script("codex", "/tmp/work", false, AccountAction::SignIn);
        assert_eq!(codex, "export CODEX_HOME='/tmp/work'; codex login");
        let devin = account_script("devin", "/tmp/work", false, AccountAction::Reauth);
        assert!(devin.ends_with("devin auth logout; devin auth login"));
        let claude = account_script("claude", "/tmp/work", false, AccountAction::Reauth);
        assert!(claude.ends_with("claude auth logout; claude auth login"));
        let codex = account_script("codex", "/tmp/work", false, AccountAction::Reauth);
        assert!(codex.ends_with("codex logout; codex login"));
    }

    #[test]
    fn a_check_opens_the_terminal_view() {
        let mut s = State::new(crate::test_handle());
        s.view = crate::View::Settings;
        s.check_account("devin", "/tmp/work", "Work", false);
        assert_eq!(s.view, crate::View::Terminal);
    }

    #[test]
    fn an_empty_account_folder_error_shows_an_example() {
        let mut s = State::new(crate::test_handle());
        s.settings.add_open = Some("devin".into());
        s.settings.add_name = rune::edit::TextEdit::new("acc2");
        s.add_account("devin");
        assert_eq!(
            s.settings.add_error(),
            Some("enter a new folder, e.g. ~/.devin-acc2")
        );
    }

    /// A stale reply must not clear the form the user is filling now.
    #[test]
    fn a_stale_add_reply_leaves_the_current_form_alone() {
        let mut s = State::new(crate::test_handle());
        s.settings.add_open = Some("claude".into());
        s.settings.add_name = rune::edit::TextEdit::new("work");
        s.settings.add_dir = rune::edit::TextEdit::new("/accts/work");
        let stale = s.settings.begin_account_add();
        let current = s.settings.begin_account_add();

        s.apply_reply(add_reply(stale, Ok(ReplyData::Accounts(accounts_view()))));

        assert_eq!(s.settings.add_name.text, "work", "the drafts stay");
        assert!(s.settings.add_open.is_some(), "the form stays open");
        assert!(s.settings.add_busy(), "the current submission still waits");

        // The matching reply closes the form and clears the drafts.
        s.apply_reply(add_reply(current, Ok(ReplyData::Accounts(accounts_view()))));
        assert!(s.settings.add_open.is_none());
        assert!(s.settings.add_name.text.is_empty());
        assert!(s.settings.add_dir.text.is_empty());
    }

    /// A failed rename keeps the inline editor and the typed name.
    #[test]
    fn a_failed_rename_keeps_the_inline_editor() {
        let mut s = State::new(crate::test_handle());
        s.settings.rename_open = Some(("claude".into(), "aa11bb22".into()));
        s.settings.rename_text = rune::edit::TextEdit::new("work-renamed");
        let token = s.settings.begin_account_rename();

        s.apply_reply(crate::editor::backend::Reply {
            req: Req::AccountRename {
                agent: "claude".into(),
                id: "aa11bb22".into(),
                name: "work-renamed".into(),
                token,
            },
            generation: 0,
            checkout_key: None,
            result: Err("no such account".into()),
        });

        assert_eq!(s.settings.rename_text.text, "work-renamed");
        assert_eq!(s.settings.rename_error(), Some("no such account"));
        assert_eq!(
            s.settings.rename_open,
            Some(("claude".to_string(), "aa11bb22".to_string())),
            "the inline editor stays open"
        );
    }
}
