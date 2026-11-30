//! What kind of project a folder is, and which version of its framework it uses.
//!
//! The version is the one that is really there, not the one the project was created
//! with: for SPFx, `.yo-rc.json` keeps the version of the generator that scaffolded the
//! project and is never updated by an upgrade, so it is only a last resort. In order:
//!
//! 1. the installed package (`node_modules/<package>/package.json`, in the project folder
//!    or any folder above it, as Node itself looks);
//! 2. the version `package.json` asks for, when that is one exact version;
//! 3. a range from `package.json` (`^15.1.0`), shown as a range and never passed off as
//!    exact;
//! 4. for SPFx only, the generator's version from `.yo-rc.json`.
//!
//! Everything read here is data from the project's own files and is only ever shown as
//! text: version strings are checked before they are used, and nothing is run.

use std::collections::BTreeMap;
use std::path::Path;

/// The kinds of project told apart, in the order they are tried: the first that
/// matches names the project, and the others are listed as "also".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolutionKind {
    Spfx,
    Next,
    Angular,
    Nest,
    Svelte,
    Vue,
    Vite,
    Electron,
    Fastify,
    Express,
    React,
}

impl SolutionKind {
    const ALL: [SolutionKind; 11] = [
        SolutionKind::Spfx,
        SolutionKind::Next,
        SolutionKind::Angular,
        SolutionKind::Nest,
        SolutionKind::Svelte,
        SolutionKind::Vue,
        SolutionKind::Vite,
        SolutionKind::Electron,
        SolutionKind::Fastify,
        SolutionKind::Express,
        SolutionKind::React,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SolutionKind::Spfx => "SPFx",
            SolutionKind::Next => "Next.js",
            SolutionKind::Angular => "Angular",
            SolutionKind::Nest => "NestJS",
            SolutionKind::Svelte => "Svelte",
            SolutionKind::Vue => "Vue",
            SolutionKind::Vite => "Vite",
            SolutionKind::Electron => "Electron",
            SolutionKind::Fastify => "Fastify",
            SolutionKind::Express => "Express",
            SolutionKind::React => "React",
        }
    }

    /// The packages whose version is the framework's version, best first.
    fn packages(self) -> &'static [&'static str] {
        match self {
            SolutionKind::Spfx => &[
                "@microsoft/sp-core-library",
                "@microsoft/sp-webpart-base",
                "@microsoft/sp-component-base",
            ],
            SolutionKind::Next => &["next"],
            SolutionKind::Angular => &["@angular/core"],
            SolutionKind::Nest => &["@nestjs/core"],
            SolutionKind::Svelte => &["@sveltejs/kit", "svelte"],
            SolutionKind::Vue => &["vue"],
            SolutionKind::Vite => &["vite"],
            SolutionKind::Electron => &["electron"],
            SolutionKind::Fastify => &["fastify"],
            SolutionKind::Express => &["express"],
            SolutionKind::React => &["react"],
        }
    }
}

/// Where the version came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionSource {
    /// The installed package in `node_modules`.
    Installed,
    /// `package.json`, not installed (or not found installed).
    Declared,
    /// `.yo-rc.json`: the generator that created the project.
    Generator,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SolutionInfo {
    pub kind: Option<SolutionKind>,
    /// The exact version, when it could be told.
    pub version: Option<String>,
    pub source: Option<VersionSource>,
    /// What `package.json` asks for when that is a range and nothing is installed.
    pub range: Option<String>,
    /// SPFx only: the generator version in `.yo-rc.json`, when it differs from `version`.
    pub generator_version: Option<String>,
    /// What `package.json` asks for when it differs from what is installed.
    pub declared_differs: Option<String>,
    /// Other kinds the project also matches, as "Vue 3.4.0".
    pub also: Vec<String>,
}

