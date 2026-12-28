AGENTS.md

# Cockpit panel ports: `gpui_component` is the requirement, not an option

Panels ported from the Forge repo (`E:\Forge_GPUI`) into this tree
(`cockpit_panel`, `script_runner_panel`, `processes_panel`, `python_panel`,
`node_panel`, `npm_manager_panel`) are expected to be built on
**`gpui_component`'s actual widget and layout system** —
`gpui_component::setting::{Settings, SettingPage, SettingGroup, SettingItem}`,
`h_resizable`/`resizable_panel`, `gpui_component::text::markdown`,
`Input`/`InputState`, etc. A port that renders flat, hand-rolled `div` lists
instead of these widgets is a **failed port**, even if it compiles and works.

The library comes from our fork, `mentenaz/gpui-kit` (branch `forge`), pinned by
revision in `Cargo.toml`; it is no longer vendored here. Change widgets in that
repository, then update the revision.

The first version of `npm_manager_panel` shipped exactly that way (a
hand-rolled three-tab list, no `setting::`, no resizable split, no registry
search). The approved remedy lives in
`docs/NPM_MANAGER_PANEL_UI_RESTORE_PLAN.md` — read it before
touching the npm manager, and follow `docs/PORTING.md` for the
general porting conventions (crate layout, `AppState`-stripping, theme
bridging). Before declaring any such port done, confirm the UI is actually
composed from `gpui_component` widgets, not just `div`s that resemble them.

# Panels: keep blocking work off the main thread

`cx.spawn` runs on the foreground (main) thread. Anything slow inside it —
a `sysinfo` scan (`System::new_all`, `refresh_processes`), a `cargo`/`npm`/
`dotnet` subprocess, a directory walk — stalls the whole UI, and at startup
it delays every other panel, including terminal restoration. Put that work in
`cx.background_spawn` and hop back with `this.update` only to store the
result. A poll loop must do this on every tick, not just the first.

While the first result is pending, show a loading row (`Spinner` plus a short
label) instead of an empty or "nothing found" state, the way the terminal
panel shows "Restoring terminals…".

To check, read the dev build's log for `New foreground hang detected` entries:
each lists the `file:line` and duration of a main-thread stall. `Background
hang` entries are off-thread and do not freeze the UI.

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

# Language services can be switched off

`"services"` in settings (Node, .NET, Python, Rust) decides whether a service exists at all.
A service that is off has no panel, package manager, commands, offers, Dashboard section, scans or
version selection. The choice is fixed at startup (`forge_services::init`) and applies after a
reload. Anything new that belongs to a service must ask `forge_services::enabled` or be started from
that service's block in `zed/src/main.rs`.

# Panels: every root fills the dock

The dock draws a panel through a cached view, so a root element with no
explicit width shrinks to its content. Every root a panel can return from
`render` — including the early-return placeholder for loading, "not found"
and error states — needs `.size_full()` (or `.w_full().h_full()`).

# Icons

`gpui_component::IconName` is generated from the file names in
`crates/assets/assets/icons/` of the `gpui-kit` fork (`home.svg` →
`IconName::Home`, `Forge_Cockpit2.svg` → `IconName::ForgeCockpit2`). **Only the
icons listed in that crate's `default-icons.txt` are built into the app; any
other `IconName` compiles and draws nothing.** To add one, list it there (and add
the SVG if it is new), or use the editor's own icons with
`Icon::empty().path("icons/name.svg")` from `assets/icons/`. Icons are drawn as a
mask in the current text colour, so the SVG's own fill colour does not matter.

Filled `Tag` variants (`Tag::warning()` and friends) are unreadable in themes
where the fill and its foreground are close. For status badges use the tinted
form, `Tag::custom(color.opacity(0.2), color, color.opacity(0.3))`, or
`.outline()`.

# Building, running and logs

- Always pass `-j 8` to cargo on this machine.
- For a manual test run use `script/run-isolated.ps1`, which builds and runs
  the app on the `dev` channel, as a separate "ForgeSuperDevBuild" with its
  own data directory and instance lock. `-Channel stable` builds the stable
  channel instead ("ForgeSuperBuild"). A running copy from the same checkout is
  stopped first, unless `-KeepExisting` is given. A plain `cargo run` shares
  its data and lock with an installed Forge and will not start while that is
  running.
