//! Worker-reply application for the editor backend: one `apply_reply` match
//! routes every typed reply into the owning section state, plus the write
//! follow-ups and single-document install path. Lives in a child module of
//! `backend` so it can reuse the parent's private helpers (`kind_key`) while
//! keeping `backend.rs` under the file-size budget.

use std::path::{Path, PathBuf};

use app_core::git_view::{GitViewDiff, GitViewFile};

use super::{Reply, ReplyData, Req, kind_key};
use crate::editor::state::{
    EditorState, FileMark, GoToStage, Notice, Patch, Section, SidebarWorktrees,
    search_state::SearchMode,
};

impl EditorState {
    /// Apply one worker reply. Stale results — a different checkout than the
    /// one now selected, or a superseded file-load token — are dropped, never
    /// written into live section state.
    pub fn apply_reply(&mut self, reply: Reply) {
        if self.backend.overloaded {
            self.backend.overloaded = false;
            self.notice = Some(crate::editor::state::Notice {
                text: "the editor queue is full; some refreshes were dropped".into(),
                stale: true,
            });
        }
        // A checked trash target is moved whatever the checkout is now: the
        // owner asked for it. `trash_finished` drops the tab and tree
        // updates if the checkout changed meanwhile.
        let reply = match reply {
            Reply {
                req: Req::TrashPath { path },
                result: Ok(ReplyData::TrashEntry(entry)),
                checkout_key,
                ..
            } => {
                self.trash_queue.push(crate::editor::trash::Queued {
                    path,
                    entry,
                    checkout_key,
                });
                return;
            }
            reply => reply,
        };
        let current = self.checkout_key.clone();
        let scoped = reply.checkout_key.is_none() || reply.checkout_key == current;
        if !scoped {
            return; // stale checkout: drop entirely
        }
        // Same-checkout staleness: a newer read of the same kind supersedes
        // this reply even though the checkout still matches. Writes carry
        // generation 0 and always apply — a dropped save/commit reply would strand
        // its busy flag.
        if reply.generation != 0 {
            let kind = kind_key(&reply.req);
            if self.req_gens.get(kind).copied() != Some(reply.generation) {
                return;
            }
        }
        match (&reply.req, reply.result) {
            (Req::Projects, Ok(ReplyData::Projects(projects))) => {
                self.projects = projects;
                self.projects_loading = false;
                self.projects_error = None;
                // Sidebar worktree state is keyed by project id: drop
                // entries for projects that vanished and (re)load every
                // project with no list yet or a stale error.
                let ids: Vec<String> = self.projects.iter().map(|p| p.project.id.clone()).collect();
                self.sidebar_worktrees
                    .retain(|pid, _| ids.iter().any(|id| id == pid));
                for pid in &ids {
                    let needs = self
                        .sidebar_worktrees
                        .get(pid)
                        .is_none_or(|e| e.list.is_none() || e.error.is_some());
                    if needs {
                        self.request_worktrees(pid);
                    }
                }
                // The selected project disappeared: keep the identity (the
                // pickers show it unselected) but refresh so section reads
                // surface the honest not-found error, not stale data.
                if self
                    .project_id
                    .as_ref()
                    .is_some_and(|pid| !ids.contains(pid))
                {
                    self.refresh_active();
                }
            }
            (Req::Projects, Err(e)) => {
                self.projects_loading = false;
                self.projects_error = Some(e);
            }
            (Req::AddProject { .. }, Ok(ReplyData::Added(p))) => {
                if !self.projects.iter().any(|x| x.project.id == p.project.id) {
                    self.projects.push(p);
                }
                self.refresh_projects();
            }
            (Req::AddProject { .. }, Err(e)) => self.notice = Some(err_notice(&e)),
            (Req::Worktrees(pid), Ok(ReplyData::Worktrees(list))) => {
                // Replies are keyed by the request's project id: only the
                // selected project's list feeds the checkout picker.
                let is_git = list.repo;
                if self.project_id.as_deref() == Some(pid.as_str()) {
                    self.worktrees = list.clone();
                    self.worktrees_loading = false;
                    self.worktrees_error = None;
                    self.folder_project = !is_git;
                    if self.folder_project && self.section == Section::Changes {
                        self.section = Section::Files;
                        self.visited.insert(Section::Files);
                    }
                    if self.folder_project
                        && self.section == Section::Files
                        && let (Some(checkout), Some(key)) =
                            (self.checkout.clone(), self.checkout_key.clone())
                        && (self.files.model_checkout.as_deref() != Some(key.as_str())
                            || self.files.paths.is_empty())
                    {
                        self.files.loading = true;
                        self.files.error = None;
                        if !self.enqueue_read(checkout, key, Req::FileList) {
                            self.files.loading = false;
                            self.notice = Some(Notice {
                                text: "Backend queue is full — try again".into(),
                                stale: false,
                            });
                        }
                    }
                }
                self.sidebar_worktrees.insert(
                    pid.clone(),
                    SidebarWorktrees {
                        list: Some(list),
                        loading: false,
                        error: None,
                    },
                );
                // A fresh list that dropped the selected checkout means the
                // worktree was pruned or moved: refresh so section reads
                // fail honestly now instead of serving stale paths.
                if self.project_id.as_deref() == Some(pid.as_str()) && !self.checkout_still_valid()
                {
                    self.refresh_active();
                }
            }
            (Req::Worktrees(pid), Err(e)) => {
                if self.project_id.as_deref() == Some(pid.as_str()) {
                    self.worktrees_loading = false;
                    self.worktrees_error = Some(e.clone());
                }
                let entry = self.sidebar_worktrees.entry(pid.clone()).or_default();
                entry.loading = false;
                entry.error = Some(e);
            }
            // -- New-worktree form (project-level jobs, like `Worktrees`) --
            (Req::WorktreeBranches { project_id }, Ok(ReplyData::WorktreeBranches(refs))) => {
                if let Some(f) = self
                    .worktree_form
                    .as_mut()
                    .filter(|f| f.project_id == *project_id)
                {
                    f.branches = Some(refs);
                    f.branches_loading = false;
                    f.branches_error = None;
                    crate::editor::worktree_form::branches_loaded(f);
                }
            }
            (Req::WorktreeBranches { project_id }, Err(e)) => {
                if let Some(f) = self
                    .worktree_form
                    .as_mut()
                    .filter(|f| f.project_id == *project_id)
                {
                    f.branches_loading = false;
                    f.branches_error = Some(e);
                }
            }
            (
                Req::EnvCandidates {
                    project_id,
                    source_path,
                },
                Ok(ReplyData::EnvCandidates(files)),
            ) => {
                if let Some(f) = self
                    .worktree_form
                    .as_mut()
                    .filter(|f| f.project_id == *project_id)
                {
                    // Only the preview that asked for THIS source applies —
                    // a stale reply from a previous source would mislead.
                    if f.env_requested.as_deref() == Some(source_path.as_str()) {
                        f.env_files = Some(files);
                        f.env_loading = false;
                        f.env_error = None;
                    }
                }
            }
            (
                Req::EnvCandidates {
                    project_id,
                    source_path,
                },
                Err(e),
            ) => {
                if let Some(f) = self
                    .worktree_form
                    .as_mut()
                    .filter(|f| f.project_id == *project_id)
                {
                    // Same latch as the Ok arm: a stale source's error must
                    // never clobber the preview the current source owns.
                    // Clearing `env_requested` unlatches the failure so a
                    // deliberate retry (toggle/Retry) can re-issue.
                    if f.env_requested.as_deref() == Some(source_path.as_str()) {
                        f.env_loading = false;
                        f.env_error = Some(e);
                        f.env_requested = None;
                    }
                }
            }
            (
                Req::WorktreeCreate {
                    project_id,
                    env_source,
                    ..
                },
                Ok(ReplyData::WorktreeCreated(created)),
            ) => {
                // The new checkout joins the project's list (same refresh
                // the legacy `Req::CreateWorktree` reply triggers).
                self.request_worktrees(project_id);
                if let Some(env) = &created.env {
                    let (report, error) = match env {
                        Ok(report) => (Some(report.clone()), None),
                        Err(e) => (None, Some(e.clone())),
                    };
                    self.worktree_env.insert(
                        project_id.clone(),
                        crate::editor::worktree_form::EnvNotice {
                            source_path: env_source.clone().unwrap_or_default(),
                            target_path: created.info.path.clone(),
                            report,
                            error,
                            retrying: false,
                        },
                    );
                }
                if self
                    .worktree_form
                    .as_ref()
                    .is_some_and(|f| f.project_id == *project_id)
                {
                    self.worktree_form = None;
                }
                // The desktop's `activateWorkspace(checkoutKey(project.id,
                // worktree.path))`: navigate into the created checkout
                // through `pending_apply`, so the draft guard still applies
                // like any other checkout switch. A queued navigation wins
                // — never clobber it.
                if self.pending_apply.is_none()
                    && self.guard.is_none()
                    && self.save_resume.is_none()
                {
                    self.pending_apply =
                        Some(crate::editor::navigation::PendingNav::SelectCheckout {
                            project_id: project_id.clone(),
                            checkout: PathBuf::from(&created.info.path),
                        });
                }
            }
            (Req::WorktreeCreate { project_id, .. }, Err(e)) => {
                if let Some(f) = self
                    .worktree_form
                    .as_mut()
                    .filter(|f| f.project_id == *project_id)
                {
                    f.submitting = false;
                    f.error = Some(e);
                } else {
                    self.notice = Some(err_notice(&e));
                }
            }
            (Req::EnvCopy { project_id, .. }, Ok(ReplyData::EnvCopy(report))) => {
                if let Some(notice) = self.worktree_env.get_mut(project_id) {
                    notice.report = Some(report);
                    notice.error = None;
                    notice.retrying = false;
                }
            }
            (Req::EnvCopy { project_id, .. }, Err(e)) => {
                if let Some(notice) = self.worktree_env.get_mut(project_id) {
                    notice.report = None;
                    notice.error = Some(e);
                    notice.retrying = false;
                } else {
                    self.notice = Some(err_notice(&e));
                }
            }
            // `load` never fails: corrupt JSON falls back per field, exactly
            // like the desktop's readLayout. Other keys have no consumer yet.
            (Req::GetSetting { key }, Ok(ReplyData::Setting(value)))
                if key == crate::editor::history_layout::HISTORY_LAYOUT_KEY =>
            {
                self.history.layout =
                    crate::editor::history_layout::HistoryLayout::load(value.as_deref());
                // One-time seed of TableState widths — after this,
                // `column_width == None` means auto/reset only, so the graph
                // override survives restart and double-click reset sticks.
                crate::editor::history::seed_columns_from_layout(&mut self.history);
            }
            (Req::GetSetting { key }, Ok(ReplyData::Setting(value)))
                if key == crate::editor::lsp::SERVERS_KEY =>
            {
                self.lsp.apply_config(value.as_deref());
            }
            // Indent override restores before/after docs open: mirror it
            // into whichever code surfaces exist right now.
            (Req::GetSetting { key }, Ok(ReplyData::Setting(value)))
                if key == crate::editor::indent::INDENT_KEY =>
            {
                let choice =
                    crate::editor::indent::UnitChoice::parse(value.as_deref().unwrap_or("auto"));
                self.indent_choice = choice;
                if let Some(doc) = self.doc.as_mut() {
                    doc.code.set_indent_choice(choice);
                }
                self.scratch_code.set_indent_choice(choice);
            }
            // The inline-blame toggle restores on the same lane: an absent
            // value means the default (on).
            (Req::GetSetting { key }, Ok(ReplyData::Setting(value)))
                if key == crate::editor::blame::BLAME_KEY =>
            {
                let enabled = value.as_deref().unwrap_or("1") != "0";
                self.apply_blame_enabled(enabled);
                crate::editor::blame::sync_visibility(self);
                if enabled {
                    crate::editor::blame::request(self);
                }
            }
            // The Vim switch restores on the same lane: only `"1"` is on.
            (Req::GetSetting { key }, Ok(ReplyData::Setting(value)))
                if key == crate::editor::vim::VIM_KEY =>
            {
                self.apply_vim_enabled(value.as_deref() == Some("1"));
            }
            (Req::GetSetting { key }, Err(e)) if key == crate::editor::lsp::SERVERS_KEY => {
                // Un-pend + bounded retry live in lsp.rs; presets keep
                // serving until a read succeeds.
                self.lsp.config_get_failed(e);
            }
            (Req::SetSetting { key, .. }, Err(e)) if key == crate::editor::lsp::SERVERS_KEY => {
                self.lsp.persist_failed(e);
            }
            (Req::SetSetting { .. }, _) => {
                // Ok or Err alike: the write attempt is done; a still-dirty
                // flag re-arms on the next poll, bounded by user activity.
                self.history.layout_save_pending = false;
            }
            (Req::CurrentBranch, result) => {
                self.branch.checkout = current.clone();
                self.branch.pending = false;
                match result {
                    Ok(ReplyData::CurrentBranch(data)) => {
                        self.branch.data = Some(data);
                        self.branch.error = None;
                    }
                    Err(error) => self.branch.error = Some(error),
                    _ => {}
                }
            }
            (Req::Changes, Ok(ReplyData::Changes(data))) => {
                // The merge-message offer reads the reply before it lands.
                crate::editor::commit::prefill_merge_message(&mut self.commit, &data);
                self.changes.data = Some(data);
                self.changes.checkout = current.clone();
                self.changes.loading = false;
                self.changes.error = None;
            }
            (Req::Changes, Err(e)) => {
                self.changes.loading = false;
                if self.changes.data.is_none() {
                    self.changes.error = Some(e);
                } else {
                    self.notice = Some(stale_notice(&e));
                }
            }
            (Req::ChangesPoll, result) => {
                // The quiet lane: never `changes.loading`, `changes.error`
                // or a notice — only the poll's own schedule and, on a
                // change, the fresh data.
                self.autorefresh.pending = false;
                let took = self
                    .autorefresh
                    .sent
                    .map(|sent| sent.elapsed())
                    .unwrap_or_default();
                let delay = match &result {
                    Ok(_) => crate::editor::autorefresh::next_delay(took),
                    Err(_) => {
                        std::time::Duration::from_secs_f64(crate::editor::autorefresh::INTERVAL)
                    }
                };
                self.autorefresh.next_at = self.autorefresh.sent_clock + delay.as_secs_f64();
                if let Ok(ReplyData::Changes(data)) = result {
                    // The merge-message offer reads the reply before it lands.
                    crate::editor::commit::prefill_merge_message(&mut self.commit, &data);
                    if Some(&data) != self.changes.data.as_ref() {
                        self.changes.data = Some(data);
                        self.changes.checkout = current.clone();
                        // The selected diff may have shifted too: re-read it
                        // quietly — no spinner, and the old patch stays up
                        // until the new one lands.
                        if let (Some(checkout), Some(key)) =
                            (self.checkout.clone(), current.clone())
                        {
                            self.enqueue_patch_refresh(checkout, key);
                        }
                    }
                }
            }
            (
                Req::Diff {
                    layer,
                    path,
                    commit,
                },
                Ok(ReplyData::Diff(diff)),
            ) => {
                let key = current.clone().unwrap_or_default();
                let patch = patch_from_diff(diff, &key);
                if let Some(commit) = commit {
                    // Commit detail (history pane): only the selected commit.
                    if self.history.selected.as_deref() == Some(commit.as_str()) {
                        self.history.detail_error = None;
                        let files = rune_kit::diff::parse(&patch.raw);
                        let files = if self.history.show_all_files {
                            files
                        } else {
                            crate::editor::history::scope_diff_files(
                                files,
                                self.history.path.as_deref(),
                            )
                        };
                        self.history.diff.set_files(files);
                        crate::editor::patch::refind(self, crate::editor::patch::Pane::History);
                        self.history.detail = Some(patch);
                        self.history.detail_loading = false;
                    }
                } else if self.changes.layer.as_deref() == Some(layer.as_str())
                    && self.changes.patch_path == *path
                {
                    self.changes
                        .diff
                        .set_files(rune_kit::diff::parse(&patch.raw));
                    crate::editor::patch::refind(self, crate::editor::patch::Pane::Changes);
                    self.changes.patch = Some(patch);
                    self.changes.patch_loading = false;
                }
            }
            (
                Req::Diff {
                    commit: Some(commit),
                    ..
                },
                Err(e),
            ) => {
                // Commit-detail diff (history pane): release its spinner and
                // show the failure in the detail pane (with Retry) for the
                // commit it was read for — the changes patch lane is untouched.
                self.history.detail_loading = false;
                if self.history.selected.as_deref() == Some(commit.as_str()) {
                    self.history.detail_error = Some((commit.clone(), e));
                }
            }
            (Req::Diff { .. }, Err(e)) => {
                self.changes.patch_loading = false;
                self.changes.error = Some(e);
            }
            (
                Req::History {
                    skip, branch, path, ..
                },
                Ok(ReplyData::History(page)),
            ) => {
                let matches_filter = self.history.branch == *branch && self.history.path == *path;
                if matches_filter {
                    // A page applies only at the offset it was read from: a
                    // reload can replace the list while a slower page flies,
                    // and appending that page would splice two snapshots. A
                    // moved tip can still repeat a boundary row, so ids
                    // already listed are dropped.
                    let applied = if *skip == 0 {
                        self.history.commits = page.commits;
                        true
                    } else if *skip as usize == self.history.commits.len() {
                        let listed: std::collections::HashSet<String> =
                            self.history.commits.iter().map(|c| c.id.clone()).collect();
                        self.history
                            .commits
                            .extend(page.commits.into_iter().filter(|c| !listed.contains(&c.id)));
                        true
                    } else {
                        false
                    };
                    if applied {
                        if *skip == 0 {
                            self.history.empty_repo = page.empty_repo;
                            // A reload that no longer lists the selected
                            // commit would leave the pane on "Select a
                            // commit". With more history to read, page on
                            // until it turns up (new commits pushed it past
                            // the window); with none, it was rewritten
                            // (rebase, amend, reset), so drop the stale pick
                            // and let `auto_select` land on HEAD.
                            let missing = self.history.selected.clone().filter(|id| {
                                id != crate::editor::history::UNCOMMITTED_ID
                                    && !self.history.commits.iter().any(|c| &c.id == id)
                            });
                            if let Some(id) = missing {
                                if page.next_skip.is_some() {
                                    self.history.jump_to.get_or_insert(id);
                                } else {
                                    self.history.selected = None;
                                    self.history.detail = None;
                                    self.history.detail_loading = false;
                                }
                            }
                        }
                        self.history.graph = if self.history.path.is_some() {
                            None
                        } else {
                            Some(std::sync::Arc::new(
                                crate::editor::history_graph::layout_graph(&self.history.commits),
                            ))
                        };
                        self.history.next_skip = page.next_skip;
                        self.history.checkout = current.clone();
                        self.history.error = None;
                    }
                    self.history.loading = false;
                    self.history.loading_more = false;
                }
            }
            (Req::History { branch, path, .. }, Err(e)) => {
                // A failure for a branch or file scope the list has moved on
                // from says nothing about the rows on screen.
                if self.history.branch == *branch && self.history.path == *path {
                    self.history.loading = false;
                    self.history.loading_more = false;
                    if self.history.commits.is_empty() {
                        self.history.error = Some(e);
                    } else {
                        self.notice = Some(stale_notice(&e));
                    }
                }
            }
            (
                Req::HistorySearch {
                    query,
                    branch,
                    path,
                },
                result,
            ) => {
                let search = &mut self.history.search;
                let answers = search
                    .asked
                    .as_ref()
                    .is_some_and(|(q, b, p)| q == query && b == branch && p == path);
                if answers {
                    search.loading = false;
                    match result {
                        Ok(ReplyData::HistorySearch(found)) => {
                            search.id_set = found.ids.iter().cloned().collect();
                            search.ids = found.ids;
                            search.truncated = found.truncated;
                            search.error = None;
                            search.done = true;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            search.error = Some(e);
                            search.done = false;
                        }
                    }
                }
            }
            (Req::Branches, Ok(ReplyData::Branches(branches))) => {
                self.history.branches = branches;
            }
            (Req::FileList, Ok(ReplyData::FileList(paths, ignored, truncated))) => {
                if self.files.model_checkout != self.checkout_key {
                    self.files.ignored_open.clear();
                    self.files.empty_dirs.clear();
                }
                self.files.paths = paths;
                self.files.ignored = ignored;
                self.files.truncated = truncated;
                self.files.loading = false;
                self.files.error = None;
                self.rebuild_file_model();
                self.finish_file_reveal();
                // A same-count path swap leaves `matched_len`/checkout
                // untouched, so `quick_open::poll` can't see it — an open
                // palette recomputes here instead of offering removed
                // paths and hiding new ones.
                if self.quick_open.open {
                    crate::editor::quick_open::refresh_matches(self);
                }
            }
            (Req::IgnoredChildren { dir }, Ok(ReplyData::IgnoredChildren(children))) => {
                self.files.ignored_open.insert(dir.clone(), children);
                self.rebuild_file_model();
                self.files.model.set_expanded(dir, true);
                if self
                    .files
                    .reveal
                    .as_ref()
                    .is_some_and(|path| path.starts_with(&format!("{dir}/")))
                {
                    self.finish_file_reveal();
                } else {
                    self.files.model.select(dir);
                }
            }
            (Req::IgnoredChildren { dir }, Err(e)) => {
                if self
                    .files
                    .reveal
                    .as_ref()
                    .is_some_and(|p| p.starts_with(&format!("{dir}/")))
                {
                    self.files.reveal = None;
                }
                self.notice = Some(err_notice(&e));
            }
            (Req::FileList, Err(e)) => {
                self.files.loading = false;
                self.files.reveal = None;
                if self.files.paths.is_empty() {
                    self.files.error = Some(e);
                } else {
                    self.notice = Some(stale_notice(&e));
                }
            }
            (Req::Search { query }, Ok(ReplyData::Search(result)))
                if self.files.search.mode == SearchMode::Content
                    && self.files.search.issued.as_deref() == Some(query) =>
            {
                self.files.search.results = Some(result);
                self.files.search.searching = false;
                self.files.search.error = None;
            }
            (Req::ConceptSearch { query }, Ok(ReplyData::Search(result)))
                if self.files.search.mode == SearchMode::Concept
                    && self.files.search.query == *query =>
            {
                self.files.search.results = Some(result);
                self.files.search.searching = false;
                self.files.search.error = None;
            }
            (Req::GoToSearch { query }, Ok(ReplyData::Search(result))) => {
                crate::editor::navigation::go_to_search_reply(self, query.clone(), result);
            }
            (Req::GoToSearch { .. }, Err(e)) => {
                self.go_to = None;
                self.notice = Some(err_notice(&e));
            }
            (Req::ConfigFiles { .. }, Ok(ReplyData::ConfigAliases(aliases))) => {
                crate::editor::navigation::go_to_config_reply(self, aliases);
            }
            (Req::ConfigFiles { .. }, Err(e)) => {
                // Only an in-flight import lookup owns this lane; a name
                // search pending meanwhile must survive the error.
                if self
                    .go_to
                    .as_ref()
                    .is_some_and(|p| matches!(p.stage, GoToStage::AwaitConfigs { .. }))
                {
                    self.go_to = None;
                }
                self.notice = Some(err_notice(&e));
            }
            (Req::Search { query }, Err(e))
                if self.files.search.mode == SearchMode::Content
                    && self.files.search.issued.as_deref() == Some(query) =>
            {
                self.files.search.searching = false;
                self.files.search.error = Some(e);
            }
            (Req::ConceptSearch { query }, Err(e))
                if self.files.search.mode == SearchMode::Concept
                    && self.files.search.query == *query =>
            {
                self.files.search.searching = false;
                self.files.search.error = Some(if e == "No searchable words" {
                    e
                } else {
                    format!("Context search unavailable: {e}")
                });
            }
            (Req::File { path, token, line }, Ok(ReplyData::File(file)))
                if self.doc_load.as_ref().is_some_and(|(t, _)| t == token) =>
            {
                self.doc_load = None;
                self.install_doc(path.clone(), file, *line);
                crate::editor::session::file_loaded(self, path);
            }
            (Req::Highlight { path, .. }, Ok(ReplyData::Highlight(result))) => {
                crate::editor::highlight::apply(self, path, result);
            }
            (Req::Highlight { path, .. }, Err(_)) => {
                crate::editor::highlight::apply_error(self, path);
            }
            (Req::Blame { path }, Ok(ReplyData::Blame(view))) => {
                crate::editor::blame::apply(self, path, view);
            }
            (Req::Blame { path }, Err(e)) => {
                crate::editor::blame::apply_error(self, path, &e);
            }
            (Req::ConflictSides { path }, Ok(ReplyData::ConflictSides(sides))) => {
                crate::editor::conflict::apply_sides(self, path, sides);
            }
            (Req::LineChanges { path }, Ok(ReplyData::LineChanges(changes))) => {
                crate::editor::line_changes::apply(self, path, changes);
            }
            (Req::LineChanges { path }, Err(_)) => {
                crate::editor::line_changes::apply_error(self, path);
            }
            (Req::File { path, .. }, Err(e)) => {
                self.doc_load = None;
                self.notice = Some(err_notice(&e));
                crate::editor::session::file_loaded(self, path);
            }
            (
                Req::ReloadFile {
                    path,
                    token,
                    revision,
                },
                Ok(ReplyData::File(file)),
            ) => {
                self.apply_reload(path, *token, *revision, file);
            }
            (Req::ReloadFile { path, .. }, Err(e)) => {
                // The request is consumed either way; the buffer, its
                // save_error and undo history are untouched — only the
                // failure surfaces.
                self.doc_reload = None;
                self.notice = Some(Notice {
                    text: format!("cannot reload '{path}': {e}"),
                    stale: false,
                });
            }
            (Req::Stashes, Ok(ReplyData::Stashes(list))) => {
                self.stashes.stashes = list;
                self.stashes.checkout = current.clone();
                self.stashes.shared_repo = true;
                self.stashes.loading = false;
                self.stashes.error = None;
            }
            (Req::Stashes, Err(e)) => {
                self.stashes.loading = false;
                if self.stashes.stashes.is_empty() {
                    self.stashes.error = Some(e);
                } else {
                    self.notice = Some(stale_notice(&e));
                }
            }
            (Req::StashDiff { stash }, Ok(ReplyData::StashDiff(diff)))
                if self.stashes.selected.as_deref() == Some(stash.as_str()) =>
            {
                let patch = patch_from_diff(diff, &current.clone().unwrap_or_default());
                self.stashes
                    .diff
                    .set_files(rune_kit::diff::parse(&patch.raw));
                crate::editor::patch::refind(self, crate::editor::patch::Pane::Stashes);
                self.stashes.detail = Some(patch);
                self.stashes.detail_loading = false;
            }
            (Req::StashDiff { .. }, Err(e)) => {
                self.stashes.detail_loading = false;
                self.notice = Some(err_notice(&e));
            }
            (
                Req::ExternalOpen { project_id, .. },
                Ok(ReplyData::ExternalOpen {
                    checkout,
                    path,
                    line,
                }),
            ) => {
                self.apply_external_open(project_id, checkout, path, line);
            }
            (Req::ExternalOpen { .. }, Err(e)) => {
                self.notice = Some(err_notice(&e));
            }
            (Req::CheckFile { path, revision }, Ok(ReplyData::File(file))) => {
                self.autorefresh.check_pending = false;
                self.apply_check(path, *revision, file);
            }
            (Req::CheckFile { .. }, _) => {
                // The quiet probe: a failed read surfaces nothing — the
                // next tick simply tries again.
                self.autorefresh.check_pending = false;
            }
            (Req::ReplaceInFiles { .. }, Ok(ReplyData::Replaced(out))) => {
                self.files.search.replacing = false;
                let files = out.files.len();
                let mut text = format!(
                    "Replaced {} {} in {files} {}.",
                    out.replaced,
                    if out.replaced == 1 {
                        "match"
                    } else {
                        "matches"
                    },
                    if files == 1 { "file" } else { "files" },
                );
                if !out.skipped.is_empty() {
                    text.push_str(&format!(" Left alone: {}.", out.skipped.join(", ")));
                }
                self.notice = Some(err_notice(&text));
                // Show what is left, and let an open clean file follow the disk now.
                let query = self.files.search_edit.text.trim().to_string();
                if !query.is_empty() {
                    self.files.search.pending = Some((query, 0.0));
                }
                self.autorefresh.check_next_at = 0.0;
            }
            (Req::ReplaceInFiles { .. }, Err(e)) => {
                self.files.search.replacing = false;
                self.notice = Some(err_notice(&e));
            }
            (
                Req::SaveFile { path, .. } | Req::OverwriteFile { path, .. },
                Ok(ReplyData::Saved(file)),
            ) => {
                self.finish_save(path.clone(), Ok(file));
            }
            (Req::SaveFile { path, .. } | Req::OverwriteFile { path, .. }, Err(e)) => {
                self.finish_save(path.clone(), Err(e));
            }
            (
                Req::RenamePath { path, .. } | Req::MovePath { path, .. },
                Ok(ReplyData::Renamed(to)),
            ) => {
                self.finish_rename(path, to, matches!(reply.req, Req::MovePath { .. }));
            }
            (Req::RenamePath { .. } | Req::MovePath { .. }, Err(e)) => {
                self.notice = Some(err_notice(&e));
            }
            (Req::CreateEntry { folder, .. }, Ok(ReplyData::Created(path))) => {
                self.finish_create(path, *folder);
            }
            (Req::CreateEntry { .. }, Err(e)) => self.notice = Some(err_notice(&e)),
            (Req::CopyPaths { .. }, Ok(ReplyData::Copied { paths, error })) => {
                self.finish_copy(&paths, error.as_deref());
            }
            (Req::CopyPaths { .. }, Err(e)) => self.notice = Some(err_notice(&e)),
            (Req::TrashPath { .. }, Err(e)) => self.notice = Some(err_notice(&e)),
            (
                Req::StageResolved { .. }
                | Req::Stage { .. }
                | Req::Unstage { .. }
                | Req::Discard { .. }
                | Req::Resolve { .. }
                | Req::Operation { .. },
                Ok(ReplyData::Ok),
            ) => {
                self.changes.busy = None;
                self.changes.error = None;
                self.after_write("changes");
            }
            (
                Req::StageResolved { .. }
                | Req::Stage { .. }
                | Req::Unstage { .. }
                | Req::Discard { .. }
                | Req::Resolve { .. }
                | Req::Operation { .. },
                Err(e),
            ) => {
                self.changes.busy = None;
                self.changes.error = Some(e.clone());
                self.notice = Some(err_notice(&e));
            }
            (Req::Commit { .. }, Ok(ReplyData::Commit(result))) => {
                self.commit.committing = false;
                self.commit.message = rune::edit::TextEdit::new("");
                self.after_write("commit");
                let branch = result.branch.as_deref().unwrap_or("HEAD");
                self.notice = Some(crate::editor::state::Notice {
                    text: format!(
                        "committed {} on {branch}",
                        &result.head[..result.head.len().min(8)]
                    ),
                    stale: false,
                });
            }
            (Req::Commit { .. }, Err(e)) => {
                self.commit.committing = false;
                self.commit.error = Some(e.clone());
                self.notice = Some(err_notice(&e));
            }
            (Req::Push, Ok(ReplyData::Push(result))) => {
                self.commit.pushing = false;
                self.after_write("push");
                if !result.summary.is_empty() {
                    self.notice = Some(crate::editor::state::Notice {
                        text: result.summary,
                        stale: false,
                    });
                }
            }
            (Req::Push, Err(e)) => {
                self.commit.pushing = false;
                self.commit.error = Some(e.clone());
                self.notice = Some(err_notice(&e));
            }
            _ => {}
        }
    }

