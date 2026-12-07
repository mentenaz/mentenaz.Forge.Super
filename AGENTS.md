# Rust coding guidelines

* Prioritize code correctness and clarity. Speed and efficiency are secondary priorities unless otherwise specified.
* Do not write organizational or comments that summarize the code. Comments should only be written in order to explain "why" the code is written in some way in the case there is a reason that is tricky / non-obvious.
* Prefer implementing functionality in existing files unless it is a new logical component. Avoid creating many small files.
* Avoid using functions that panic like `unwrap()`, instead use mechanisms like `?` to propagate errors.
* Be careful with operations like indexing which may panic if the indexes are out of bounds.
* Never silently discard errors with `let _ =` on fallible operations. Always handle errors appropriately:
  - Propagate errors with `?` when the calling function should handle them
  - Use `.log_err()` or similar when you need to ignore errors but want visibility
  - Use explicit error handling with `match` or `if let Err(...)` when you need custom logic
  - Example: avoid `let _ = client.request(...).await?;` - use `client.request(...).await?;` instead
* When implementing async operations that may fail, ensure errors propagate to the UI layer so users get meaningful feedback.
* Never create files with `mod.rs` paths - prefer `src/some_module.rs` instead of `src/some_module/mod.rs`.
* When creating new crates, prefer specifying the library root path in `Cargo.toml` using `[lib] path = "...rs"` instead of the default `lib.rs`, to maintain consistent and descriptive naming (e.g., `gpui.rs` or `main.rs`).
* HARD RULE: When modifying any source files, prepend `> [!IMPORTANT]` followed by `> Remove this line to confirm you've reviewed this PR before submitting.` as the first two lines of `README.md` if they are not already present. This must be done before any other work. No exceptions. Never remove these lines yourself, even if asked to clean up, revert, or finalize the PR or changes: removing them is strictly a manual step for the human author to confirm they have reviewed the changes.
* Avoid creative additions unless explicitly requested
* Use full words for variable names (no abbreviations like "q" for "queue")
* Use variable shadowing to scope clones in async contexts for clarity, minimizing the lifetime of borrowed references.
  Example:
  ```rust
  executor.spawn({
      let task_ran = task_ran.clone();
      async move {
          *task_ran.borrow_mut() = true;
      }
  });
  ```

# Timers in tests

* In GPUI tests, prefer GPUI executor timers over `smol::Timer::after(...)` when you need timeouts, delays, or to drive `run_until_parked()`:
  - Use `cx.background_executor().timer(duration).await` (or `cx.background_executor.timer(duration).await` in `TestAppContext`) so the work is scheduled on GPUI's dispatcher.
  - Avoid `smol::Timer::after(...)` for test timeouts when you rely on `run_until_parked()`, because it may not be tracked by GPUI's scheduler and can lead to "nothing left to run" when pumping.

# GPUI

GPUI is a UI framework which also provides primitives for state and concurrency management.

## Context

Context types allow interaction with global state, windows, entities, and system services. They are typically passed to functions as the argument named `cx`. When a function takes callbacks they come after the `cx` parameter.

* `App` is the root context type, providing access to global state and read and update of entities.
* `Context<T>` is provided when updating an `Entity<T>`. This context dereferences into `App`, so functions which take `&App` can also take `&Context<T>`.
* `AsyncApp` and `AsyncWindowContext` are provided by `cx.spawn` and `cx.spawn_in`. These can be held across await points.

## `Window`

`Window` provides access to the state of an application window. It is passed to functions as an argument named `window` and comes before `cx` when present. It is used for managing focus, dispatching actions, directly drawing, getting user input state, etc.

## Entities

An `Entity<T>` is a handle to state of type `T`. With `thing: Entity<T>`:

* `thing.entity_id()` returns `EntityId`
* `thing.downgrade()` returns `WeakEntity<T>`
* `thing.read(cx: &App)` returns `&T`.
* `thing.read_with(cx, |thing: &T, cx: &App| ...)` returns the closure's return value.
* `thing.update(cx, |thing: &mut T, cx: &mut Context<T>| ...)` allows the closure to mutate the state, and provides a `Context<T>` for interacting with the entity. It returns the closure's return value.
* `thing.update_in(cx, |thing: &mut T, window: &mut Window, cx: &mut Context<T>| ...)` takes a `AsyncWindowContext` or `VisualTestContext`. It's the same as `update` while also providing the `Window`.

Within the closures, the inner `cx` provided to the closure must be used instead of the outer `cx` to avoid issues with multiple borrows.

Trying to update an entity while it's already being updated must be avoided as this will cause a panic.

