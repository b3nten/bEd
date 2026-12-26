# Working on bEd

bEd is the editor; **bedtime** is the reusable Bevy/egui framework it runs on. For a feature change, start in the owning crate under `bedtime/crates/`. For a decision about how features work together in this editor, start in `bed/`.

## Commands from the repository root

The supported desktop target is Apple silicon macOS with current stable Rust. Git uses the installed `git` executable. Language servers are separate programs on `PATH` or configured in the Language Servers panel.

| Task | Command |
| --- | --- |
| Check the editor with cached dependencies | `cargo check --offline --locked -p bed` |
| Build the release binary | `cargo build --locked --release -p bed --bin bed` |
| Launch in a folder (omit `-- /path/to/project` for normal startup) | `cargo run --locked --release -p bed -- /path/to/project` |
| Time systems in the Schedules panel | `cargo run -p bed --features profile` |
| Run the minimal app or widget playground | `cargo run -p hello` or `cargo run -p bedui` |
| Test one subsystem | `cargo test -p bedtime-code --all-features` or `cargo test -p bedtime-workbench --all-features actions::` |
| Test the workspace with default features | `cargo test --workspace` |
| Run a UI scenario | `python3 tools/bed.py run tests/automation/editor.py` |
| Package the app and ZIP in `target/dist/` | `bash tools/package-macos.sh` |

- The root `default-members` is **only `bed`**. Testing it does not run the plugin crates' tests. `.cargo/config.toml` defines `cargo bed-test` (bed with automation), `cargo bedtime-test` (workspace except bed, including the example apps, all features), and `cargo test-full` (whole workspace, all features). All three use `--locked`; none runs the Python scenarios.
- Packaging needs Xcode command line tools and Python 3. `--skip-build` reuses `target/release/bed`; `--install` also replaces the installed app in `/Applications`. The script collects notices, checks linked libraries and signs the bundle.

## Where changes belong

- `src/bed/main.rs` is deliberately thin. `handle_shell_command()` must run before creating the app: terminal commands such as `+open` reinvoke this binary. The app supplies Bevy defaults and low latency; `bed/lib.rs` composes `BedPlugins`. In `bed/workbench.rs`, `AppPlugins::new("bEd").without_bevy_plugins()` avoids installing Bevy twice. Keep `LanguageServersPanelPlugin` **before** `CodePlugin`: the source notes that reversing them breaks file opening. Plugin order also determines menu and global status item order.
- `bed/` owns the window, titlebar tools, themes, visuals, initial layout and integration policy. For example, `bed/search.rs` seeds Find in Files from the editor selection; `bedtime-search` owns search itself. `bed/workspace.rs` seeds slot 1 only when there's no saved default. Numbered layouts and workspace switching live in `bedtime-workbench`.
- `bedtime-ui` owns widgets, drawing, layout entities and chrome without depending on workbench. `bedtime-workbench` adds actions, menus, settings, status, background work and session management. Documents and workspaces are opt-in. `src/hello/main.rs` is a working panel, setting, status item and restore example with **neither** tier. Widget stories live in `bedtime-ui/src/stories.rs`, not the `bedui` binary.
- **Compiling a feature does not install a plugin.** For a new plugin crate, trace the root `Cargo.toml` workspace members and dependencies, the optional dependency and feature in `bedtime/crates/bedtime/Cargo.toml`, the gated re-export in its `src/lib.rs`, then the root package's `bedtime` features and `BedPlugins`. Follow `bedtime-file-explorer` → `file_explorer` → `bedtime::file_explorer`. The facade deliberately disables workbench defaults so small apps don't acquire documents just by enabling workbench.
- The root `[patch.crates-io]` selects local `egui`, `bevy_render`, `arboard` and `rio-vt`. Read the corresponding `vendor/<crate>/BED_PATCHES.md` before changing versions or diagnosing behavior against upstream.

For cross-crate flows, [docs/README.md](docs/README.md) indexes editable `.diagram` files. [docs/concerns.md](docs/concerns.md) records decisions and where code moved; its inventory also includes earlier proposals. Individual crate READMEs and [workbench guides](bedtime/crates/bedtime-workbench/docs/) cover narrower APIs.

## Panels, drawing and input