    fn finish_save(&mut self, path: String, result: Result<GitViewFile, String>) {
        let resume = self.save_resume.take();
        let resolve = self
            .doc
            .as_ref()
            .is_some_and(|d| d.path == path && d.resolve_after_save);
        if self.doc.as_ref().is_some_and(|d| d.path == path) {
            let doc = self.doc.as_mut().unwrap();
            doc.saving = false;
            doc.resolve_after_save = false;
            match &result {
                Ok(file) => {
                    doc.mark_saved(file);
                    doc.save_error = None;
                }
                Err(e) => {
                    doc.save_error = Some(e.clone());
                    // The guarded save raced a disk write: the notice row
                    // offers Overwrite/Reload for exactly this failure.
                    if e.contains("changed on disk") {
                        doc.disk_notice = Some(crate::editor::draft::DiskNotice::Changed);
                    }
                }
            }
            // The save flight is over on every outcome — restore the doc's
            // own editability. The freeze only changed input handling, so
            // the TextEdit model and its undo history were never touched.
            doc.code.read_only = !doc.kind.editable() || doc.truncated;
        }
        if result.is_ok() {
            // A landed save lets the LSP mirror emit its didSave — only
            // when the saved path is still the mirrored document.
            self.lsp_note_saved(&path);
            if resolve {
                crate::editor::files::stage_resolved_doc(self);
            }
            // The saved file is what Git blames, so the annotations are
            // re-read once the draft matches the disk again.
            crate::editor::blame::sync_visibility(self);
            crate::editor::blame::request(self);
            crate::editor::line_changes::sync_visibility(self);
            crate::editor::line_changes::request(self);
        }
        match result {
            Ok(_) => {
                // A successful save resumes the navigation that was waiting
                // — possibly after the rest of a Save All's queue.
                if let Some(guard) = resume {
                    self.continue_save_queue(guard);
                }
            }
            Err(_) => {
                // Failed save retains the draft and cancels the navigation.
            }
        }
    }