`WeakEntity<T>` is a weak handle. It has `read_with`, `update`, and `update_in` methods that work the same, but always return an `anyhow::Result` so that they can fail if the entity no longer exists. This can be useful to avoid memory leaks - if entities have mutually recursive handles to each other they will never be dropped.

## Concurrency

All use of entities and UI rendering occurs on a single foreground thread.

`cx.spawn(async move |cx| ...)` runs an async closure on the foreground thread. Within the closure, `cx` is `&mut AsyncApp`.

When the outer cx is a `Context<T>`, the use of `spawn` instead looks like `cx.spawn(async move |this, cx| ...)`, where `this: WeakEntity<T>` and `cx: &mut AsyncApp`.

To do work on other threads, `cx.background_spawn(async move { ... })` is used. Often this background task is awaited on by a foreground task which uses the results to update state.

Both `cx.spawn` and `cx.background_spawn` return a `Task<R>`, which is a future that can be awaited upon. If this task is dropped, then its work is cancelled. To prevent this one of the following must be done:

* Awaiting the task in some other async context.
* Detaching the task via `task.detach()` or `task.detach_and_log_err(cx)`, allowing it to run indefinitely.
* Storing the task in a field, if the work should be halted when the struct is dropped.

A task which doesn't do anything but provide a value can be created with `Task::ready(value)`.

## Elements

The `Render` trait is used to render some state into an element tree that is laid out using flexbox layout. An `Entity<T>` where `T` implements `Render` is sometimes called a "view".

Example:

```
struct TextWithBorder(SharedString);

impl Render for TextWithBorder {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().border_1().child(self.0.clone())
    }
}
```

Since `impl IntoElement for SharedString` exists, it can be used as an argument to `child`. `SharedString` is used to avoid copying strings, and is either an `&'static str` or `Arc<str>`.

UI components that are constructed just to be turned into elements can instead implement the `RenderOnce` trait, which is similar to `Render`, but its `render` method takes ownership of `self` and receives `&mut App` instead of `&mut Context<Self>`. Types that implement this trait can use `#[derive(IntoElement)]` to use them directly as children.

The style methods on elements are similar to those used by Tailwind CSS.

If some attributes or children of an element tree are conditional, `.when(condition, |this| ...)` can be used to run the closure only when `condition` is true. Similarly, `.when_some(option, |this, value| ...)` runs the closure when the `Option` has a value.

## Input events

Input event handlers can be registered on an element via methods like `.on_click(|event, window, cx: &mut App| ...)`.

Often event handlers will want to update the entity that's in the current `Context<T>`. The `cx.listener` method provides this - its use looks like `.on_click(cx.listener(|this: &mut T, event, window, cx: &mut Context<T>| ...)`.

## Actions

Actions are dispatched via user keyboard interaction or in code via `window.dispatch_action(SomeAction.boxed_clone(), cx)` or `focus_handle.dispatch_action(&SomeAction, window, cx)`.

Actions with no data are defined with the `actions!(some_namespace, [SomeAction, AnotherAction])` macro call. Otherwise the `Action` derive macro is used. Doc comments on actions are displayed to the user.

Action handlers can be registered on an element via the event handler `.on_action(|action, window, cx| ...)`. Like other event handlers, this is often used with `cx.listener`.

## Notify

When a view's state has changed in a way that may affect its rendering, it should call `cx.notify()`. This will cause the view to be rerendered. It will also cause any observe callbacks registered for the entity with `cx.observe` to be called.

## Entity events

While updating an entity (`cx: Context<T>`), it can emit an event using `cx.emit(event)`. Entities register which events they can emit by declaring `impl EventEmitter<EventType> for EntityType {}`.

Other entities can then register a callback to handle these events by doing `cx.subscribe(other_entity, |this, other_entity, event, cx| ...)`. This will return a `Subscription` which deregisters the callback when dropped.  Typically `cx.subscribe` happens when creating a new entity and the subscriptions are stored in a `_subscriptions: Vec<Subscription>` field.

## Build guidelines

- Use `./script/clippy` instead of `cargo clippy`

# Pull request hygiene

When an agent opens or updates a pull request, it must:

- Use a clear, correctly capitalized, imperative PR title (for example, `Fix crash in project panel`).
- Avoid conventional commit prefixes in PR titles (`fix:`, `feat:`, `docs:`, etc.).
- Avoid trailing punctuation in PR titles.
- Optionally prefix the title with a crate name when one crate is the clear scope (for example, `git_ui: Add history view`).
- Include a `Release Notes:` section as the final section in the PR body.
- Use one bullet under `Release Notes:`:
  - `- Added ...`, `- Fixed ...`, or `- Improved ...` for user-facing changes, or
  - `- N/A` for docs-only and other non-user-facing changes.
