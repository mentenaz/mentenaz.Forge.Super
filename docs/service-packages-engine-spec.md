# Service packages: spec for the scaffolding engine

Status: **proposal, revised after review**, written 24 November 2026 for the engine session. Names below
(`acme-data-services`, `ItemOps`) are invented. This is the shape of the thing, not any real package.

Changes since the first draft (third round: the form's toggles show what the project already has, see "What is already
there"; second round, added before it: the same mechanism now covers UI packages and public libraries such
as Fluent UI, Bootstrap, axios and Supabase, and projects that are not SPFx: a Node project kind, `kind`, `provided`,
dependency-only packages, peer rules for UI libraries, style-file scanning). First round: `parts` renamed `modules` (the manifest already has a `parts` meaning something else); an upgrade
is a separate, off-by-default merge mode; a second import into an existing target is allowed per file; `MissingRequired`
outcome; version families (`@pnp/*`); no root barrel; import scanning rules; installed version read from `node_modules` first;
open questions answered.

## Goal

Import a **service package** (or a UI package, or a plain library recipe: see "Packages that are not services") into an
existing Node project, SPFx or not: a folder of TypeScript source plus a `package.json` that lists
what it needs. The engine copies the source, merges the needs into the solution's `package.json`, and reports every clash
as data. It runs no command, makes no network call, and never deletes. The panel shows the plan, runs `npm install` through
the Script Runner behind the trust gate, and offers Undo.

## What a service package looks like

```text
acme-data-services/
  manifest.json          the engine's manifest (id, version, title, include, modules, notes)
  package.json           the needs: dependencies, peerDependencies, devDependencies
  src/
    ctx.ts               shared core (always copied)
    errors.ts            shared core
    types/               shared core
    ItemOps/             a module: Get/Create/Update/Delete files + index.ts
    ListOps/             a module
    ...                  every module depends only on the shared core, never on another module
  tests/  build output  lock file ...   NOT copied (not in the include list)
```

Each module takes the SPFx context as a parameter, so nothing in the solution needs editing to wire it in.

**There is no root barrel.** A `src/index.ts` that re-exports every module cannot work when only some modules are copied, and
editing TypeScript is not in this spec. Each module has its own `index.ts`; the consumer imports from the module folder.
The authoring check (below) rejects a package whose core or an `include` contains a file that re-exports a module it does
not own.

## Manifest additions

- `kind`: `service` (default), `ui` or `library`. It only sets the default `target` and which authoring checks run
  (`service` and `ui` copy source; `library` copies nothing). See "Packages that are not services".
- `provided`: names the host project is expected to supply (for example `react`, `react-dom`). They get the `Untouched` or
  `MissingRequired` treatment in the table below. The project kind adds its own list (SPFx: `@microsoft/sp-*`, `react`,
  `react-dom`, `typescript`, `@types/*`; a plain Node project: `@types/*` only).

The engine already has `include` (folders with `rename` and `when`), `repeat` and `parts` (text fragments joined into one
file). Reuse them; add as little as possible.

- `include`: unchanged in shape; the **explicit** list of paths copied. Nothing outside it is read or copied (tests, build
  output, lock files, `node_modules`). Core files are plain `include` entries without a `when`.
- `modules`: new. Named optional folders, each with the paths it owns and a title. The host chooses a subset
  (`ImportOptions::modules`). The engine rejects a name that is not listed. This name replaces `parts` of the first draft,
  because `Part` in `manifest.rs` already means a text fragment.
- `target`: where it lands in the solution. Default `src/services/<slug>/`, keeping the folder structure so relative
  imports keep working.
- `families`: new, optional. Groups of package names that must be on one version (see Package outcomes). `@pnp/*` is the
  built-in family; a manifest may add more.
- `notes`: plain text shown after the import, with the usual tokens (a usage snippet, for example).

Choosing some of N folders needs no new engine concept beyond one small addition: `PromptKind::List` gains optional `options`
(multi-select), backward compatible. `modules` is then the declarative form of the same thing for service packages.

## API