    /// Save All's chain: the next still-dirty path in `queue` is activated
    /// and saved under the same `save_resume`; a path that turned clean
    /// while the guard was up is skipped. When the queue drains the pending
    /// navigation resumes. A refused save (validation) keeps the failing
    /// tab active and drops the pending navigation, like a failed reply.
    fn continue_save_queue(&mut self, mut guard: crate::editor::navigation::Guard) {
        while let Some(next) = guard.queue.first().cloned() {
            guard.queue.remove(0);
            if !self.path_is_dirty(&next) {
                continue;
            }
            if self.doc.as_ref().is_none_or(|d| d.path != next) {
                self.activate_tab(&next);
            }
            guard.doc_path = next;
            if let Some(err) = self.doc.as_ref().and_then(|d| d.validate_save()) {
                if let Some(doc) = self.doc.as_mut() {
                    doc.save_error = Some(err);
                }
                self.save_resume = None;
                return;
            }
            self.save_resume = Some(guard);
            crate::editor::navigation::enqueue_save_ed(self);
            return;
        }
        self.pending_apply = Some(guard.pending);
    }

    /// A validated external open request: queue it as ONE guarded pending
    /// carrying project+checkout+path, so the draft guard treats the
    /// checkout switch and the doc open atomically — consumed exactly once,
    /// never split into an orphaned open against the wrong checkout.
    ///
    /// The pending slot is single: when another navigation is already
    /// queued, guarded, or waiting on a save-resume, the request is refused
    /// loudly instead of overwriting it — the earlier request always wins.
    fn apply_external_open(
        &mut self,
        project_id: &str,
        checkout: PathBuf,
        path: String,
        line: Option<u64>,
    ) {
        if self.pending_apply.is_some() || self.guard.is_some() || self.save_resume.is_some() {
            self.notice = Some(crate::editor::state::Notice {
                text: "another navigation is already pending; the external open was ignored".into(),
                stale: true,
            });
            return;
        }
        self.pending_apply = Some(crate::editor::navigation::PendingNav::ExternalOpen {
            project_id: project_id.to_string(),
            checkout,
            path,
            line,
        });
    }