impl SolutionInfo {
    /// `SPFx 1.23.2`; the kind alone when the version is not known; a range as a range.
    /// `None` when the folder is not a project of a known kind.
    pub fn label(&self) -> Option<String> {
        let kind = self.kind?;
        Some(match (&self.version, &self.range) {
            (Some(version), _) => format!("{} {version}", kind.label()),
            (None, Some(range)) => format!("{} {range}", kind.label()),
            (None, None) => kind.label().to_string(),
        })
    }

    /// Where the version came from and anything that disagrees, for a tooltip.
    pub fn tooltip(&self) -> Option<String> {
        self.kind?;
        let mut lines = Vec::new();
        match (self.source, &self.version, &self.range) {
            (Some(VersionSource::Installed), Some(_), _) => {
                lines.push("The installed version (node_modules).".to_string())
            }
            (Some(VersionSource::Declared), Some(_), _) => lines.push(
                "The version package.json asks for. It is not installed here, or could not be found."
                    .to_string(),
            ),
            (Some(VersionSource::Generator), Some(_), _) => lines.push(
                "From .yo-rc.json, the generator that created the project. No package that \
                 says which version is installed was found."
                    .to_string(),
            ),
            (_, None, Some(range)) => lines.push(format!(
                "package.json asks for {range}, a range. Install the packages to see the exact version."
            )),
            _ => lines.push(
                "The version is not known. Install the packages, or add the framework to package.json."
                    .to_string(),
            ),
        }
        if let Some(declared) = &self.declared_differs {
            lines.push(format!(
                "package.json asks for {declared}, which is not what is installed: install the packages."
            ));
        }
        if let Some(generator) = &self.generator_version {
            lines.push(format!("Created with generator {generator}."));
        }
        if !self.also.is_empty() {
            lines.push(format!("Also: {}.", self.also.join(", ")));
        }
        Some(lines.join("\n"))
    }
}

/// Reads what kind of project `dir` is, and the version of its framework.
pub fn detect_solution(dir: &Path) -> SolutionInfo {
    let declared = read_declared(dir);
    let (has_generator_key, generator_version) = read_generator(dir);
    let has_solution_file = dir.join("config").join("package-solution.json").exists();

    let matches = |kind: SolutionKind| match kind {
        SolutionKind::Spfx => {
            has_generator_key
                || has_solution_file
                || declared
                    .keys()
                    .any(|name| name.starts_with("@microsoft/sp-"))
        }
        _ => kind
            .packages()
            .iter()
            .any(|name| declared.contains_key(*name)),
    };

    let mut matched = SolutionKind::ALL.into_iter().filter(|kind| matches(*kind));
    let Some(kind) = matched.next() else {
        return SolutionInfo::default();
    };

    let resolved = resolve_version(kind, dir, &declared, generator_version.as_deref());
    let also = matched
        .map(|other| {
            let version = resolve_version(other, dir, &declared, None);
            match (version.version, version.range) {
                (Some(version), _) => format!("{} {version}", other.label()),
                (None, Some(range)) => format!("{} {range}", other.label()),
                (None, None) => other.label().to_string(),
            }
        })
        .collect();

    // The generator's version is only worth saying when it is not the answer already.
    let generator_version = generator_version
        .filter(|generator| resolved.version.as_deref() != Some(generator.as_str()));

    SolutionInfo {
        kind: Some(kind),
        version: resolved.version,
        source: resolved.source,
        range: resolved.range,
        generator_version,
        declared_differs: resolved.declared_differs,
        also,
    }
}

struct Resolved {
    version: Option<String>,
    source: Option<VersionSource>,
    range: Option<String>,
    declared_differs: Option<String>,
}