```rust
plan_import(project: &NodeProject, source: &dyn TemplateSource, manifest: &Manifest, options: ImportOptions)
    -> Result<ImportPlan>
```

- `NodeProject` is a folder with a `package.json`; `SpfxSolution` is one kind of it (found by `detect_spfx`), and a
  `detect_node` finds any other (Vite, Next, Fastify, ...). The kind decides the default source root (`src/`), the
  `provided` list and whether SPFx-only rules apply. A folder with no `package.json` is not a project: the import is refused.
- `ImportOptions { modules: Vec<String>, allow_upgrade: Vec<String>, slug: Option<String>, add: AddOptions }`, a
  `#[non_exhaustive]` struct with a constructor and setters. It carries the `guids` and `limits` of `AddOptions`.
  **`allow_upgrade` is empty by default**, so nothing existing changes unless the host names the packages the user agreed to.
- `ImportPlan { add: AddPlan, packages: Vec<PackageOutcome>, notes: Vec<String> }`. It contains an `AddPlan` (files with
  `New` or `Merged`, previous content for a diff, warnings, `kept`); it is not a subtype of it.
- Apply with `apply_add`; undo with the existing undo record. An upgrade is a `Merged` file in the plan and a
  `UndoEntry::Modified` in the undo record, so Undo already covers it.

### What is already there (the form's toggles)

The panel's form shows one toggle per module (and per optional item of any addable generator, such as fast-serve). A toggle
is **on when the project already has it** and **off when it does not**. The engine answers that, so the panel never guesses:

```rust
inspect_import(project: &NodeProject, source: &dyn TemplateSource, manifest: &Manifest)
    -> Result<ImportState>
```

It reads the project and the package, writes nothing, and runs before `plan_import`.

- `ImportState { modules: Vec<ModuleState>, packages: Vec<DependencyOutcome> }`. `packages` is the outcome list for the
  package's needs with no module chosen, so the form can show "needs `axios ^1.7`: already installed" before anything is
  planned.
- `ModuleState { name, title, state: Present | Absent | Partial | Modified, present: Vec<String>, missing: Vec<String>,
  differs: Vec<String> }` (paths only, never content). The enum is `#[non_exhaustive]`.

| State | Meaning | Toggle |
|---|---|---|
| `Absent` | none of the module's files exist | **off**, can be switched on |
| `Present` | every file exists and is byte-identical to the package's | **on**, locked |
| `Modified` | every file exists but at least one differs (the user edited it) | **on**, locked, with a "changed since import" badge |
| `Partial` | some files exist, some are missing | **off**, can be switched on; switching on creates only the missing files and `kept` lists the differing ones (the per-file rule in Safety) |

Rules:

- **The engine never deletes, so a toggle that is on cannot be turned off.** It is shown on and locked, with a hint that
  removing it is done by hand, or by Undo of that import while its files are untouched. There is no "uninstall" in this
  spec.
- `ImportOptions::modules` carries only the modules the user switched **on in this session**. A module that is already
  `Present` is harmless if named anyway (every file is skipped as identical), so a host that sends the full set of on
  toggles is also correct.
- Shared core files are not a toggle. If the core is `Absent` or `Partial` and a module is switched on, the plan adds it.
- A `library` package has no files, so its state comes from its dependencies: `Present` when every dependency is already in
  the project at an acceptable version (`Skip`), `Absent` when none is, `Partial` otherwise.
- The same state applies to any generator used in add mode that declares optional items, so fast-serve's toggle is on when
  `fast-serve/webpack.extend.js`, the dev dependency and the `gulpfile.js` block are all there. The engine already has the
  idea for components ("if one of the files already exists in the solution the component is already there"); this makes it
  uniform and reports it as data.
- Comparison ignores line endings (CRLF and LF) when deciding `Present` against `Modified`, so a checkout on Windows does
  not turn every module into `Modified`.

### The upgrade merge is a new merge mode

The four existing merges (`package.json`, `config/config.json`, `package-solution.json`, `serve.json`) are **add-only**: they
never change a value the solution has, and the documentation says so. An upgrade changes a value, so it must not run through
that merge. It is a separate mode of the `package.json` merge, enabled only for the names in `allow_upgrade`, and the plan
marks the file as changing an existing value (a field on the plan entry, so a host can show "changes existing content" and
tests can assert it). Every other path keeps the add-only guarantee, and a test asserts that a plan with an empty
`allow_upgrade` never changes an existing value.