    fn finish_file_reveal(&mut self) {
        let Some(path) = self.files.reveal.take() else {
            return;
        };
        self.mark_followed();
        if self.files.model.contains(&path) {
            self.files.model.expand_to(&path);
            self.files.model.select(&path);
            self.files.scroll_to = Some(path);
            return;
        }
        // A move can put a tracked file inside a collapsed ignored subtree.
        if let Some(dir) = super::expand_ignored(&self.files.ignored, &self.files.ignored_open)
            .into_iter()
            .find_map(|entry| {
                let dir = entry.strip_suffix('/')?;
                (path.starts_with(&entry) && !self.files.ignored_open.contains_key(dir))
                    .then(|| dir.to_owned())
            })
            && let (Some(checkout), Some(key)) = (self.checkout.clone(), self.checkout_key.clone())
            && self.enqueue_write(checkout, key, Req::IgnoredChildren { dir })
        {
            self.files.reveal = Some(path);
        } else if self.section == Section::Files {
            self.notice = Some(err_notice(&format!("{path} is not visible in Files")));
        }
    }

    /// Refresh the views after Move or Rename. Close clean parked tabs and
    /// reload the active clean tab at its new path, but keep any draft that
    /// changed while the worker was moving the entry.
    fn finish_rename(&mut self, from: &str, to: String, moved: bool) {
        let inside = format!("{from}/");
        self.files.empty_dirs = std::mem::take(&mut self.files.empty_dirs)
            .into_iter()
            .map(|d| match d.strip_prefix(&inside) {
                Some(rest) => format!("{to}/{rest}"),
                None if d == from => to.clone(),
                None => d,
            })
            .collect();
        self.files.ignored_open.retain(|dir, _| {
            let prefix = format!("{dir}/");
            dir != from
                && !dir.starts_with(&inside)
                && !from.starts_with(&prefix)
                && !to.starts_with(&prefix)
        });
        let (Some(checkout), Some(key)) = (self.checkout.clone(), self.checkout_key.clone()) else {
            return;
        };
        if self.enqueue_read(checkout.clone(), key.clone(), Req::FileList) {
            if moved {
                self.files.filter = rune::edit::TextEdit::new("");
                self.files.search.open = false;
                self.files.reveal = Some(to.clone());
                // Git stops listing the old folder once its last entry moves out.
                if let Some((parent, _)) = from.rsplit_once('/') {
                    self.files.empty_dirs.insert(parent.to_owned());
                }
                if self.files.model.get(from).is_some_and(|node| {
                    node.dir || matches!(node.data, Some(FileMark::IgnoredDir | FileMark::EmptyDir))
                }) {
                    self.files.empty_dirs.insert(to.clone());
                }
                self.notice = None;
            }
        } else {
            self.notice = Some(stale_notice(
                "The file changed, but the Files refresh could not be queued",
            ));
        }
        if !self.folder_project {
            self.enqueue_read(checkout.clone(), key.clone(), Req::Changes);
        }
        let new_of = |p: &str| {
            if p == from {
                Some(to.clone())
            } else {
                p.strip_prefix(&inside).map(|rest| format!("{to}/{rest}"))
            }
        };
        // Inactive tabs under the entry close — clean ones outright, a
        // draft or a mid-save stays on its old path.
        let inactive: Vec<String> = self
            .tabs
            .order
            .iter()
            .filter(|p| new_of(p).is_some() && self.doc.as_ref().is_none_or(|d| d.path != **p))
            .cloned()
            .collect();
        let mut kept = None;
        for p in inactive {
            if self
                .tabs
                .parked
                .get(&p)
                .is_some_and(|d| d.dirty() || d.saving)
            {
                kept = kept.or(Some(p));
                continue;
            }
            self.tabs.close(&mut self.doc, &p);
        }
        if let Some(d) = self.doc.as_ref()
            && let Some(new) = new_of(&d.path)
        {
            if d.dirty() || d.saving {
                kept = kept.or_else(|| Some(d.path.clone()));
            } else {
                // Reopen at the new path: the old tab entry goes first so
                // the slot stays empty and the reload installs cleanly.
                let old = d.path.clone();
                self.doc = None;
                self.tabs.close(&mut self.doc, &old);
                self.doc_seq += 1;
                let token = self.doc_seq;
                if self.enqueue_read(
                    checkout,
                    key,
                    Req::File {
                        path: new.clone(),
                        token,
                        line: None,
                    },
                ) {
                    self.doc_load = Some((token, new));
                }
            }
        }
        if let Some(old) = kept {
            let new = new_of(&old).unwrap_or_default();
            self.notice = Some(err_notice(&format!(
                "{old} {} to {new} — the open draft still points at the old path",
                if moved { "moved" } else { "was renamed" },
            )));
        }
        if let Some((_, load_path)) = &self.doc_load
            && (*load_path == from || load_path.starts_with(&inside))
        {
            self.doc_load = None;
        }
    }