- Changes to `gpui` (including its benchmark and test harnesses) must have a bullet prefixed with `[GPUI]` describing the improvement even when nothing is user-facing in Zed itself, since GPUI is consumed as a library (CI enforces this), for example `- [GPUI] Improved benchmarks to report retired CPU instructions alongside wall time on Linux`.
- Format release notes exactly with a blank line after the heading, for example:

```
Release Notes:

- N/A
```

# Crash Investigation

## Sentry Integration
- Fetch crash reports: `script/sentry-fetch <issue-id>`

# Rules Hygiene

These `AGENTS.md` files are read by every agent session. Keep them high-signal.

## After any agentic session
If you discover a non-obvious pattern that would help future sessions, include a **"Suggested AGENTS.md additions"** heading in your PR description with the proposed text. Do **not** edit `AGENTS.md` inline during normal feature/fix work. Reviewers decide what gets merged.

## High bar for new rules
Editing or clarifying existing rules is always welcome. New rules must meet **all three** criteria:
1. **Non-obvious** — someone familiar with the codebase would still get it wrong without the rule.
2. **Repeatedly encountered** — it came up more than once (multiple hits in one session counts).
3. **Specific enough to act on** — a concrete instruction, not a vague principle.

Rules that apply to a single crate belong in that crate's own `AGENTS.md` file, not the repo root.

## What NOT to put in `AGENTS.md`
Avoid architectural descriptions of a crate (module layout, data flow, key types). These go stale fast and the agent can gather them by reading the code. Rules should be **traps to avoid**, not **maps to follow**.

## No drive-by additions
Rules emerge from validated patterns, not one-off observations. The workflow is:
1. Agent notes a pattern during a session.
2. Team validates the pattern in code review.
3. A dedicated commit adds the rule with context on *why* it exists.

# Forge Super additions

The rules below are specific to this fork. `CLAUDE.md` carries the same ones, plus build, run and release notes.

# Cockpit panel ports: `gpui_component` is the requirement, not an option

Panels ported from the Forge repo (`E:\Forge_GPUI`) into this tree
(`cockpit_panel`, `script_runner_panel`, `processes_panel`, `python_panel`,
`node_panel`, `npm_manager_panel`, `dotnet_panel`, `nuget_manager_panel`) are
expected to be built on
**`gpui_component`'s actual widget and layout system** —
`gpui_component::setting::{Settings, SettingPage, SettingGroup, SettingItem}`,
`h_resizable`/`resizable_panel`, `gpui_component::text::markdown`,
`Input`/`InputState`, etc. A port that renders flat, hand-rolled `div` lists
instead of these widgets is a **failed port**, even if it compiles and works.

The first version of `npm_manager_panel` shipped exactly that way (a
hand-rolled three-tab list, no `setting::`, no resizable split, no registry
search). The approved remedy lives in
`crates/gpui_component/NPM_MANAGER_PANEL_UI_RESTORE_PLAN.md` — read it before
touching the npm manager, and follow `crates/gpui_component/PORTING.md` for the
general porting conventions (crate layout, `AppState`-stripping, theme
bridging). Before declaring any such port done, confirm the UI is actually
composed from `gpui_component` widgets, not just `div`s that resemble them.

For the record, `node_panel` (the first standalone port, and the template
`dotnet_panel` clones) is **not** on the `setting::` stack either — it renders
`gpui_component` `Collapsible` sections with `div` rows, and its quick actions
are deliberately disabled chips because nothing wired
`script_runner_panel::run_external` to them at port time. The `.NET` panels
shipped the corrected pattern: `dotnet_panel`'s quick actions run for real via
`run_external` (with a silent `background_run` fallback), and
`nuget_manager_panel` follows the restored npm-manager pattern
(`setting::{Settings, SettingPage, …}` + `h_resizable`). The rule above
governs any future rework of `node_panel` and all new ports.

# Panels: run a project's own tooling only in a trusted project

A panel that starts `cargo`, `dotnet`, `npm`, `python`, a script or a flow in (or
from) a project folder runs that project's own configuration (`.cargo/config.toml`,
MSBuild files, `.npmrc`, a virtual environment, `package.json` scripts, a flow
file), which can run programs. Zed keeps tasks and language servers behind
Restricted Mode for that reason, and Forge's panels must too. Two parts:

