# bedtime-notes

A Notes panel: personal plain-text notes for a workspace. On wide panels the
note list sits beside the editor (and can be collapsed); on narrow panels it
switches automatically to a single-pane drill-down between the full-width list
and the active note. Notes can be pinned, filtered, renamed, duplicated and
deleted from either the list or the editor's actions menu.

Notes are kept in the workspace's store (`notes.ron`), not as files in the
workspace's folder, so they never show up in the project or its repository.

```rust,ignore
app.add_plugins(NotesPlugin);
```