- A cargo command left running holds the target-directory lock and blocks any
  other build, so do not leave one in the background while someone else builds.
- A crate's package name can differ from its directory
  (`crates/gpui_component_story` is package `gpui-component-story`); check its
  `Cargo.toml` before `cargo -p`.
- The data and log folder is `%LOCALAPPDATA%\<dir>`, where `<dir>` is the
  edition's `dir` from `editions.json` plus the channel. On the `stable`
  channel the installed app and a plain `target/debug/forgedev.exe` both log
  to `%LOCALAPPDATA%\ForgeSuper\logs\ForgeSuper.log`; `run-isolated.ps1` builds
  log to `%LOCALAPPDATA%\ForgeSuperDevBuild\logs\ForgeSuperDevBuild.log`. A build
  launched from a terminal logs to that terminal instead.

# App names and channel

- This app is the `forge-super` edition (Mentenaz Forge Super, winget
  `Mentenaz.Forge.Super`, URL scheme `forgesuper://`). Product names
  (display name, data folder, exe and CLI names, mutex, app id, URL scheme)
  come from `editions.json`, turned into constants by
  `crates/app_names/build.rs`. Change names there, not in code.
- The installer side does not read `editions.json` yet: `bundle-windows.ps1`,
  `zed.iss`, `zed.sh` and the `AppxManifest*.xml` files repeat the
  `forge-super` values by hand, and their comments say what each must match.
- Only `forgesuper://` is registered with the OS, but `zed://` links are still
  accepted and open the same thing (`client::normalize_app_url`). Internal
  `zed:///agent/…` and `zed-cli://` addresses stay as upstream has them.
- Keychain entries are stored as `forgesuper:<url>`, apart from Zed's.
  Entries saved under the bare URL by earlier builds are copied across on
  first read (`zed_credentials_provider`).
- Settings and data from the fork's earlier builds (`ZedDev` folders) are
  copied in by `crates/zed/src/zed/import_previous_data.rs`: automatically
  on the first launch, and through the "Import Data From Previous Version"
  command (which restarts and imports before anything opens the database).
  It never touches upstream Zed's `Zed` folders.
- The channel is the one word in `crates/zed/RELEASE_CHANNEL` (now `stable`).
  `ZED_RELEASE_CHANNEL` overrides it at build time; nothing else does.
- The built-in updater is always off, in every build (`update_explanation`
  in `crates/auto_update`), because it would fetch upstream Zed from
  zed.dev. Updates come from winget and the `.deb`; "Check for Updates" only
  says so. `ZED_UPDATE_EXPLANATION` changes that message.

# Releases

A build starts as an annotated tag `dev-vN` on `main`, pushed to `origin`
(`mentenaz/mentenaz.Forge.Super`). The tag push runs the `build_installers` workflow,
which publishes an **edge** release "Mentenaz Forge Super dev-vN (x86_64)" with
`Mentenaz-Forge-Super-x86_64.exe`. Use the next number after the latest
`dev-v*` tag, and a message of the form
`dev-vN: comma-separated summary of what changed since the last tag`.
`gh` resolves to upstream Zed by default here; pass `-R mentenaz/mentenaz.Forge.Super`.

A tested edge build becomes a stable release: run the `Promote release` workflow with
its tag (`gh workflow run promote_release.yml --ref main -f tag=dev-vN`). It copies the
edge release's files to a new normal release tagged `v<major>.<minor>.<patch>.<N>` (the
four-part version on the installer, apt and winget), marks it latest, and marks the edge
release a pre-release. `/releases/latest`, which the app's update check reads, then
returns the stable release. Files are copied, not linked, so run it after the macOS
workflows have attached their `.dmg` if the stable release should have one. Edge builds
are pre-releases once a stable release exists, and normal releases before that, so the
first build with the dual-tag parser reaches installed copies. Promotion refuses a tag
older than `parse_build_number` in `release_check.rs`, because a copy on the old parser
could not read `v<version>`, and refuses a build that is not newer than the existing
stable release, so `/releases/latest` never moves backwards.

The promotion's last job submits the stable release to winget (`Mentenaz.Forge.Super`) as a
pull request to `microsoft/winget-pkgs`, using the `WINGET_TOKEN` secret and the `mentenaz`
fork. A failure there leaves the release as it is; re-run the failed job. winget offers the
version only after Microsoft's checks and a moderator's approval.