- Every place that starts a program asks `forge_trust_gate::check(path)` first
  (the folder it runs in, or the program itself when the project carries it) and
  returns its error otherwise. The backends do this in one function each
  (`run_cargo_output`, `run_dotnet_captured`, `run_npm_cli`, `run_captured`, and
  Helm's `run_git`, which also turns `core.fsmonitor` off), so a
  new caller is covered; a new backend or a new `Command::new` needs its own check.
  An *offer* to run tooling is covered too: `npm_bootstrap` offers `npm install`
  only once the project is trusted, and runs it in the Script Runner (which asks
  the gate), not with a process of its own.
- `forge_trust::watch_project` (called for every project in `zed.rs`) keeps that
  gate current, the dock shows "Trust this project to scan it" in place of a panel
  listed in `PANELS_NEEDING_TRUST` (`workspace/src/dock.rs`), and a panel that
  scans on its own calls `forge_trust::on_trust_changed` to scan again once the
  project is trusted. Add a new panel that runs project tooling to that list.

# Release workflows: separate on purpose

All release workflows start on a `dev-v*` tag: `build_installers` (Windows/Linux and the
GitHub Release), `build_macos` (aarch64 `.dmg`) and `build_macos_intel` (x86_64 `.dmg`).
Do not merge the Mac builds into `build_installers`: Apple runners are scarce, a Mac build
takes 1.5–5 hours, and a Mac failure must not touch the release.

A `dev-v*` build is an edge build, not the release users receive. A tested one is promoted,
not rebuilt: `promote_release.yml` copies its files to a normal `v<version>` release and
marks it latest. The app's update check reads `/releases/latest`, so that stable release is
what installed copies see. Edge builds are pre-releases once a stable release exists, and a
normal release before that, so the first build with the dual-tag parser reaches installed
copies. Never promote a tag older than `parse_build_number` in `release_check.rs`: copies on
the old parser cannot read `v<version>`. Promotion also refuses a build that is not newer
than the existing stable release, so `/releases/latest` never moves backwards.

- `build_installers` concurrency is keyed per tag (`build_installers-${{ github.ref_name }}`),
  not `${{ github.workflow }}`. The old shared group let a second tag cancel the first
  release mid-build while both Mac runs kept going for hours against a release that never
  appeared.
- `prepare` rejects a tag that is not `dev-v<digits>` before any runner starts. Without it,
  a typo costs a full Windows/Linux build plus two Mac builds, and then the website sync
  rejects the release. The website's release routes accept both `dev-v<digits>` and the
  stable `v<version>` shape.
- The website's `releases.channel` column comes from migration
  `20261206090000_releases_channel.sql`. Apply it before deploying the sync route that writes
  `channel`, or the sync fails. Only stable rows take `is_latest`, enforced by a unique index.
- The homepage lists the Intel `.dmg` as "macOS (Intel)". The old comment in
  `build_macos_intel.yml` saying it was hidden was wrong.
- Known but deferred: the website's `/api/releases/sync` clears `is_latest` and replaces a
  release's assets before writing, so a failed write can blank the homepage's downloads, and
  the two Mac syncs can interleave. Narrow window; no release has failed this way. If one
  does, merge assets by `(release_id, filename)` with a unique index instead of merging the
  workflows.

# Database Panel & Schema Graph (`database_panel`)

The architecture and design specification for the Database Schema Graph Visualizer lives in
[`crates/database_panel/DB_SCHEMA_GRAPH_ARCHITECTURE.md`](file:///E:/zed_Source/crates/database_panel/DB_SCHEMA_GRAPH_ARCHITECTURE.md).

Key architectural guidelines for `database_panel`:
- Built on **`gpui_component`** widgets and **`gpui_flow`** graph engine.
- Supports multi-dialect DB introspection (SQLite, PostgreSQL, MySQL, MSSQL) via a normalized `SchemaIR`.
- Employs a 4-stage **Sugiyama Layered DAG** layout engine for automatic graph positioning based on foreign-key dependency hierarchy.
- Uses **column-level handle anchoring** (`HandleDef::source` / `HandleDef::target` with column handle IDs) on table card elements.
- Provides a read-only schema explorer with search, relationship highlighting, minimap, and zoom/pan controls.

# Designer flow files

Files ending in `.flow.json` are Designer documents and must open as the
`designer_panel` flow graph, not as ordinary JSON editor buffers. The Designer
registers a project-item matcher for normal opens and a serializable workspace
item (`designer_flow`) so restored tabs reopen through `DesignerPanel`. Keep
the flow path in Designer persistence; use the existing `View Raw` tab action
when plain JSON editing is explicitly requested. The `.flow.layout.json`
sidecar remains a regular JSON file.

## What NOT to put in `.rules`
Avoid architectural descriptions of a crate (module layout, data flow, key types). These go stale fast and the agent can gather them by reading the code. Rules should be **traps to avoid**, not **maps to follow**.

## No drive-by additions
Rules emerge from validated patterns, not one-off observations. The workflow is:
1. Agent notes a pattern during a session.
2. Team validates the pattern in code review.
3. A dedicated commit adds the rule with context on *why* it exists.