    /// A file or folder was created: the tree and Changes re-read and the
    /// tree opens on it; a new file always opens as a new editor tab.
    /// Copies landed: re-read the tree and Changes, show the last one, and
    /// keep a copied folder visible even when Git lists nothing in it.
    fn finish_copy(&mut self, paths: &[String], error: Option<&str>) {
        if let Some(e) = error {
            self.notice = Some(err_notice(e));
        }
        let (Some(checkout), Some(key)) = (self.checkout.clone(), self.checkout_key.clone()) else {
            return;
        };
        for path in paths {
            if checkout.join(path).is_dir() {
                self.files.empty_dirs.insert(path.clone());
            }
        }
        self.enqueue_read(checkout.clone(), key.clone(), Req::FileList);
        self.enqueue_read(checkout, key, Req::Changes);
        if let Some(last) = paths.last() {
            self.files.reveal = Some(last.clone());
        }
    }

    fn finish_create(&mut self, path: String, folder: bool) {
        let (Some(checkout), Some(key)) = (self.checkout.clone(), self.checkout_key.clone()) else {
            return;
        };
        self.enqueue_read(checkout.clone(), key.clone(), Req::FileList);
        self.enqueue_read(checkout.clone(), key.clone(), Req::Changes);
        self.files.reveal = Some(path.clone());
        if folder {
            self.files.empty_dirs.insert(path);
        } else {
            // A created file always opens as a new tab: the load's reply
            // installs it, parking whatever is open — draft and all —
            // instead of dropping it.
            self.doc_seq += 1;
            let token = self.doc_seq;
            if self.enqueue_read(
                checkout,
                key,
                Req::File {
                    path: path.clone(),
                    token,
                    line: None,
                },
            ) {
                self.doc_load = Some((token, path));
            }
        }
    }

