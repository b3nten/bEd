# bedtime-git

Typed operations through the installed `git` executable. The default
`workbench` feature adds Git, History and diff panels.

```rust,ignore
app.add_plugins(GitPlugin)
   .insert_resource(GitHost { open_folder: Some(..), open_terminal: Some(..) });
world.spawn((GitPanel::default(), InArea(area)));
```

## Operations

GUI-free: call `execute` on a worker, or use the cancellable `Job`. Workers
with their own cancellation source can use `execute_with_cancel` and a
`Cancel` implementation directly. Git owns
index locks, hooks, signing, configuration and commit identity.
`Operation::Commit` takes a message and `CommitMode`: `Commit` creates an
ordinary commit, `Amend` replaces HEAD using the current index, and `Signoff`
adds Git's `Signed-off-by` trailer. Amend can change only the message when
nothing is staged; it never stages working changes implicitly. Amend with an
empty message keeps the last commit's; the other modes reject empty messages.
All reject unresolved conflicts and keep the normal Git hooks.
Hunk operations (`StageHunk`, `UnstageHunk`, `DiscardHunk`) carry the diff's
snapshot and are refused if the file changed since.

File selections are checked against fresh status and sent as one list of
literal, NUL-separated paths on stdin. Staging skips index-only changes;
unstaging a rename resets both names. Staging everything leaves conflicted
files alone; a resolution is staged by
name, and refused only while it still has an opening and a closing conflict
marker. `Pull` pulls as Git is configured to; `PullRebase` and `PullMerge`
say how, for when the branch and its upstream have both moved.

With `workbench`, Git and its hooks use the cached login shell `PATH` so
programs available in a terminal can also be found when launched from the
Dock. Without it, Git inherits the calling process's `PATH`.
Git runs without a terminal (its own session), so it, ssh and gpg fail at
once rather than wait for an answer nobody can give; graphical helpers
(a credential helper, an askpass, pinentry) still work. An operation waits
for another of this app's on the same repository (15 s). Index edits retry
for about 3 s if Git can't acquire the index lock. Commits and pushes are
never automatically replayed. `Error::message` identifies a failed command,
its exit status and, for common failures, what to do next. `output` retains
the last 256 KiB of diagnostics, with a notice when truncated. A filename
that isn't UTF-8 is counted but not listed. The panel warns about hidden
changes and refuses to commit or continue with hidden staged paths.

## The Git panel

One `GitSession` (a resource, made when a Git or diff panel exists, over the
workbench's `Root`) owns the repository's state: it scans the status on a
worker (every 2 s while a panel shows, 10 s otherwise, and after each
operation) and runs one operation at a time. What's asked for meanwhile
waits its turn (files ticked one after another are staged together) and is
dropped if the operation before it fails or is cancelled. Commit and Continue
require an idle session. They recheck `Status::index_snapshot` under the
app's repository lock: HEAD, branch, operation, merge parents, and staged
paths, modes and blob IDs must match. Worktree-only edits don't block a
commit. This is a preflight check, not a lock against other Git clients.

- **Header:** the branch (a menu to switch branches or create one), view
  options (list or tree; grouped by tracked/untracked, staged/unstaged, or
  not), fetch, pull, push and refresh. Ahead/behind counts, a merge or rebase
  in progress (Continue, Abort…), errors (with Open Git terminal, and the
  next step where there is one: Pull with rebase or merge, Pull before a
  rejected push, Retry) and Git's output show under it. Copy error includes
  both the summary and captured output, even for long logs where the panel
  previews only the end. A failed status scan's error goes away with the
  next good one. Continue can finish a merge even if its tree matches HEAD.
- **Changes:** each file and folder has a chip before it that stages it:
  a file's holds its status letter, outlined, tinted when partly staged, or
  filled (a folder's or group's is ticked, or dashed). The other
  `StagingStyle`, Commit lanes, lists changes and staged files apart (side
  by side from 420 px, else stacked), moved across with arrows; it sets the
  grouping aside. Clicking a file shows its diff (a preview);
  double-clicking keeps it. Right-click: the unstaged or staged diff, Open
  File, stage, unstage, Discard file changes… or Delete untracked file…
  (confirmed); for conflicts,
  use the current or incoming file, delete it, or stage the resolution.
- **Commit:** a message (kept with the panel), and Commit Staged, Amend or
  Commit with Signoff. Amend with no message keeps the last commit's.
- **Before an operation** that reads or writes working files (not creating
  a branch, which keeps them), open documents of those files are saved (or must be: unsaved edits block a discard);
  editors reload what Git changed.
- `GitHost` (the app's): opening the repository's root as the workspace
  (when the workspace is a folder inside it, changes are read-only), and a
  terminal there. Without them those buttons don't show.

## Diff panels

`DiffPanel` is an editor (bedtime-code's, required by the panel and drawn by it:
`draw_editor`) with one file's changes inline: old lines between the new, old
and new line numbers, and above each change Stage (or Unstage) and Discard…
(asked about first; only with the file saved). The working changes are shown
over the file itself, so it can be edited right there and the comparison
follows the edits; the staged changes over a read-only copy of what's staged.
Changes/Staged switch sides; the file opens from the bar.

A change is applied exactly (`StageRange`, `UnstageRange`, `DiscardRange`).
Staging saves the file first, then checks (`StageGuard`) that Git's baseline
and the saved file are what the change was chosen in before applying it.
Visible comparisons check status and file metadata after each scan. An
explicit refresh, a mutation, or a periodic full check bypasses the cache;
hidden tabs catch up when shown. A new diff goes beside
editors or diffs, else in the largest area without the Git panel or a file
tree, else in a split of the Git panel's area.

## The History panel

`HistoryPanel` (`Show<HistoryPanel>`, "Git History" in the View menu) lists the
commits reachable from HEAD, newest first, 400 at a time as it's scrolled,
with the lines of history drawn before them (`history::graph`). A row holds
the names on the commit (the current branch, branches, remotes, tags), its
subject and how long ago; from 420 px the author too, from 600 px the hash.
It's read again when the session's status moves: a commit, a switch, a
fetch, a refresh.

Selecting a commit (a click, or Up and Down; Escape or a second click puts
it away) shows its message, author, date and hash (click to copy), and the
files it changed against its first parent, with lines added and removed:
beside the list from 640 px, else under it. Clicking a file opens a
`CommitDiffPanel`: the file as the commit left it, read-only, with what the
commit changed inline (a preview; double-clicking keeps it).

`history::{log, detail, file_at}` are the GUI-free reads behind it. In a
subfolder workspace, history only lists commits affecting that folder and
shows its side of cross-boundary renames. File paths remain relative to
the repository; historical reads outside the workspace are refused.

```sh
cargo test -p bedtime-git
python3 tools/bed.py run tests/automation/git.py tests/automation/git_history.py
```
