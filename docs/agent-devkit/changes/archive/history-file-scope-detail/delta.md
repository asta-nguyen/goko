# Delta

Merged into docs/llm/: 2026-12-09

Approved: 2026-12-09 — file-scoped History limits the commit detail to the scoped file, with an All files toggle for the whole commit

## MODIFIED Requirements

### RNE-history

Previously: selecting a commit in file-scoped History kept the full commit patch and only scrolled it to the scoped file.

Baseline:

````md
### RNE-history

The system SHALL show History as a branch-filtered, paged commit table with a lane graph, a synthetic uncommitted-changes row, a filter that dims non-matching rows while keeping the whole graph, match navigation, Jump to HEAD, a commit detail pane with parents and patch, and a resizable layout persisted through the shared settings store. Entering the section, pressing Refresh or Retry, and entering the focused Editor or regaining window focus while History shows all re-read page one under the current branch filter and the branch list, keeping the cached rows and selection visible until the reply lands; a failed reload keeps those rows behind a stale notice, and an initially empty repository offers the same Refresh. A successful push refreshes History while it shows and otherwise invalidates the cached snapshot so the next entry reloads it. Each row's ref pills sit ahead of the subject and run to 240 points before middle ellipsis, a merge commit's subject and author read muted, and a local branch and a remote-tracking ref of the same name on one commit share one pill (`main | origin`). Hovering a pill shows its full branch name with a click-to-copy hint, and pressing or activating it copies the full display name — the short local name, or `origin/name` for a standalone remote — with the shared Copied to clipboard notice; tags and the HEAD decoration are not copyable.

History also offers file-scoped history from a file's Files-tree row menu and from the editor footer for the open file: it narrows to that checkout-relative path under one tip — the selected branch, or HEAD while the branch filter is All branches — shows a `File: <path> · <tip>` chip whose clear action restores repository history, lists that file's rename-following commits in 100-commit pages, and draws one dot per row instead of lanes because the result set omits commits from other paths. The toolbar and scope chip stay mounted for every Git checkout, including loading, error and zero-result states; a file with no committed history reads "No history for this file" while an empty repository reads "No commits yet", and both keep Clear and Retry reachable. A scoped uncommitted row appears when that path has staged, unstaged, untracked or conflicted changes even before HEAD loads, and its detail lists only that path's entries. Selecting a commit keeps the full commit detail and scrolls the patch to the scoped file when the accepted patch contains it. File history is unavailable for folder projects and submodule gitlinks.

A reply applies only to the active checkout, branch and file scope, and an appended page drops ids already listed, so a stale scope or a moved tip cannot splice or duplicate rows. Clearing or changing a scope resets the selection, scroll, menus and pending jumps; a same-scope refresh keeps the cached rows. Opening a commit from the inline blame annotation clears the file scope and selects All branches before paging to it. Each row's author cell and the detail author line show a 20-point initials avatar with a colour derived from the author name while the Author column is at least 150 points wide; the Date cell's tooltip carries the absolute local time while the cell keeps the relative time; tag pills carry a tag marker and the branch picker marks the current branch; a first load shows skeleton rows in the results body and never over cached rows during a refresh.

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

#### Scenario: File scope from a file

- GIVEN a Git checkout whose file has committed history
- WHEN the user picks Show History on its Files row or presses History in the editor footer
- THEN History shows `File: <path> · <tip>` under the selected branch (HEAD while All branches), lists only that file's rename-following commits in 100-commit pages, draws one dot per row, and the clear action restores repository history

#### Scenario: Scoped empty state

- GIVEN a file scope matches no commits
- WHEN the read lands
- THEN the toolbar and `File` chip stay mounted, the body reads "No history for this file", and Clear restores the repository graph; an empty repository still reads "No commits yet"

#### Scenario: Scoped uncommitted row

- GIVEN a file scope whose path has staged, unstaged, untracked or conflicted changes
- WHEN History opens in that scope
- THEN a standalone uncommitted row shows even without a loaded HEAD, its detail lists only that path, and another path's changes do not show

#### Scenario: Stale scope and page overlap

- GIVEN a file-scope read is in flight
- WHEN the user clears the scope or another page arrives after the tip moved
- THEN the old reply does not replace the new list and an appended page drops ids already shown

#### Scenario: Blame jump leaves a file scope

- GIVEN History is scoped to a file
- WHEN the user presses a blame annotation
- THEN the scope clears to All branches before paging, so the blamed commit is reachable

#### Scenario: History polish

- GIVEN History lists commits at a normal window width
- WHEN rows and the detail render
- THEN the Author cell shows a 20-point initials avatar while the column is at least 150 points wide, the Date tooltip carries the absolute local time, tag pills carry a tag marker, the branch picker marks the current branch, and a first load shows skeleton rows only in the results body

Evidence: `apps/rune/src/editor/history.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/editor/autorefresh.rs`, `apps/rune/src/editor/history_graph.rs`, `apps/rune/src/editor/history_layout.rs`, `apps/rune/src/editor/commit_detail.rs`, `apps/rune/src/editor/patch.rs`, `apps/rune/src/editor/files.rs`, `apps/rune/src/editor/code.rs`, `apps/rune/src/editor/keyboard.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/blame.rs`, `crates/app-core/src/git_view.rs`
````