- Import `BedtimeWorldExt` for `world.bedtime()` reads and `world.bedtime_mut()` changes. The layout graph is ECS state: `Layout` contains areas via `InLayout`, areas contain panel tabs via `InArea`. Use `layouts_mut()` and placement operations rather than editing membership or keeping a second geometry model.
- For a panel opened by name, implement `Panel` and `ShowPanel` with a stable `<panel>.show` key. `app.add_panel::<P>()` registers the type, `Show<P>` action and View menu item. It opens a **new** panel each time; `add_panel_opened_by` supplies a custom handler. Document viewers use a different registration path below.
- With `draw::with_system`, the draw system reads the world (`PanelUi`, `Res`, shared queries). Queue changes with `draw::update`, `draw::queue` or `Commands`, not `ResMut` or mutable queries. `draw::with_view` lends mutable view-local state. Use the UI toolkit's `Space`, `Size` and themed widgets so sizing follows zoom. Labels, including icon-only button names, are visible to automation and screen readers.
- Actions have stable dotted keys distinct from labels. Key overrides are settings named `keys.<KEY>`; `Primary` is Cmd on macOS, Ctrl elsewhere. In `PreUpdate`, the focused panel can claim its own actions **before** drawing. After widgets consume input and layout edits apply, the remaining shortcuts go through `ActionRequests` and dispatch. An unavailable entity handler still blocks global fallback. For shortcut bugs, check `bedtime-workbench/src/actions/ui.rs` and `src/lifecycle.rs` in that crate, not just the keymap.

## Documents and viewers

- `bedtime-document` owns models, sources and reversible transactions without Bevy. `bedtime-filesystem` supplies file sources and watching. Workbench `src/documents.rs` owns the shared document entity, history and saves. Panels hold `DocumentReference`; selection and scroll belong to each view. Use `edit_document` with the revision the view saw. Text positions are UTF-8 byte offsets; `TextBuffer` is a rope. A save writes a snapshot, so concurrent edits stay dirty. External changes are undoable on clean documents and conflicts on dirty ones.
- Workbench `src/formats.rs` chooses the closest matching format by conformance, then the explicit default, then registration order. `src/opening.rs` normally reuses the same viewer of the same document in the current layout. Consume and remove `Reveal` once loaded. See `bedtime-markdown/src/lib.rs` for `register_type`, `register_format`, `register_viewer::<Model, Panel>(...).formats(...)` and keeping the editor as default while offering a preview.
- `bedtime-code` connects editors, Structure, TODOs and LSP to documents. `bedtime-syntax` runs tree-sitter analysis off-thread by revision. `bedtime-grammars` builds bundled compressed C parsers into Cargo's `OUT_DIR`; normal builds don't generate or download grammars.

## Workspace lifetime and saved state

- Switching folders **reuses the Bevy World**. Initialize folder state in `OnWorkspaceOpen`, not `Startup`. It runs after restore at startup and after each switch. Use `Root` for the working directory. Mark workspace entities `InWorkspace` (automatic for layouts, areas and panels). Drop per-folder resources in `OnWorkspaceClose`, which does **not** run on quit.
- `ManagedWork` tasks return results without accessing the World. Honor cooperative cancellation. A switch stops tasks with no owner as well as those owned by workspace entities. `OnWorkspaceClosing` runs after the switch becomes irrevocable but before cancellation; see `bed/terminal.rs` for carrying live sessions across a switch. Keep `close_when_requested: false` so exit gates can settle unsaved work.
- Config lookup is `BED_CONFIG_DIR`, then `$XDG_CONFIG_HOME/bed`, then `~/.config/bed`. `GlobalStore` uses `global/`; `WorkbenchStore` uses `workspaces/<hash>/` per folder or `session/` without workspaces. The workspace lock prevents concurrent saves. Settings load before `world.ron`. Reflected `Persist` components belong to the snapshot; saved entity references need `#[entities]` and saved targets. Separate serde resources use `Persisted` with a stable entry key. An unreadable entry is protected from overwrite.
- Declare typed settings with `settings!` and register them in the owning plugin. A quoted section supplies the Settings UI. `bed/settings.rs` sets section order and bEd defaults, not individual rows. Workspace overrides global, then defaults apply. Setting the inherited value removes the override. Use `get` for the effective value and `get_at` for the layer being edited. Unknown keys survive in `settings.ron` as raw RON.

## Testing changes

- For headless Bevy tests, use `AppCorePlugins` for services or `WorkbenchCorePlugins` for services plus documents. See `bedtime-workbench/src/documents/tests.rs` for `MemorySource` and bounded `app.update()` polling, and `bedtime-ui/tests/widgets.rs` for bare egui passes. Shared viewer assets are in `tests/fixtures/`.
- `python3 tools/bed.py run` runs all top-level `tests/automation/*.py` scripts, or accepts multiple files/directories. Arguments after `run` are paths, even `--help`; use `python3 tools/bed.py` for usage. The `test-native` alias references a script absent from this checkout.
- The runner builds with `automation`, sets `PYTHONPATH=tools`, and launches each script separately. `Bed` expects `target/debug/<app>`, opens a real unfocused window, sets `BEDTIME_AUTOMATION_PORT` and isolates config by default. Logs and screenshots go to `target/automation/`. Supplying `config=` retains state across launches and skips automatic settings seeding.
- Follow `tests/automation/editor.py` for temporary workspaces and bounded waits on observable changes, `hello.py` for restart tests, and `workspace_switch.py` for switches. Prefer widget labels, `bed.invoke` and reflected state over adding feature-specific remote methods to `bedtime-automation`.