    /// A file or folder went to the Trash: the tree and Changes re-read and
    /// every clean open tab under it closes — the active one through
    /// `close_tab` (its neighbour activates and re-requests), a parked one
    /// in place. A tab that is dirty or mid-save is kept, with a notice:
    /// nothing unsaved or in-flight silently goes away.
    /// Rune's answer for a queued trash: on success drop the tabs under
    /// `path` and re-read the tree, if `checkout_key` is still the open
    /// checkout; on failure say why.
    pub fn trash_finished(
        &mut self,
        path: &str,
        checkout_key: Option<&str>,
        result: Result<(), String>,
    ) {
        match result {
            Ok(()) if checkout_key.is_none() || checkout_key == self.checkout_key.as_deref() => {
                self.finish_trash(path)
            }
            Ok(()) => {}
            Err(e) => self.notice = Some(err_notice(&e)),
        }
    }

    fn finish_trash(&mut self, path: &str) {
        let inside = format!("{path}/");
        self.files
            .empty_dirs
            .retain(|d| d != path && !d.starts_with(&inside));
        if let (Some(checkout), Some(key)) = (self.checkout.clone(), self.checkout_key.clone()) {
            self.enqueue_read(checkout.clone(), key.clone(), Req::FileList);
            self.enqueue_read(checkout, key, Req::Changes);
        }
        let mut victims: Vec<String> = self
            .tabs
            .order
            .iter()
            .filter(|p| **p == path || p.starts_with(&inside))
            .cloned()
            .collect();
        // A document that never became a tab (a direct install) is a
        // victim too.
        if let Some(d) = self.doc.as_ref()
            && (d.path == path || d.path.starts_with(&inside))
            && !victims.contains(&d.path)
        {
            victims.push(d.path.clone());
        }
        let mut kept = None;
        for p in victims {
            let (active, dirty, saving) = if let Some(d) = self.doc.as_ref().filter(|d| d.path == p)
            {
                (true, d.dirty(), d.saving)
            } else if let Some(d) = self.tabs.parked.get(&p) {
                (false, d.dirty(), d.saving)
            } else {
                continue;
            };
            if dirty || saving {
                kept = kept.or(Some(p));
                continue;
            }
            if active {
                self.close_tab(&p);
            } else {
                self.tabs.close(&mut self.doc, &p);
            }
        }
        if let Some(p) = kept {
            self.notice = Some(err_notice(&format!(
                "{p} was moved to the Trash — the open draft is all that is left of it"
            )));
        }
    }

    fn after_write(&mut self, what: &str) {
        let Some(key) = self.checkout_key.clone() else {
            return;
        };
        let Some(checkout) = self.checkout.clone() else {
            return;
        };
        match what {
            "commit" => {
                self.enqueue_read(checkout.clone(), key.clone(), Req::Changes);
                self.refresh_history();
            }
            "push" => {
                self.enqueue_read(checkout.clone(), key.clone(), Req::Changes);
                // A push moves remote-tracking refs, which the graph's ref
                // pills and the All-branches walk show. Refresh now when
                // History is on screen; otherwise invalidate the snapshot so
                // the next History entry reloads it.
                if self.section == Section::History {
                    self.refresh_history();
                } else {
                    self.history.checkout = None;
                }
            }
            _ => {
                self.enqueue_read(checkout.clone(), key.clone(), Req::Changes);
                self.enqueue_patch_refresh(checkout, key);
            }
        }
    }

    /// `true` while the selected checkout is still selectable: its project
    /// is registered and the checkout is the project root or a listed,
    /// non-missing worktree. An empty project list mid-load counts as
    /// "unknown", not invalid, so startup replies never trigger a spurious
    /// refresh.
    fn checkout_still_valid(&self) -> bool {
        let (Some(pid), Some(checkout)) = (self.project_id.as_deref(), self.checkout.as_ref())
        else {
            return true;
        };
        let Some(project) = self.projects.iter().find(|p| p.project.id == pid) else {
            return self.projects.is_empty() && self.projects_loading;
        };
        if checkout.as_path() == Path::new(&project.project.root) {
            return true;
        }
        self.worktrees
            .worktrees
            .iter()
            .any(|wt| !wt.missing && Path::new(&wt.path) == checkout.as_path())
    }

    fn enqueue_patch_refresh(&mut self, checkout: PathBuf, key: String) {
        if let (Some(layer), Some(path)) =
            (self.changes.layer.clone(), self.changes.patch_path.clone())
        {
            self.enqueue_read(
                checkout,
                key,
                Req::Diff {
                    layer,
                    path: Some(path),
                    commit: None,
                },
            );
        }
    }
}

/// Git marks binary diffs in the patch text itself; surface that as a flag
/// the patch pane can banner instead of trying to render it as text.
fn patch_from_diff(diff: GitViewDiff, checkout: &str) -> Patch {
    let binary = diff.patch.contains("Binary files") || diff.patch.contains("GIT binary patch");
    Patch {
        label: diff.label,
        raw: diff.patch,
        truncated: diff.truncated,
        binary,
        files: diff.files,
        detail: diff.detail,
        checkout: checkout.to_string(),
    }
}

fn err_notice(e: &str) -> crate::editor::state::Notice {
    crate::editor::state::Notice {
        text: e.to_string(),
        stale: false,
    }
}

