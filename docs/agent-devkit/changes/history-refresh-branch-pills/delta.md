# Delta

Merged into docs/llm/: 2026-12-02

Approved: 2026-12-02 — History reloads page one on entry, Refresh/Retry, focus gain and push; branch pills run to 240pt and copy their full display name.

## MODIFIED Requirements

### RNE-history

Previously: History reloaded only when the checkout changed or no commits were cached, ref pills were capped at 112pt, and pills had no copy action.

Baseline:

````md
### RNE-history

The system SHALL show History as a branch-filtered, paged commit table with a lane graph, a synthetic uncommitted-changes row, a filter that dims non-matching rows while keeping the whole graph, match navigation, Jump to HEAD, a commit detail pane with parents and patch, and a resizable layout persisted through the shared settings store. Each row's ref pills sit ahead of the subject, a merge commit's subject and author read muted, and a local branch and a remote-tracking ref of the same name on one commit share one pill (`main | origin`).

#### Scenario: Pills and merge rows

- GIVEN a commit carries `main`, `origin/main` and a tag, and another is a merge commit
- WHEN History lists them
- THEN the commit shows one `main | origin` pill and the tag pill before its subject, a remote with no local twin keeps its own pill, and the merge commit's subject and author draw muted

#### Scenario: Filter and jump

- GIVEN several commits are loaded
- WHEN the user types a filter and presses Enter
- THEN non-matching rows dim, the graph stays intact, and selection moves to the next match

#### Scenario: Branch scope and paging

- GIVEN the checkout has local and remote branches
- WHEN the user picks a branch or presses load-more
- THEN only that ref's commits list in 100-commit pages and the selection resets on branch change

#### Scenario: Uncommitted row and detail

- GIVEN the checkout has uncommitted changes and HEAD is loaded
- WHEN History opens on All branches
- THEN an "Uncommitted changes" row sits above HEAD offering the Changes section, and selecting any commit shows its detail with parents, files, and patch

#### Scenario: Parents follow children

- GIVEN commits with skewed or equal commit timestamps
- WHEN History loads them
- THEN every parent lists after its children (`git log --topo-order` in the shared backend) so the graph lanes connect

Evidence: `apps/rune/src/editor/history.rs`, `apps/rune/src/editor/history_graph.rs`, `apps/rune/src/editor/history_layout.rs`, `apps/rune/src/editor/commit_detail.rs`, `apps/rune/src/editor/patch.rs`, `crates/app-core/src/git_view.rs`
````

Replacement:

````md
### RNE-history

The system SHALL show History as a branch-filtered, paged commit table with a lane graph, a synthetic uncommitted-changes row, a filter that dims non-matching rows while keeping the whole graph, match navigation, Jump to HEAD, a commit detail pane with parents and patch, and a resizable layout persisted through the shared settings store. Entering the section, pressing Refresh or Retry, and entering the focused Editor or regaining window focus while History shows all re-read page one under the current branch filter and the branch list, keeping the cached rows and selection visible until the reply lands; a failed reload keeps those rows behind a stale notice, and an initially empty repository offers the same Refresh. A successful push refreshes History while it shows and otherwise invalidates the cached snapshot so the next entry reloads it. Each row's ref pills sit ahead of the subject and run to 240 points before middle ellipsis, a merge commit's subject and author read muted, and a local branch and a remote-tracking ref of the same name on one commit share one pill (`main | origin`). Hovering a pill shows its full branch name with a click-to-copy hint, and pressing or activating it copies the full display name — the short local name, or `origin/name` for a standalone remote — with the shared Copied to clipboard notice; tags and the HEAD decoration are not copyable.

#### Scenario: Pills and merge rows

- GIVEN a commit carries `main`, `origin/main` and a tag, and another is a merge commit
- WHEN History lists them
- THEN the commit shows one `main | origin` pill and the tag pill before its subject, a remote with no local twin keeps its own pill, and the merge commit's subject and author draw muted

#### Scenario: Copy a branch pill

- GIVEN a commit carries a fused `main | origin` pill and another a standalone `origin/dev` pill
- WHEN the user hovers a pill and then presses or activates it
- THEN the tooltip shows the full branch name with the copy hint, the fused pill copies `main`, the remote pill copies `origin/dev` without the internal `remotes/` prefix, the shared Copied to clipboard notice shows, and a tag pill offers no copy action

#### Scenario: Refresh page one

- GIVEN History already shows a cached graph and branch filter
- WHEN the section is entered, Refresh or Retry is pressed, or the focused Editor regains focus
- THEN page one and the branch list are re-read under the current filter, the cached rows stay on screen until the reply lands, a failed read keeps them behind a stale notice, and the selected commit stays selected

#### Scenario: Push refreshes History

- GIVEN a push completes successfully
- WHEN History is showing
- THEN its first page and branch list are re-read at once; when another section shows, the cached snapshot is invalidated and the next History entry reloads it

#### Scenario: Filter and jump

- GIVEN several commits are loaded
- WHEN the user types a filter and presses Enter
- THEN non-matching rows dim, the graph stays intact, and selection moves to the next match

#### Scenario: Branch scope and paging

- GIVEN the checkout has local and remote branches
- WHEN the user picks a branch or presses load-more
- THEN only that ref's commits list in 100-commit pages, the selection resets on branch change, and a page read is refused while page one reloads so the list never splices two snapshots

#### Scenario: Uncommitted row and detail

- GIVEN the checkout has uncommitted changes and HEAD is loaded
- WHEN History opens on All branches
- THEN an "Uncommitted changes" row sits above HEAD offering the Changes section, and selecting any commit shows its detail with parents, files, and patch

#### Scenario: Parents follow children

- GIVEN commits with skewed or equal commit timestamps
- WHEN History loads them
- THEN every parent lists after its children (`git log --topo-order` in the shared backend) so the graph lanes connect

Evidence: `apps/rune/src/editor/history.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/editor/autorefresh.rs`, `apps/rune/src/editor/history_graph.rs`, `apps/rune/src/editor/history_layout.rs`, `apps/rune/src/editor/commit_detail.rs`, `apps/rune/src/editor/patch.rs`, `crates/app-core/src/git_view.rs`
````
