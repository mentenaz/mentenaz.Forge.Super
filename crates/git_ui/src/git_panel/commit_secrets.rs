//! Leaves the changes of files that may hold secrets out of what the commit message button sends
//! to a language model. The file is still named, so the message can mention that it changed.
//!
//! It goes by file name only. A key pasted into an ordinary source file is not noticed.

/// How the section of one file starts: a normal diff, or the combined one of a merge conflict.
const HEADERS: &[&str] = &["diff --git ", "diff --cc ", "diff --combined "];

const LEFT_OUT: &str = "(Changes to this file are left out: it may hold secrets.)\n";

/// Files with these names are left out.
const NAMES: &[&str] = &[
    ".dev.vars",
    ".git-credentials",
    ".htpasswd",
    ".netrc",
    ".npmrc",
    ".pypirc",
    "_netrc",
    "credentials",
    "credentials.json",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "id_rsa",
    "local.settings.json",
    "secrets.json",
    "secrets.yaml",
    "secrets.yml",
];

/// Files ending in these are left out.
const ENDINGS: &[&str] = &[
    ".cert",
    ".crt",
    ".env",
    ".jks",
    ".kdbx",
    ".key",
    ".keystore",
    ".p12",
    ".pem",
    ".pfx",
    ".ppk",
    ".tfstate",
    ".tfstate.backup",
    ".tfvars",
];

/// `.env` files that are meant to be shared, so they are kept.
const TEMPLATES: &[&str] = &[".defaults", ".dist", ".example", ".sample", ".template"];

fn may_hold_secrets(path: &str) -> bool {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    let env_file = name.starts_with(".env") || name.contains(".env.");
    if env_file && TEMPLATES.iter().any(|template| name.ends_with(template)) {
        return false;
    }
    env_file || NAMES.contains(&name.as_str()) || ENDINGS.iter().any(|end| name.ends_with(end))
}

/// A path as git writes it in a diff: possibly quoted, possibly behind an `a/` or `b/` prefix.
fn bare_path(written: &str) -> &str {
    let path = written.trim_end_matches(['\r', '\t']).trim_matches('"');
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path)
}

/// Whether any path named in the header of one file's section may hold secrets. A section whose
/// paths cannot be read counts as one that may.
fn section_may_hold_secrets(section: &str) -> bool {
    let mut paths = Vec::new();
    for (index, line) in section.lines().enumerate() {
        if index == 0 {
            let header = HEADERS
                .iter()
                .find_map(|start| line.strip_prefix(start))
                .unwrap_or(line)
                .trim_end();
            // `a/old b/new`, either possibly quoted; without prefixes, whitespace separates.
            match header.find(" b/").or_else(|| header.find(" \"b/")) {
                Some(at) => paths.extend([&header[..at], &header[at + 1..]]),
                None => paths.extend(header.split_whitespace()),
            }
        } else if line.starts_with("@@") {
            // The changed lines start here; a line of content can look like a header.
            break;
        } else if let Some(path) = [
            "--- ",
            "+++ ",
            "rename from ",
            "rename to ",
            "copy from ",
            "copy to ",
        ]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        {
            paths.push(path);
        }
    }
    let mut paths = paths
        .into_iter()
        .map(bare_path)
        .filter(|path| !path.is_empty() && *path != "/dev/null")
        .peekable();
    paths.peek().is_none() || paths.any(may_hold_secrets)
}

/// The diff with the changes of files that may hold secrets replaced by a note.
pub(super) fn leave_out_secret_files(diff: &str) -> String {
    let mut starts = Vec::new();
    let mut at = 0;
    for line in diff.split_inclusive('\n') {
        if HEADERS.iter().any(|start| line.starts_with(start)) {
            starts.push(at);
        }
        at += line.len();
    }
    let Some(&first) = starts.first() else {
        return diff.to_string();
    };
    starts.push(diff.len());

    let mut kept = diff[..first].to_string();
    for bounds in starts.windows(2) {
        let section = &diff[bounds[0]..bounds[1]];
        if section_may_hold_secrets(section) {
            kept.push_str(section.lines().next().unwrap_or_default().trim_end());
            kept.push('\n');
            kept.push_str(LEFT_OUT);
        } else {
            kept.push_str(section);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(path: &str, added: &str) -> String {
        format!(
            "diff --git a/{path} b/{path}\nindex 111..222 100644\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-old\n+{added}\n"
        )
    }

    #[test]
    fn leaves_out_only_the_secret_files() {
        let diff = [
            section("src/main.rs", "code"),
            section(".env", "TOKEN=hunter2"),
            section("config/prod.env", "PASSWORD=hunter3"),
            section("web/.env.local", "KEY=hunter4"),
            section("certs/Server.PEM", "hunter5"),
            section("README.md", "docs"),
        ]
        .concat();
        let out = leave_out_secret_files(&diff);
        assert!(!out.contains("hunter"), "{out}");
        assert!(out.contains("+code") && out.contains("+docs"));
        assert!(out.contains("diff --git a/.env b/.env\n"));
        assert_eq!(out.matches(LEFT_OUT).count(), 4);
    }

    #[test]
    fn keeps_templates_and_ordinary_files() {
        let diff = [
            section(".env.example", "TOKEN="),
            section("app/.env.template", "KEY="),
            section("src/environment.ts", "x"),
            section("src/keys.rs", "y"),
        ]
        .concat();
        assert_eq!(leave_out_secret_files(&diff), diff);
    }

    #[test]
    fn reads_renames_quotes_spaces_deletions_and_missing_prefixes() {
        for diff in [
            "diff --git a/notes.txt b/.env\nsimilarity index 90%\nrename from notes.txt\nrename to .env\n@@ -1 +1 @@\n+hunter\n",
            "diff --git \"a/my keys/id_rsa\" \"b/my keys/id_rsa\"\n--- \"a/my keys/id_rsa\"\n+++ \"b/my keys/id_rsa\"\n@@ -1 +1 @@\n+hunter\n",
            "diff --git a/old dir/secrets.json b/old dir/secrets.json\ndeleted file mode 100644\n--- a/old dir/secrets.json\t\n+++ /dev/null\n@@ -1 +0,0 @@\n-hunter\n",
            "diff --git .npmrc .npmrc\n--- .npmrc\n+++ .npmrc\n@@ -1 +1 @@\n+hunter\n",
            "diff --git a/x.key b/x.key\r\n--- a/x.key\r\n+++ b/x.key\r\n@@ -1 +1 @@\r\n+hunter\r\n",
        ] {
            let out = leave_out_secret_files(diff);
            assert!(!out.contains("hunter"), "{diff}\n--- gave ---\n{out}");
        }
    }

    #[test]
    fn reads_the_combined_diff_of_a_conflict() {
        let diff = format!(
            "{}diff --cc .env\nindex 1,2..3\n--- a/.env\n+++ b/.env\n@@@ -1,1 -1,1 +1,1 @@@\n++hunter\n",
            section("src/main.rs", "code")
        );
        let out = leave_out_secret_files(&diff);
        assert!(!out.contains("hunter") && out.contains("+code"), "{out}");
    }

    #[test]
    fn content_that_looks_like_a_header_does_not_hide_a_file() {
        let diff = section("src/patch.rs", "++ b/.env");
        assert_eq!(leave_out_secret_files(&diff), diff);
        assert_eq!(leave_out_secret_files(""), "");
    }
}