fn stale_notice(e: &str) -> crate::editor::state::Notice {
    crate::editor::state::Notice {
        text: format!("refresh failed; showing cached data — {e}"),
        stale: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::State;
    use crate::editor::state::Section;
    use app_core::projects::ProjectView;
    use app_core::store::Project;
    use app_core::worktrees::{WorktreeInfo, WorktreeList};

    fn scene() -> State {
        let mut s = State::new(crate::test_handle());
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/tmp/co"));
        s.editor.checkout_key = Some(crate::editor::state::checkout_key(
            "p1",
            &PathBuf::from("/tmp/co"),
        ));
        s
    }

    fn pv(id: &str, name: &str, root: &str) -> ProjectView {
        ProjectView {
            project: Project {
                id: id.into(),
                name: name.into(),
                root: root.into(),
                workspace_id: app_core::store::DEFAULT_WORKSPACE_ID.into(),
                created_at: 0,
            },
            missing: false,
            parent_project_id: None,
        }
    }

    fn wt(name: &str, path: &str, is_root: bool) -> WorktreeInfo {
        WorktreeInfo {
            name: name.into(),
            path: path.into(),
            branch: None,
            head: String::new(),
            is_root,
            missing: false,
            dirty: None,
            changed: None,
        }
    }

    fn wt_list(worktrees: Vec<WorktreeInfo>) -> WorktreeList {
        WorktreeList {
            repo: true,
            worktrees,
        }
    }

    /// A trash the worker checked, queued for Rune and answered `Ok`.
    fn trash(s: &mut State, path: &str) {
        s.editor.apply_reply(reply(
            Req::TrashPath { path: path.into() },
            Ok(ReplyData::TrashEntry(std::path::Path::new("/c").join(path))),
        ));
        let queued = s.editor.trash_queue.pop().expect("queued for Rune");
        assert!(s.editor.trash_queue.is_empty());
        s.editor
            .trash_finished(&queued.path, queued.checkout_key.as_deref(), Ok(()));
    }

    #[test]
    fn a_failed_trash_says_why_and_a_late_one_leaves_another_checkout_alone() {
        let mut s = scene();
        let (backend, _jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_tab(&mut s, "t/a.txt", "a");
        open_tab(&mut s, "stay.txt", "s");
        s.editor
            .trash_finished("t", None, Err("cannot move to the Trash: denied".into()));
        assert!(s.editor.tabs.is_open("t/a.txt"), "nothing moved");
        assert!(
            s.editor
                .notice
                .as_ref()
                .is_some_and(|n| n.text.contains("denied"))
        );
        s.editor
            .trash_finished("t", Some("another checkout"), Ok(()));
        assert!(
            s.editor.tabs.is_open("t/a.txt"),
            "a trash that lands after a checkout switch closes nothing here"
        );
    }

    fn reply(req: Req, result: Result<ReplyData, String>) -> Reply {
        Reply {
            req,
            generation: 0,
            checkout_key: None,
            result,
        }
    }

    // -- per-project project/worktree replies -------------------------------

    #[test]
    fn a_folder_worktree_reply_switches_the_editor_to_files() {
        let mut s = scene();
        s.editor.section = Section::Changes;
        s.editor.apply_reply(reply(
            Req::Worktrees("p1".into()),
            Ok(ReplyData::Worktrees(WorktreeList {
                repo: false,
                worktrees: Vec::new(),
            })),
        ));
        assert!(s.editor.folder_project);
        assert_eq!(s.editor.section, Section::Files);
    }

    #[test]
    fn projects_reply_seeds_sidebar_worktrees_per_project() {
        let mut s = scene();
        s.editor.apply_reply(reply(
            Req::Projects,
            Ok(ReplyData::Projects(vec![
                pv("p1", "web", "/work/a/web"),
                pv("p2", "api", "/work/b/api"),
            ])),
        ));
        assert_eq!(s.editor.projects.len(), 2);
        // Every registered project got its own in-flight sidebar read —
        // keyed by id, so a reply can only land on the project it asked for.
        assert!(s.editor.sidebar_worktrees["p1"].loading);
        assert!(s.editor.sidebar_worktrees["p2"].loading);
        assert_eq!(s.editor.sidebar_worktrees.len(), 2);
    }

    #[test]
    fn worktrees_reply_for_unselected_project_stays_sidebar_only() {
        let mut s = scene();
        s.editor.projects = vec![
            pv("p1", "web", "/work/a/web"),
            pv("p2", "api", "/work/b/api"),
        ];
        s.editor.apply_reply(reply(
            Req::Worktrees("p1".into()),
            Ok(ReplyData::Worktrees(wt_list(vec![
                wt("web", "/work/a/web", true),
                wt("feat", "/work/a/feat", false),
            ]))),
        ));
        assert_eq!(s.editor.worktrees.worktrees.len(), 2);
        // p2's reply must NOT overwrite the selected project's picker list.
        s.editor.apply_reply(reply(
            Req::Worktrees("p2".into()),
            Ok(ReplyData::Worktrees(wt_list(vec![wt(
                "api",
                "/work/b/api",
                true,
            )]))),
        ));
        assert_eq!(
            s.editor.worktrees.worktrees.len(),
            2,
            "unselected project's list never lands in the picker"
        );
        assert_eq!(
            s.editor.worktrees.worktrees[0].name, "web",
            "picker still shows p1's list"
        );
        assert_eq!(
            s.editor.sidebar_worktrees["p2"]
                .list
                .as_ref()
                .unwrap()
                .worktrees
                .len(),
            1,
            "p2's list lives in its own sidebar entry"
        );
    }

    #[test]
    fn worktrees_error_lands_on_owning_project_only() {
        let mut s = scene();
        s.editor.projects = vec![
            pv("p1", "web", "/work/a/web"),
            pv("p2", "api", "/work/b/api"),
        ];
        s.editor.apply_reply(reply(
            Req::Worktrees("p2".into()),
            Err("git exploded".into()),
        ));
        assert!(s.editor.worktrees_error.is_none(), "picker error untouched");
        assert_eq!(
            s.editor.sidebar_worktrees["p2"].error.as_deref(),
            Some("git exploded")
        );
        assert!(!s.editor.sidebar_worktrees["p2"].loading);
    }

    #[test]
    fn vanished_selected_project_prunes_sidebar_and_refreshes() {
        let mut s = scene();
        s.editor.projects = vec![pv("p1", "web", "/work/a/web")];
        s.editor.sidebar_worktrees.insert(
            "p1".into(),
            SidebarWorktrees {
                list: Some(wt_list(vec![wt("web", "/work/a/web", true)])),
                loading: false,
                error: None,
            },
        );
        s.editor.sidebar_worktrees.insert(
            "gone".into(),
            SidebarWorktrees {
                list: None,
                loading: true,
                error: None,
            },
        );
        // p1 vanished from the registry; "gone" was never registered.
        s.editor.apply_reply(reply(
            Req::Projects,
            Ok(ReplyData::Projects(vec![pv("p2", "api", "/work/b/api")])),
        ));
        assert_eq!(s.editor.projects.len(), 1);
        assert!(
            !s.editor.sidebar_worktrees.contains_key("p1")
                && !s.editor.sidebar_worktrees.contains_key("gone"),
            "vanished projects lose their sidebar entries"
        );
        // The selected project is gone: section reads re-kicked so they
        // surface the honest not-found error (Changes is the default
        // section, so its loading flag arms).
        assert_eq!(s.editor.section, Section::Changes);
        assert!(
            s.editor.changes.loading,
            "refresh ran for the dead checkout"
        );
    }

    #[test]
    fn vanished_selected_worktree_triggers_refresh() {
        let mut s = scene();
        // /tmp/co is neither the project root nor a listed worktree.
        s.editor.projects = vec![pv("p1", "web", "/work/a/web")];
        s.editor.worktrees = wt_list(vec![wt("web", "/work/a/web", true)]);
        s.editor.apply_reply(reply(
            Req::Worktrees("p1".into()),
            Ok(ReplyData::Worktrees(wt_list(vec![wt(
                "web",
                "/work/a/web",
                true,
            )]))),
        ));
        assert!(
            s.editor.changes.loading,
            "checkout no longer selectable → honest refresh"
        );
    }

    #[test]
    fn listed_selected_worktree_does_not_refresh() {
        let mut s = scene();
        s.editor.projects = vec![pv("p1", "web", "/work/a/web")];
        s.editor.worktrees = wt_list(vec![
            wt("web", "/work/a/web", true),
            wt("co", "/tmp/co", false),
        ]);
        s.editor.apply_reply(reply(
            Req::Worktrees("p1".into()),
            Ok(ReplyData::Worktrees(wt_list(vec![
                wt("web", "/work/a/web", true),
                wt("co", "/tmp/co", false),
            ]))),
        ));
        assert!(
            !s.editor.changes.loading,
            "checkout still listed → no spurious refresh"
        );
    }

    #[test]
    fn root_checkout_stays_valid_without_worktree_listing() {
        let mut s = scene();
        // Select the project ROOT as checkout: valid even when the worktree
        // list doesn't repeat it.
        s.editor.checkout = Some(PathBuf::from("/work/a/web"));
        s.editor.checkout_key = Some(crate::editor::state::checkout_key(
            "p1",
            &PathBuf::from("/work/a/web"),
        ));
        s.editor.projects = vec![pv("p1", "web", "/work/a/web")];
        s.editor.worktrees = wt_list(vec![wt("web", "/work/a/web", true)]);
        s.editor.apply_reply(reply(
            Req::Worktrees("p1".into()),
            Ok(ReplyData::Worktrees(wt_list(vec![wt(
                "web",
                "/work/a/web",
                true,
            )]))),
        ));
        assert!(!s.editor.changes.loading);
    }

    fn file_list_reply(paths: Vec<String>) -> Reply {
        Reply {
            req: Req::FileList,
            generation: 0,
            checkout_key: None,
            result: Ok(ReplyData::FileList(paths, Vec::new(), false)),
        }
    }

    /// The reported staleness: `quick_open::poll` only compares the path
    /// count and checkout key, so a FileList refresh that swaps one path
    /// for another at the SAME count leaves an open palette offering a
    /// removed file and hiding the new one. The reply itself must refresh.
    #[test]
    fn file_list_reply_refreshes_open_palette_on_same_count_swap() {
        let mut s = scene();
        s.editor.files.paths = vec!["src/a.rs".into(), "src/b.rs".into()];
        crate::editor::quick_open::open(&mut s);
        assert_eq!(
            s.editor.quick_open.matches,
            vec!["src/a.rs", "src/b.rs"],
            "palette built from the pre-reply cache"
        );

        s.editor
            .apply_reply(file_list_reply(vec!["src/a.rs".into(), "src/c.rs".into()]));

        assert_eq!(s.editor.files.paths, vec!["src/a.rs", "src/c.rs"]);
        assert_eq!(
            s.editor.quick_open.matches,
            vec!["src/a.rs", "src/c.rs"],
            "open palette must drop the removed path and show the new one"
        );
    }

    /// The refresh is gated on the palette being open: a closed palette's
    /// stale leftovers are rebuilt by `open` anyway, so the reply must not
    /// pay a rescore over the whole path cache for nothing.
    #[test]
    fn file_list_reply_skips_recompute_while_palette_closed() {
        let mut s = scene();
        s.editor.files.paths = vec!["src/a.rs".into()];
        s.editor.quick_open.matches = vec!["stale".into()];
        s.editor.quick_open.matched_len = 99;

        s.editor
            .apply_reply(file_list_reply(vec!["src/a.rs".into(), "src/c.rs".into()]));

        assert_eq!(s.editor.files.paths, vec!["src/a.rs", "src/c.rs"]);
        assert_eq!(
            s.editor.quick_open.matches,
            vec!["stale"],
            "closed palette keeps its leftovers — open() rebuilds them"
        );
        assert_eq!(s.editor.quick_open.matched_len, 99);
    }

    // -- editor tabs: rename / trash / create / activation -------------------

    fn doc_file(path: &str, text: &str) -> app_core::git_view::GitViewFile {
        app_core::git_view::GitViewFile {
            path: path.into(),
            kind: "text",
            text: Some(text.into()),
            truncated: false,
            size: text.len() as u64,
        }
    }

    fn open_tab(s: &mut State, path: &str, text: &str) {
        s.editor
            .install_doc(path.to_string(), doc_file(path, text), None);
    }

    #[test]
    fn activating_a_parked_tab_brings_its_state_along() {
        let mut s = scene();
        open_tab(&mut s, "a.txt", "orig");
        {
            let d = s.editor.doc.as_mut().unwrap();
            d.code.edit.text = "edited".into(); // dirty
            d.code.edit.set_selection(1, 2);
            d.reveal_line = Some(7);
            d.markdown_preview = true;
            d.save_error = Some("kept".into());
            d.code.line_changes = vec![app_core::git_view::GitViewLineChange {
                start: 1,
                count: 2,
                kind: "added",
            }];
            d.code.blame_error = Some("kept".into());
        }
        open_tab(&mut s, "b.txt", "two"); // a parks
        s.editor.activate_tab("a.txt");
        let d = s.editor.doc.as_ref().unwrap();
        assert_eq!(d.code.edit.text, "edited");
        assert_eq!(d.code.edit.range(), (1, 2), "the caret survived");
        assert!(d.dirty());
        assert_eq!(d.reveal_line, Some(7));
        assert!(d.markdown_preview);
        assert_eq!(d.save_error.as_deref(), Some("kept"));
        assert_eq!(d.code.line_changes.len(), 1);
        assert_eq!(d.code.blame_error.as_deref(), Some("kept"));
        // …while the active-doc pipelines re-arm for it.
        assert!(d.highlight_dirty_at.is_some());
        assert!(!d.highlight_inflight);
    }

    #[test]
    fn a_rename_reply_closes_inactive_clean_tabs_and_reopens_the_active_one() {
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_tab(&mut s, "d/a.txt", "a");
        open_tab(&mut s, "other.txt", "o");
        open_tab(&mut s, "d/c.txt", "c"); // active, under the renamed dir
        s.editor.doc_load = Some((7, "d/new.txt".into()));
        s.editor.apply_reply(reply(
            Req::RenamePath {
                path: "d".into(),
                new_name: "e".into(),
            },
            Ok(ReplyData::Renamed("e".into())),
        ));
        // Inactive clean tabs under d/ close; the active one reloads at
        // its new path.
        assert!(!s.editor.tabs.is_open("d/a.txt"));
        assert!(!s.editor.tabs.is_open("d/c.txt"));
        assert!(s.editor.tabs.is_open("other.txt"), "outside tabs stay");
        assert!(s.editor.doc.is_none(), "the active tab waits on its reload");
        assert_eq!(
            s.editor.doc_load.as_ref().map(|(_, p)| p.as_str()),
            Some("e/c.txt"),
            "the reload — not the stale d/ install — is armed"
        );
        assert!(
            jobs.try_iter()
                .any(|j| matches!(&j.req, Req::File { path, .. } if path == "e/c.txt"))
        );
    }

    #[test]
    fn a_rename_reply_keeps_a_dirty_tab_under_it_with_a_notice() {
        let mut s = scene();
        let (backend, _jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_tab(&mut s, "d/dirty.txt", "d");
        open_tab(&mut s, "other.txt", "o"); // active, outside the rename
        s.editor
            .tabs
            .parked
            .get_mut("d/dirty.txt")
            .unwrap()
            .code
            .edit
            .insert("x");
        s.editor.apply_reply(reply(
            Req::RenamePath {
                path: "d".into(),
                new_name: "e".into(),
            },
            Ok(ReplyData::Renamed("e".into())),
        ));
        assert!(s.editor.tabs.is_open("d/dirty.txt"), "the draft is kept");
        assert!(
            s.editor
                .notice
                .as_ref()
                .is_some_and(|n| { n.text.contains("d/dirty.txt was renamed to e/dirty.txt") })
        );
    }

    #[test]
    fn a_trash_reply_on_a_parked_tab_drops_it_and_requests_nothing() {
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_tab(&mut s, "t/doomed.txt", "d");
        open_tab(&mut s, "stay.txt", "s"); // active
        while jobs.try_recv().is_ok() {} // drain the opens' requests
        trash(&mut s, "t");
        assert!(!s.editor.tabs.is_open("t/doomed.txt"));
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "stay.txt");
        let reqs: Vec<_> = jobs.try_iter().collect();
        assert!(
            !reqs.iter().any(|j| matches!(
                j.req,
                Req::CheckFile { .. } | Req::Blame { .. } | Req::LineChanges { .. }
            )),
            "a parked close re-requests no doc data: {reqs:?}"
        );
        assert!(
            reqs.iter().any(|j| matches!(j.req, Req::FileList))
                && reqs.iter().any(|j| matches!(j.req, Req::Changes)),
            "the tree and Changes still re-read"
        );
    }

    #[test]
    fn a_trash_reply_on_the_active_tab_activates_the_neighbour() {
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_tab(&mut s, "t/doomed.txt", "d");
        open_tab(&mut s, "stay.txt", "s");
        s.editor.activate_tab("t/doomed.txt");
        while jobs.try_recv().is_ok() {}
        s.editor.autorefresh.check_pending = false; // the probe's reply landed
        trash(&mut s, "t");
        assert!(!s.editor.tabs.is_open("t/doomed.txt"));
        assert_eq!(
            s.editor.doc.as_ref().unwrap().path,
            "stay.txt",
            "the neighbour activates"
        );
        let reqs: Vec<_> = jobs.try_iter().collect();
        assert!(
            reqs.iter().any(|j| matches!(j.req, Req::CheckFile { .. })),
            "the new active doc is probed on disk: {reqs:?}"
        );
        assert!(
            reqs.iter()
                .any(|j| matches!(j.req, Req::Blame { .. } | Req::LineChanges { .. })),
            "its active-doc data re-requests: {reqs:?}"
        );
    }

    #[test]
    fn a_dirty_tab_under_the_trash_is_kept() {
        let mut s = scene();
        let (backend, _jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_tab(&mut s, "t/dirty.txt", "d");
        s.editor.doc.as_mut().unwrap().code.edit.text = "draft".into();
        open_tab(&mut s, "stay.txt", "s");
        trash(&mut s, "t");
        assert!(s.editor.tabs.is_open("t/dirty.txt"), "the draft is kept");
        assert!(s.editor.notice.is_some(), "with a notice");
    }

    #[test]
    fn a_created_file_opens_as_a_new_tab_without_dropping_the_draft() {
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_tab(&mut s, "draft.txt", "orig");
        s.editor.doc.as_mut().unwrap().code.edit.text = "edited".into();
        s.editor.apply_reply(reply(
            Req::CreateEntry {
                dir: "".into(),
                name: "made.txt".into(),
                folder: false,
            },
            Ok(ReplyData::Created("made.txt".into())),
        ));
        // The dirty doc is never dropped for the load — it stays active
        // until the new file's reply parks it.
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "draft.txt");
        let read = jobs
            .try_iter()
            .find(|j| matches!(&j.req, Req::File { path, .. } if path == "made.txt"))
            .expect("the created file is loaded");
        s.editor.apply_reply(reply(
            read.req.clone(),
            Ok(ReplyData::File(doc_file("made.txt", ""))),
        ));
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "made.txt");
        assert_eq!(s.editor.tabs.order, vec!["draft.txt", "made.txt"]);
        assert!(
            s.editor.tabs.parked.get("draft.txt").unwrap().dirty(),
            "the draft parks intact"
        );
    }
}