- The `N` in the tag is the fourth part of the installer version
  (`1.27.0.N`), which winget and Windows compare, so tag numbers must only
  go up. `RELEASE_VERSION` stays the crate version.
- A tag starts three workflows. `build_installers` builds Windows and Linux (`.deb`,
  `.tar.gz`, apt edge) and publishes the edge release; `build_macos` builds
  `Mentenaz-Forge-Super-aarch64.dmg` and `build_macos_intel` builds
  `Mentenaz-Forge-Super-x86_64.dmg`, and each adds its file to that release when it is done.
  macOS builds on
  `macos-26` with Xcode 26 and is only ad-hoc signed, as there is no Apple
  Developer account, so Gatekeeper warns on first open. Any platform can also
  be run by hand from the Actions tab; a manual run publishes a "dev-build"
  pre-release only if `publish_release` is ticked.
- The Mac build is separate because it has run past `build_installers`' 180 minute limit on
  every tag but dev-v63 (a cold compile on a 3-core runner, 2h55 to 2h57 when it succeeded),
  and the release used to wait for it. `build_macos` starts on the same `dev-v*` tag with a
  350 minute limit, builds that commit, then adds the `.dmg` to the tag's release and tells
  the website again. So the Windows and Linux files appear after about two hours and the
  Mac one about an hour later. It waits for the release (every 5 minutes, up to 4 hours: Mac can finish before
  Windows) and fails with a message if there is none; the `.dmg` stays as the run's artifact. For a tag that
  already exists (or a lost `.dmg`) run it by hand: Actions -> build_macos -> Run workflow,
  or `gh workflow run build_macos.yml --ref main -f tag=dev-vN -f architecture=aarch64`.
  A new tag does not cancel a Mac build in progress (its own concurrency group).
- The Intel `.dmg` has its own workflow too, `build_macos_intel`, started by the same tag with
  a 300 minute limit and the same attach step. It is separate on purpose: if it fails or times
  out nothing else is affected, the release just has no Intel image (it was cancelled at about
  three hours on dev-v62 and dev-v63 under the old limit). The website's homepage lists it as
  its own "macOS (Intel)" button, so its website sync step matters. Run it by hand:
  `gh workflow run build_macos_intel.yml --ref main -f tag=dev-vN`.
- GitHub often cancels the macOS jobs after 15 minutes with "not acquired by
  Runner" (no free Apple runner). That is not a build error: once the whole
  run has finished, re-run just those with `gh run rerun <id> --failed`.
  `script/bundle-mac -c` (workflow input `macos_check_only`) only type-checks,
  which finds macOS-only compile errors much faster than a full bundle.
- A new tag no longer cancels a `build_installers` run for a different tag: the concurrency
  group is per tag (`build_installers-${{ github.ref_name }}`). Re-pushing the same tag still
  replaces that tag's earlier run. Pushes to `main` alone do not start a build.
- `prepare` rejects a tag that is not `dev-v<digits>` before any runner starts, so a typo
  fails in seconds instead of after a full Windows/Linux build and two Mac builds. The
  website's `/api/releases/sync` and counts endpoints accept both `dev-v<digits>` and the
  stable `v<version>` shape.
- The website's `releases.channel` column comes from migration
  `20261206090000_releases_channel.sql`. Apply it before deploying the sync route that
  writes `channel`, or the sync fails; the homepage keeps working off the existing rows
  either way. Only stable rows take `is_latest`, enforced by a unique index per product.
- `promote-apt-stable.yml` accepts either tag (an edge `dev-vN` or the stable `v<version>`
  promoted from it); run it with the stable tag after a promotion to put the same `.deb` in
  the apt stable channel. `script/publish-apt-repo` collects `dev-vN` releases whether or not
  they are pre-releases, because a promoted stable build's `.deb` lives on its edge
  release.
- Known but deferred: the website's `/api/releases/sync` clears `is_latest` and replaces a
  release's assets before writing, so a failed write can blank the homepage's downloads, and
  the two Mac syncs can interleave. Narrow window; no release has failed this way. If one
  does, merge assets by `(release_id, filename)` with a unique index — do not merge the Mac
  workflows into `build_installers`.
- Pushing needs the `mentenaz` GitHub account active (`gh auth switch -u
  mentenaz`); the work account gets a 403.