After an upgrade the solution's `package-lock.json` no longer matches `package.json`. `npm install` repairs that, `npm ci`
fails. The plan carries a warning for this whenever an upgrade is applied.

## Package outcomes

For each name in the service's `dependencies` (the solution's `dependencies` and `devDependencies` are both looked at):

| Case | `PackageOutcome` |
|---|---|
| Not in the solution | `Add { name, range }` |
| In the solution, and the installed version satisfies the service's range | `Skip { name, have, want }` |
| In the solution, installed version below the service's range, **same major** | `UpgradeAvailable { name, from, to }`; applied only if named in `allow_upgrade` |
| Different major, or the ranges cannot both be met | `Clash { name, have, want, reason }`; never applied, no override |
| A name in `provided` (the project kind's list plus the manifest's), **and the solution has it** | `Untouched { name, category }` (a build tool is never merged) |
| A name in `provided`, **and the solution lacks it** | `MissingRequired { name, range, category }`, which stops the import |
| A `peerDependency` that the solution lacks | `MissingPeer { name, range }`, which stops the import |

The service's own `devDependencies` are **ignored**: a build or test tool of the package author is not the solution's
business. (They are listed under `notes` of the plan so the host can show them if it wants to.)

**Families.** All names of one family (`@pnp/` built in; a manifest may add more, by exact name or name prefix, and can
only widen the built-in one) are decided together. Choose prefixes carefully: `@fluentui/` is **not** one family, because
`@fluentui/react` (v8) and `@fluentui/react-components` (v9) are different version lines that may coexist. A manifest for a
v9 package lists `@fluentui/react-components` and whatever must move with it, by exact name.

Families, continued: If any member is a `Clash`, every member is
reported as part of that clash. If one member is `UpgradeAvailable`, the other members already in the solution must be
upgraded with it (named together in `allow_upgrade`) or the whole family is a `Clash` with the reason "family must move
together". A family is never half-upgraded.

**"Same major" is defined as:** the major of the lowest version the service's range allows (`>=4 <6` has major 4; `>=3` has
major 3). A range with no lower bound (`*`, `x`, `<5`) cannot be classified and is `Clash` with the reason "could not tell".

"Installed version" is read, in this order, from `node_modules/<name>/package.json` when it exists, from `package-lock.json`
(`packages["node_modules/<name>"].version`, lock formats 2 and 3), and from the minimum of the declared range otherwise.
The last case is the least reliable (the minimum of `^4.2.0` is `4.2.0`), so every outcome records which source it used
(`have_from: NodeModules | Lock | Declared`) and a `Declared` upgrade is shown with that caveat. Yarn and pnpm locks are not
read.

**Ranges use npm semantics** (`^`, `~`, `||`, x-ranges, pre-releases). The engine builds this on `node_range.rs`, which
already reads `||`, `^`, `~` and x-ranges as `>=`/`<` intervals; it needs pre-release handling added. No `semver` crate is
added to the engine. When the engine cannot decide whether two ranges fit, the answer is `Clash` with the reason "could not
tell", never a guess.

### Imports the package does not declare

The engine scans the copied `.ts`/`.tsx` files' import specifiers and reports a warning for every package the code imports
that neither the service's `package.json` nor the solution declares. Rules:

- A subpath import maps to its package: `@pnp/sp/webs` is `@pnp/sp`, `lodash/fp` is `lodash`.
- Relative paths and Node built-ins (`node:fs`, `fs`) are ignored.
- `import type`, `export ... from`, side-effect imports (`import "x"`), dynamic `import("x")` and `require("x")` are all read.
- A specifier that matches a path alias in the solution's `tsconfig` (`paths`) is ignored, not reported.
- The scan only reads; a package found this way is a warning, never added.

The same scan, run as an **authoring check** (`check_template`), also fails a package when a module imports another module,
or when a file outside the module re-exports it (the root barrel above).