fn resolve_version(
    kind: SolutionKind,
    dir: &Path,
    declared: &BTreeMap<String, String>,
    generator: Option<&str>,
) -> Resolved {
    // The kind's own packages first, then, for SPFx, any other `@microsoft/sp-*` the
    // project declares, in a fixed (alphabetical) order.
    let mut names: Vec<String> = kind.packages().iter().map(|n| n.to_string()).collect();
    if kind == SolutionKind::Spfx {
        for name in declared.keys() {
            if name.starts_with("@microsoft/sp-") && !names.contains(name) {
                names.push(name.clone());
            }
        }
    }

    for name in &names {
        if let Some(installed) = installed_version(dir, name) {
            let declared_differs = declared
                .get(name)
                .and_then(|spec| match classify(spec) {
                    Spec::Exact(exact) => Some(exact),
                    _ => None,
                })
                .filter(|exact| *exact != installed);
            return Resolved {
                version: Some(installed),
                source: Some(VersionSource::Installed),
                range: None,
                declared_differs,
            };
        }
    }

    let mut first_range = None;
    for name in &names {
        match declared.get(name).map(|spec| classify(spec)) {
            Some(Spec::Exact(version)) => {
                return Resolved {
                    version: Some(version),
                    source: Some(VersionSource::Declared),
                    range: None,
                    declared_differs: None,
                };
            }
            Some(Spec::Range(range)) if first_range.is_none() => first_range = Some(range),
            _ => {}
        }
    }
    if let Some(range) = first_range {
        return Resolved {
            version: None,
            source: Some(VersionSource::Declared),
            range: Some(range),
            declared_differs: None,
        };
    }

    if kind == SolutionKind::Spfx
        && let Some(generator) = generator.filter(|g| is_exact_version(g))
    {
        return Resolved {
            version: Some(generator.to_string()),
            source: Some(VersionSource::Generator),
            range: None,
            declared_differs: None,
        };
    }

    Resolved {
        version: None,
        source: None,
        range: None,
        declared_differs: None,
    }
}

/// `dependencies` and `devDependencies` of the project's `package.json`; a name in both
/// keeps the `dependencies` entry.
fn read_declared(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(raw) = std::fs::read_to_string(dir.join("package.json")) else {
        return out;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return out;
    };
    for key in ["dependencies", "devDependencies"] {
        if let Some(object) = json.get(key).and_then(|v| v.as_object()) {
            for (name, spec) in object {
                if let Some(spec) = spec.as_str() {
                    out.entry(name.clone()).or_insert_with(|| spec.to_string());
                }
            }
        }
    }
    out
}

/// Whether `.yo-rc.json` has the SharePoint generator's entry, and its version.
fn read_generator(dir: &Path) -> (bool, Option<String>) {
    let Ok(raw) = std::fs::read_to_string(dir.join(".yo-rc.json")) else {
        return (false, None);
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return (false, None);
    };
    let Some(generator) = json.get("@microsoft/generator-sharepoint") else {
        return (false, None);
    };
    let version = generator
        .get("version")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    (true, version)
}