Replacement:

````md
### RNE-history

The system SHALL show History as a branch-filtered, paged commit table with a lane graph, a synthetic uncommitted-changes row, a filter that dims non-matching rows while keeping the whole graph, match navigation, Jump to HEAD, a commit detail pane with parents and patch, and a resizable layout persisted through the shared settings store. Entering the section, pressing Refresh or Retry, and entering the focused Editor or regaining window focus while History shows all re-read page one under the current branch filter and the branch list, keeping the cached rows and selection visible until the reply lands; a failed reload keeps those rows behind a stale notice, and an initially empty repository offers the same Refresh. A successful push refreshes History while it shows and otherwise invalidates the cached snapshot so the next entry reloads it. Each row's ref pills sit ahead of the subject and run to 240 points before middle ellipsis, a merge commit's subject and author read muted, and a local branch and a remote-tracking ref of the same name on one commit share one pill (`main | origin`). Hovering a pill shows its full branch name with a click-to-copy hint, and pressing or activating it copies the full display name — the short local name, or `origin/name` for a standalone remote — with the shared Copied to clipboard notice; tags and the HEAD decoration are not copyable.

History also offers file-scoped history from a file's Files-tree row menu and from the editor footer for the open file: it narrows to that checkout-relative path under one tip — the selected branch, or HEAD while the branch filter is All branches — shows a `File: <path> · <tip>` chip whose clear action restores repository history, lists that file's rename-following commits in 100-commit pages, and draws one dot per row instead of lanes because the result set omits commits from other paths. The toolbar and scope chip stay mounted for every Git checkout, including loading, error and zero-result states; a file with no committed history reads "No history for this file" while an empty repository reads "No commits yet", and both keep Clear and Retry reachable. A scoped uncommitted row appears when that path has staged, unstaged, untracked or conflicted changes even before HEAD loads, and its detail lists only that path's entries. Selecting a commit limits the detail's changed files and patch to the scoped file, and an All files action in the chip swaps to the whole commit detail, scrolling its patch to that file when present. File history is unavailable for folder projects and submodule gitlinks.

A reply applies only to the active checkout, branch and file scope, and an appended page drops ids already listed, so a stale scope or a moved tip cannot splice or duplicate rows. Clearing or changing a scope resets the selection, scroll, the All files toggle, menus and pending jumps; a same-scope refresh keeps the cached rows. Opening a commit from the inline blame annotation clears the file scope and selects All branches before paging to it. Each row's author cell and the detail author line show a 20-point initials avatar with a colour derived from the author name while the Author column is at least 150 points wide; the Date cell's tooltip carries the absolute local time while the cell keeps the relative time; tag pills carry a tag marker and the branch picker marks the current branch; a first load shows skeleton rows in the results body and never over cached rows during a refresh.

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

#### Scenario: File scope from a file

- GIVEN a Git checkout whose file has committed history
- WHEN the user picks Show History on its Files row or presses History in the editor footer
- THEN History shows `File: <path> · <tip>` under the selected branch (HEAD while All branches), lists only that file's rename-following commits in 100-commit pages, draws one dot per row, and the clear action restores repository history

#### Scenario: Scoped empty state

- GIVEN a file scope matches no commits
- WHEN the read lands
- THEN the toolbar and `File` chip stay mounted, the body reads "No history for this file", and Clear restores the repository graph; an empty repository still reads "No commits yet"

#### Scenario: Scoped uncommitted row

- GIVEN a file scope whose path has staged, unstaged, untracked or conflicted changes
- WHEN History opens in that scope
- THEN a standalone uncommitted row shows even without a loaded HEAD, its detail lists only that path, and another path's changes do not show

#### Scenario: Scoped commit detail

- GIVEN History is scoped to a file and a commit is selected
- WHEN the commit detail lands
- THEN the changed files and patch show only that file's entry, and the chip's All files action shows the whole commit and scrolls its patch to that file when present

#### Scenario: Stale scope and page overlap

- GIVEN a file-scope read is in flight
- WHEN the user clears the scope or another page arrives after the tip moved
- THEN the old reply does not replace the new list and an appended page drops ids already shown

#### Scenario: Blame jump leaves a file scope

- GIVEN History is scoped to a file
- WHEN the user presses a blame annotation
- THEN the scope clears to All branches before paging, so the blamed commit is reachable

#### Scenario: History polish

- GIVEN History lists commits at a normal window width
- WHEN rows and the detail render
- THEN the Author cell shows a 20-point initials avatar while the column is at least 150 points wide, the Date tooltip carries the absolute local time, tag pills carry a tag marker, the branch picker marks the current branch, and a first load shows skeleton rows only in the results body

Evidence: `apps/rune/src/editor/history.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/editor/autorefresh.rs`, `apps/rune/src/editor/history_graph.rs`, `apps/rune/src/editor/history_layout.rs`, `apps/rune/src/editor/commit_detail.rs`, `apps/rune/src/editor/patch.rs`, `apps/rune/src/editor/files.rs`, `apps/rune/src/editor/code.rs`, `apps/rune/src/editor/keyboard.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/blame.rs`, `crates/app-core/src/git_view.rs`
````