## Safety (the existing rules, applied)

- Nothing is deleted; no existing file is overwritten.
- **Per file, not per folder.** A second import into an existing target is allowed: a file that does not exist is created, an
  identical one is skipped, a different one is kept and listed in `kept` (the rule of `AddMode::Render`). So a user who
  imported `ItemOps` can add `ListOps` later, and the shared core is simply skipped. Only an explicit `slug` or `target`
  that points outside `src/` is refused.
- The folder name (`slug`) is made safe: scoped names (`@scope/name`) are flattened, reserved characters and path
  separators refused, and two names that differ only by letter case are the same (as for components).
- Symlinks in the source are refused (`LinkInSolution` already does this for a solution).
- The existing size and count limits apply. The secrets rule applies: a file skipped for containing token-shaped text is
  reported by **path and reason only, never its content**.
- `apply_add` still checks that nothing changed since the plan, and puts everything back if a write fails.
- `PackageOutcome`, `ImportOptions` and the new enums are `#[non_exhaustive]`, like the other public enums, so adding an
  outcome later is not a breaking change.

## Packages that are not services

The same import works for a UI layer and for public libraries. What differs is small.

**`kind: "ui"`** copies components (`.tsx`) and their style and asset files (`.css`, `.scss`, `.module.scss`, images, fonts)
to `src/components/<slug>/` by default. Style and asset files are copied byte for byte under the usual size and count limits.

**`kind: "library"`** copies nothing. It is a recipe: a `package.json` with the needs and `notes` with the import line. This
is how "add Bootstrap", "add axios" or "add Supabase" to a project works: `include` may be empty, the outcomes decide `Add`
or `Skip` or `Clash`, and `notes` says how to use it. Nothing is edited in the project's source.

**Peers for UI libraries.** A UI package must declare `react`, `react-dom` and the design system it is built on (for
example `@fluentui/react-components`) as `peerDependencies`, so the host supplies exactly one copy. Two copies of React
break hooks. Two rules follow:

- a missing peer stops the import (`MissingPeer`, as above);
- the authoring check warns when `react` or `react-dom` is listed under `dependencies`.

**Fluent UI.** Versions 8 (`@fluentui/react`) and 9 (`@fluentui/react-components`) are different packages and can both be
installed, so they never clash with each other, but a package asking for another major of the same one is a `Clash` as for
any package. If the project provides Fluent itself (SPFx releases that pin it), the project kind's `provided` list or the
manifest's `provided` makes it `Untouched` instead of upgraded.

**Bootstrap and other stylesheet libraries.** Bootstrap has a peer, `@popperjs/core`, which the package declares as a peer
too. Its CSS must be imported once, in the project's entry file; the engine does not edit source, so `notes` says where. Two
cautions belong in the `notes` of such a package: a global stylesheet in an SPFx page leaks into the whole SharePoint page
(prefer CSS modules or scoped styles), and Sass libraries need `sass` in the project (`provided`, or a `MissingRequired`).

**Config-heavy libraries (axios, Supabase).** A module takes the configured client as a parameter (`AxiosInstance`,
`SupabaseClient`), like the SPFx modules take `context`. The package never reads a URL or a key, and the engine never writes
a `.env` (at most a new `.env.example` with obvious placeholders: a real-looking Supabase key is JWT-shaped and the secrets
rule would skip that file). `notes` says where the URL and key come from and that a service-role key never goes in client
code. `@supabase/supabase-js` pins its own `@supabase/*` sub-packages, so no family is needed for it.

**What the engine cannot see.** It reads the package's own `package.json`, not the `peerDependencies` of the libraries it
lists. A transitive conflict (a library that wants `react@^18` in a project on 19) shows up when `npm install` runs, as an
`ERESOLVE` error. The panel shows that output and must not retry with `--legacy-peer-deps` on its own. The engine still
checks the package's `engines.node` against the installed Node with the existing Node range check.

Style files are scanned too: a bare `@import` or `@use` (`@use "bootstrap/scss/bootstrap"`, `@import "~bootstrap/..."`)
names a package, with the same warning when it is declared nowhere.