/// The version of `name` that is installed, looked for the way Node looks: in the
/// project's `node_modules`, then in every folder above it.
fn installed_version(dir: &Path, name: &str) -> Option<String> {
    /// A monorepo keeps `node_modules` a few folders up; this is plenty.
    const MAX_LEVELS: usize = 8;
    for folder in dir.ancestors().take(MAX_LEVELS) {
        let manifest = folder.join("node_modules").join(name).join("package.json");
        let Ok(raw) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        let version = serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|json| json.get("version")?.as_str().map(str::to_string))
            .filter(|version| is_exact_version(version));
        if version.is_some() {
            return version;
        }
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
enum Spec {
    /// One exact version, `1.23.2`.
    Exact(String),
    /// A range, `^1.23.0` or `1.x`.
    Range(String),
    /// Anything else (`workspace:*`, `latest`, a path or a URL): nothing to show.
    Other,
}

fn classify(spec: &str) -> Spec {
    let spec = spec.trim();
    let bare = spec.trim_start_matches(['=', 'v']);
    if is_exact_version(bare) {
        return Spec::Exact(bare.to_string());
    }
    let version_like = !spec.is_empty()
        && spec.len() <= 64
        && spec
            .bytes()
            .all(|b| b.is_ascii_digit() || b" .xX*-+|<>=~^v".contains(&b));
    let has_digit = spec.bytes().any(|b| b.is_ascii_digit());
    if version_like && has_digit {
        Spec::Range(spec.to_string())
    } else {
        Spec::Other
    }
}

/// `1.23.2`, `1.0.0-beta.1`, `2.3.4+build`: three numbers, then an optional pre-release
/// or build part of safe characters. Anything else is not trusted as a version.
fn is_exact_version(text: &str) -> bool {
    if text.is_empty() || text.len() > 64 {
        return false;
    }
    let (core, rest) = match text.find(['-', '+']) {
        Some(at) => (&text[..at], &text[at..]),
        None => (text, ""),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn detect(dir: &tempfile::TempDir) -> SolutionInfo {
        detect_solution(dir.path())
    }

    #[test]
    fn the_declared_version_beats_the_generators_which_is_never_updated() {
        // The reported bug: created with generator 1.23.0, upgraded to 1.23.2.
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join(".yo-rc.json"),
            r#"{ "@microsoft/generator-sharepoint": { "version": "1.23.0" } }"#,
        );
        write(
            &dir.path().join("package.json"),
            r#"{ "dependencies": { "@microsoft/sp-core-library": "1.23.2", "react": "17.0.1" } }"#,
        );
        let info = detect(&dir);
        assert_eq!(info.kind, Some(SolutionKind::Spfx));
        assert_eq!(info.version.as_deref(), Some("1.23.2"));
        assert_eq!(info.source, Some(VersionSource::Declared));
        assert_eq!(info.label().as_deref(), Some("SPFx 1.23.2"));
        // The generator's version is kept, to say what it was created with.
        assert_eq!(info.generator_version.as_deref(), Some("1.23.0"));
        assert!(
            info.tooltip()
                .unwrap()
                .contains("Created with generator 1.23.0")
        );
        // React is also there.
        assert_eq!(info.also, vec!["React 17.0.1".to_string()]);
    }

    #[test]
    fn the_installed_version_beats_a_declared_range() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("package.json"),
            r#"{ "dependencies": { "next": "^15.1.0" } }"#,
        );
        write(
            &dir.path().join("node_modules/next/package.json"),
            r#"{ "name": "next", "version": "15.1.7" }"#,
        );
        let info = detect(&dir);
        assert_eq!(info.label().as_deref(), Some("Next.js 15.1.7"));
        assert_eq!(info.source, Some(VersionSource::Installed));
        assert_eq!(info.range, None);
    }

    #[test]
    fn the_installed_version_is_found_in_a_folder_above() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("packages/app");
        write(
            &project.join("package.json"),
            r#"{ "dependencies": { "vue": "^3.4.0" } }"#,
        );
        write(
            &dir.path().join("node_modules/vue/package.json"),
            r#"{ "version": "3.4.21" }"#,
        );
        let info = detect_solution(&project);
        assert_eq!(info.label().as_deref(), Some("Vue 3.4.21"));
    }

    #[test]
    fn a_declared_version_that_is_not_what_is_installed_is_flagged() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("package.json"),
            r#"{ "dependencies": { "@microsoft/sp-core-library": "1.23.2" } }"#,
        );
        write(
            &dir.path()
                .join("node_modules/@microsoft/sp-core-library/package.json"),
            r#"{ "version": "1.23.0" }"#,
        );
        let info = detect(&dir);
        assert_eq!(info.version.as_deref(), Some("1.23.0"));
        assert_eq!(info.declared_differs.as_deref(), Some("1.23.2"));
        assert!(info.tooltip().unwrap().contains("asks for 1.23.2"));
    }

    #[test]
    fn a_range_is_shown_as_a_range() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("package.json"),
            r#"{ "dependencies": { "next": "^15.1.0" } }"#,
        );
        let info = detect(&dir);
        assert_eq!(info.version, None);
        assert_eq!(info.range.as_deref(), Some("^15.1.0"));
        assert_eq!(info.label().as_deref(), Some("Next.js ^15.1.0"));
        assert!(info.tooltip().unwrap().contains("Install the packages"));
    }

    #[test]
    fn the_generator_version_is_the_last_resort_for_spfx() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join(".yo-rc.json"),
            r#"{ "@microsoft/generator-sharepoint": { "version": "1.18.2" } }"#,
        );
        let info = detect(&dir);
        assert_eq!(info.kind, Some(SolutionKind::Spfx));
        assert_eq!(info.version.as_deref(), Some("1.18.2"));
        assert_eq!(info.source, Some(VersionSource::Generator));
        // Not repeated as "created with" when it is the answer.
        assert_eq!(info.generator_version, None);
    }

    #[test]
    fn spfx_without_any_version_shows_the_kind_alone() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("config/package-solution.json"), "{}");
        let info = detect(&dir);
        assert_eq!(info.kind, Some(SolutionKind::Spfx));
        assert_eq!(info.label().as_deref(), Some("SPFx"));
        assert!(info.tooltip().unwrap().contains("not known"));
    }

    #[test]
    fn spfx_falls_back_to_another_sp_package_in_a_fixed_order() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("package.json"),
            r#"{ "devDependencies": { "@microsoft/sp-build-web": "1.18.2", "gulp": "4.0.2" } }"#,
        );
        assert_eq!(detect(&dir).version.as_deref(), Some("1.18.2"));
    }

    #[test]
    fn the_first_kind_in_the_order_names_the_project() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("package.json"),
            r#"{ "dependencies": { "react": "18.3.1", "next": "15.1.0", "express": "4.21.0" } }"#,
        );
        let info = detect(&dir);
        assert_eq!(info.kind, Some(SolutionKind::Next));
        assert_eq!(info.label().as_deref(), Some("Next.js 15.1.0"));
        assert_eq!(
            info.also,
            vec!["Express 4.21.0".to_string(), "React 18.3.1".to_string()]
        );
    }

    #[test]
    fn ordinary_folders_have_no_kind() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(detect(&dir), SolutionInfo::default());
        assert_eq!(detect(&dir).label(), None);

        write(
            &dir.path().join("package.json"),
            r#"{ "dependencies": { "lodash": "4.17.21", "@microsoft/signalr": "8.0.0" } }"#,
        );
        write(
            &dir.path().join(".yo-rc.json"),
            r#"{ "generator-other": {} }"#,
        );
        assert_eq!(detect(&dir).kind, None);
    }

    #[test]
    fn specs_that_are_not_versions_say_nothing() {
        for spec in [
            "workspace:*",
            "latest",
            "file:../next",
            "git+https://x/y.git",
            "*",
            "x",
            "",
        ] {
            assert_eq!(classify(spec), Spec::Other, "{spec:?}");
        }
        assert_eq!(classify("1.23.2"), Spec::Exact("1.23.2".to_string()));
        assert_eq!(classify("=1.23.2"), Spec::Exact("1.23.2".to_string()));
        assert_eq!(
            classify("v2.0.0-beta.1"),
            Spec::Exact("2.0.0-beta.1".to_string())
        );
        for range in ["^1.2.0", "~1.2.0", ">=1.2.0 <2", "1.x", "1.2.x", "^1 || ^2"] {
            assert_eq!(classify(range), Spec::Range(range.to_string()), "{range}");
        }
    }

    #[test]
    fn a_version_in_a_project_file_is_checked_before_it_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("package.json"),
            r#"{ "dependencies": { "vue": "^3.0.0" } }"#,
        );
        write(
            &dir.path().join("node_modules/vue/package.json"),
            r#"{ "version": "3.4.0\n<script>alert(1)</script>" }"#,
        );
        // Not a version, so it is not used: the declared range is shown instead.
        let info = detect(&dir);
        assert_eq!(info.version, None);
        assert_eq!(info.range.as_deref(), Some("^3.0.0"));

        assert!(is_exact_version("1.0.0-rc.1+build.5"));
        assert!(!is_exact_version("1.0"));
        assert!(!is_exact_version("1.0.0 "));
        assert!(!is_exact_version(&"1.".repeat(40)));
    }
}