## Does the copied code compile in the solution?

The engine cannot know, and does not try to. Two cheap things:

- A **warning** when the service's `package.json` asks for a `typescript` range the solution's TypeScript does not satisfy
  (a package that wants `^7` in a solution on SPFx's own TypeScript).
- A note in the package's `notes` about the `tsconfig` flags its source needs (for example `exactOptionalPropertyTypes`),
  written by the package author.

The authoring tool should state which `tsconfig` the package was checked against.

## Local first

A service package comes from a local folder (`DirSource`) or from the store, like a template. A local one reports `local:
true` on the listings, as now. Nothing in the engine publishes a package. A package that is private to someone must be
usable without ever being in the public index.

## Later (not in this spec)

- A provenance marker written into the target (source id, version, hash), so the panel can say "a newer version exists" and
  show a diff. An add never changes a file it already wrote, so this needs its own design.
- Cross-major upgrades; yarn and pnpm lock files; editing TypeScript to wire a service in or to generate a barrel.

## Tests

A fixture package with invented names, and these cases:

- each outcome above, including `MissingRequired` and `MissingPeer`;
- a scoped name; names that differ only by case;
- the installed version read from `node_modules`, from a lock file (formats 2 and 3), from the declared range, and a lock
  in another format;
- an unsure range; "same major" for `>=4 <6`, `>=3` and `*`;
- the same package in `devDependencies` of the solution;
- a family: all `@pnp/*` upgraded together; one member upgradable and another not (whole family `Clash`); family named
  partly in `allow_upgrade`;
- `allow_upgrade` naming a package that cannot be upgraded (an error);
- an upgrade applied and then undone back to the exact original bytes, and the lock-file warning;
- a plan with an empty `allow_upgrade` never changes an existing value;
- a second import adding a module to an existing target (core skipped, new files created, a differing file kept);
- `inspect_import`: a module `Absent`, `Present`, `Modified` (one file edited), `Partial` (one file deleted), and one that is
  `Present` apart from CRLF line endings; a `library` package `Present`, `Partial` and `Absent`; it writes nothing and returns
  paths only; naming a `Present` module in `ImportOptions::modules` changes nothing;
- a module name that is not listed; a path outside `include`;
- import scanning: `@pnp/sp/webs` maps to `@pnp/sp`, a built-in and a relative path are ignored, `import type`, dynamic
  `import()` and `require()` are read, a `tsconfig` path alias is ignored;
- the authoring check rejects a root barrel and a module that imports another module;
- a `library` package with an empty `include`: outcomes only, no files; the `ui` default target; `provided` from the manifest;
- a plain Node project (not SPFx): `react` is a normal dependency, not `Untouched`; a folder without `package.json` is refused;
- a UI package with `react` under `dependencies` (warning) and with a missing peer (stops);
- `@fluentui/react` and `@fluentui/react-components` together (no clash with each other); a major mismatch on one (clash);
- a Sass `@use` of a package declared nowhere (warning); a `.env.example` placeholder that is not skipped as a secret;
- a `typescript` range the solution does not satisfy gives the warning.

## Decisions (answered in review)

1. **Choosing folders:** `modules` for service packages, plus optional `options` on the `List` prompt kind (multi-select) so
   ordinary templates can pick several folders. No other new prompt kind.
2. **Range comparison:** our own code, built on `node_range.rs` with pre-release support. No `semver` crate. The rules above
   (same major only, unsure means clash) are fixed.
3. **Release:** its own release, **0.4.0**. The upgrade merge changes a documented guarantee (add-only), which is a minor
   bump under the 0.x policy; v0.3.x stays as released.

4. **Project kinds:** `NodeProject` in the API with SPFx as one kind of it; what the host supplies is data (`provided`), not
   code.

Still open for the engine session: the exact names (`plan_import` / `ImportPlan` / `PackageOutcome` are proposals), and
whether `families` is only built-in (`@pnp/*`) in the first version.

## Built already: the fast-serve add-on (what the panel can use today)

Written 24 November 2026, in the engine repo (not yet released; see its `CHANGELOG.md`, "Unreleased"). It is the first
generator that only **adds to an existing solution**, and it is the model for the toggles above. Everything here exists and is
tested; the rest of this document does not exist yet.

**The generator:** `spfx-fast-serve` 1.0.0, folder `templates/spfx-fast-serve.1.0.0` in the templates repo (to be published
like any other template). Gulp-based SPFx solutions only: on a heft solution `plan_add` returns
`ScaffoldError::Incompatible` and nothing changes. It has no `folderFrom`, so `plan()` (a new solution) is refused: the panel
must list it under "add to this solution", not under "new". The manifest says so with `add.mode: "render"`.

**The questions the panel shows** (all optional; defaults in brackets). `spfxMinor` is never asked: the engine reads it from
the solution.

| key | kind | default | what it does |
|---|---|---|---|
| `serveScript` | choice | `fast-serve` | the `serve` script; the other option is `gulp clean && gulp build && fast-serve` (rebuilds first, which generates the `.module.scss.ts` typings for a new stylesheet) |
| `configFile` | bool | off | creates `fast-serve/config.json` |
| `webpackExtend` | bool | off | creates `fast-serve/webpack.extend.js` (the stock stub) |
| `pnpStub` | bool | off | creates `fast-serve/webpack.extend.js` with the replacement of the `.module.scss` files that `@pnp` packages reference but do not ship, and `fast-serve/empty.module.scss`; it replaces the stock stub |
| `install` | bool | on | a `post` step in `AddPlan::post` (from engine 0.3.3), given only when the plan changes `package.json` |

Always applied: `spfx-fast-serve-helpers` as a dev dependency at `~1.<SPFx minor>.0` and the marked block in `gulpfile.js`.
Project aliases are never part of it.

**What the plan returns** (`plan_add`, then `apply_add`; the undo record is `AddPlan::undo_record`, undone with
`revert_edit`):
- the files: `gulpfile.js` and `package.json` as `Merged` (with `previous` for a diff), and `New` for the optional files;
- `AddPlan::post` (engine 0.3.3): `PostStepDescriptor { action, cwd, package_manager }` as for a new project, run in the
  solution folder. An `install` step is only there when the plan changes a `package.json`, so an add that changes nothing
  asks for nothing. `AddOptions::package_manager` picks the manager. The panel runs it behind the trust gate;
- `warnings`: one sentence per existing value that differs from the template and was **kept**, for example
  `package.json already has the script 'serve' as "..." and it was kept; the template has "fast-serve"`, and one line for
  `kept` files (an existing `fast-serve/webpack.extend.js` is never overwritten). The panel should show these as notes, not
  as errors;
- **"already there" is `AddPlan::is_empty()`** with no warnings: a solution the official `spfx-fast-serve` tool already patched
  gives an empty plan. Until `inspect_import` exists this is how a toggle can show "on"; with the options that create files,
  the plan lists only what is missing, so a fully present add-on is an empty plan.

**What the engine does not do here (and the panel must not promise):** it never replaces an existing `serve` script or helpers
version (it reports them; changing them is the later "upgrade" mode of this document), it does not delete (so there is no
off-switch for a toggle that is on), and it runs nothing (`npm install` is a `post` step the host runs behind the trust gate).

**New engine pieces this brought, for the other generators too:**
- merge `package-json-scripts`: `package-json` plus the missing `scripts`, existing values kept and reported;
- merge `spfx-gulpfile`: the `/* name */ ... /* end of name */` blocks of the template go in front of `build.initialize(`,
  once, as text; a gulpfile with the markers, or one that already uses the block's first `require`d package, is left alone;
- `add.inherit` value `spfxMinor` (the minor part of the solution's SPFx version);
- `add.anySpfxVersion` (an add-on whose own version is not SPFx's);
- `check_template` accepts a generator with no `folderFrom` (a dry run uses a placeholder name).

The measured behaviour of the official tool is in the engine repo: `docs/spfx-fast-serve-findings.md`.

## Built: the first slice, engine 0.4.0-alpha.1 (24 November 2026)

Everything in this section exists in the engine repository, is tested, and is described for use in the engine's
`docs/import-packages.md` (the exact signatures and tables). **Where it differs from the proposal above, the engine wins**; the
list of differences is here so the panel builds against what exists. Pre-release: names and fields may still change between
alphas, and the engine's `CHANGELOG.md` says so when they do.

**Built (marked "proposed" above, now "built"):** `plan_import`, `apply_import` (new: a thin wrapper of `apply_add`),
`inspect_import`, `ImportOptions`, `ImportPlan`, `ImportState`, `ModuleState`, `ModuleStatus` (`Absent`, `Present`, `Modified`,
`Partial`), `DependencyOutcome` (`Add`, `Skip`, `UpgradeAvailable`, `Clash`, `Untouched`, `MissingRequired`, `MissingPeer`),
`HaveFrom` (`NodeModules`, `Lock`, `Declared`), `modules` with the shared `core`, the clash check, `kind` (`service`, `ui`,
`library`), `provided`, the undeclared-import warning, the secret-name skip, the per-file rule and the second import that adds
modules. A made-up package of the right shape is `tests/fixtures/acme-data-services` in the engine repository.

**Not built (still proposed):** upgrade mode (and `allow_upgrade`), families, `NodeProject` and projects that are not SPFx, the
lock-file and TypeScript-range warnings, the authoring checks of a package, a scan of file contents for secrets, multi-select on a
`list` prompt.

**Differences from the proposal:**

| Proposed | Built |
|---|---|
| `plan_import(project: &NodeProject, ...)` | `plan_import(solution: &SpfxSolution, source, manifest, options)`; a general project later (a signature change, announced in the changelog) |
| manifest fields `kind`, `modules`, `provided`, `target`, `notes` at the top of the manifest | all of them inside one `"import": { ... }` section, with `root` (default `src`), `core` and `modules[{ name, title, paths }]` relative to it |
| `ImportOptions { modules, allow_upgrade, slug, add }` | `ImportOptions { modules, slug, add }` (no `allow_upgrade`); build it with `ImportOptions::new()` (`#[non_exhaustive]`) |
| `ImportState { modules, packages }` | `ImportState { core, modules, dependencies }`; `core` is a `ModuleState` named `core`, not a switch |
| `ModuleState { name, title, state, present, missing, differs }` | the same, with `title: String` (the module's name when it has none) |
| `UpgradeAvailable` applied when named in `allow_upgrade` | produced and **reported only**; the solution keeps its version |
| `Clash` | as proposed; the plan still succeeds, `ImportPlan::has_clashes()` says so, and a warning names the package |
| a peer or an SPFx package the solution lacks stops the import | the same, except that **a package that is installed counts as present even when the solution does not declare it** (`@microsoft/sp-http` comes with `sp-webpart-base`); `plan_import` returns `ScaffoldError::Incompatible`, `inspect_import` returns the outcome as data (`DependencyOutcome::blocks()`) |
| `AddPlan::post` | an `install` step when the plan changes `package.json` (`ImportPlan.add.post`) |

**What the panel can do now:** list a package (a folder with this manifest), show the modules as switches from `inspect_import`
(on and locked for `Present` and `Modified`, off for `Absent` and `Partial`), show each dependency outcome, show
`plan.add.warnings` and `plan.notes` as notes, preview `plan.add.files` (with `previous` for the `package.json` diff), apply with
`apply_import`, run the `install` step behind the trust gate, and offer Undo from `plan.undo_record(...)` taken before the apply.

## What the panel will do (not the engine's job)

List service packages beside templates (local ones under the Local tab); a Modules picker made of toggles that come from
`inspect_import`: **on and locked** for `Present` and `Modified` (with the badge for `Modified`), **off** for `Absent` and
`Partial` (with "n files missing" for `Partial`); the Add button enabled only when a toggle was switched on in this session; show each package outcome, with
an **Upgrade** button only for `UpgradeAvailable` (and for a family, one button that names every member); show the
"lock file will need `npm install`" warning; preview the files, with the ones that `kept` marked; apply; then `npm install`
through the Script Runner behind the trust gate; Undo; and never a "publish" action for a local package.
