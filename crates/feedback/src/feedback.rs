use client::telemetry;
use extension_host::ExtensionStore;
use gpui::{App, ClipboardItem, PromptLevel, actions};
use release_channel::{AppCommitSha, AppVersion};
use system_specs::{CopySystemSpecsIntoClipboard, SystemSpecs};
use util::ResultExt;
use workspace::Workspace;
use zed_actions::feedback::{EmailZed, FileBugReport, RequestFeature};

actions!(
    zed,
    [
        /// Opens the Forge Super repository on GitHub.
        OpenZedRepo,
        /// Copies installed extensions to the clipboard for bug reports.
        CopyInstalledExtensionsIntoClipboard
    ]
);

const REPO_URL: &str = "https://github.com/mentenaz/mentenaz.Forge.Super";

// Forge's own tracker and address: a fork's bugs are not Zed's to fix.
const ISSUES_URL: &str = "https://github.com/mentenaz/mentenaz.Forge.Super/issues/new";
const CONTACT_EMAIL: &str = "mentenaz@outlook.de";

fn request_feature_url() -> String {
    format!("{ISSUES_URL}?template=feature_request.yml")
}

/// The bug form with what the app knows filled in. The parameter names are the
/// field ids in `.github/ISSUE_TEMPLATE/bug_report.yml`.
fn file_bug_report_url(specs: &str, version: &str, commit: &str) -> String {
    format!(
        "{ISSUES_URL}?template=bug_report.yml&version={}&commit={}&environment={}",
        urlencoding::encode(version),
        urlencoding::encode(commit),
        urlencoding::encode(specs),
    )
}

fn email_url(specs: &str, commit: &str) -> String {
    let mut body = format!("\n\nSystem Information:\n\n{specs}");
    if !commit.is_empty() {
        body.push_str(&format!("\nCommit: {commit}"));
    }
    format!("mailto:{CONTACT_EMAIL}?body={}", urlencoding::encode(&body))
}

/// The commit this build was made from. The system details carry it only on
/// the dev and nightly channels.
fn commit_sha(cx: &App) -> String {
    AppCommitSha::try_global(cx).map_or_else(String::new, |sha| sha.full())
}

pub fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace
            .register_action(|_, _: &CopySystemSpecsIntoClipboard, window, cx| {
                let os_name = telemetry::os_name(cx);
                let specs = SystemSpecs::new(window, cx, os_name, telemetry::os_version());

                cx.spawn_in(window, async move |_, cx| {
                    let specs = specs.await.to_string();

                    cx.update(|_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(specs.clone()))
                    })
                    .log_err();

                    cx.prompt(
                        PromptLevel::Info,
                        "Copied into clipboard",
                        Some(&specs),
                        &["OK"],
                    )
                    .await
                })
                .detach();
            })
            .register_action(|_, _: &CopyInstalledExtensionsIntoClipboard, window, cx| {
                let clipboard_text = format_installed_extensions_for_clipboard(cx);
                cx.write_to_clipboard(ClipboardItem::new_string(clipboard_text.clone()));
                drop(window.prompt(
                    PromptLevel::Info,
                    "Copied into clipboard",
                    Some(&clipboard_text),
                    &["OK"],
                    cx,
                ));
            })
            .register_action(|_, _: &RequestFeature, _, cx| {
                cx.open_url(&request_feature_url());
            })
            .register_action(move |_, _: &FileBugReport, window, cx| {
                let os_name = telemetry::os_name(cx);
                let specs = SystemSpecs::new(window, cx, os_name, telemetry::os_version());
                let version = AppVersion::global(cx).to_string();
                let commit = commit_sha(cx);
                cx.spawn_in(window, async move |_, cx| {
                    let specs = specs.await.to_string();
                    cx.update(|_, cx| {
                        cx.open_url(&file_bug_report_url(&specs, &version, &commit));
                    })
                    .log_err();
                })
                .detach();
            })
            .register_action(move |_, _: &EmailZed, window, cx| {
                let os_name = telemetry::os_name(cx);
                let specs = SystemSpecs::new(window, cx, os_name, telemetry::os_version());
                let commit = commit_sha(cx);
                cx.spawn_in(window, async move |_, cx| {
                    let specs = specs.await.to_string();
                    cx.update(|_, cx| {
                        cx.open_url(&email_url(&specs, &commit));
                    })
                    .log_err();
                })
                .detach();
            })
            .register_action(move |_, _: &OpenZedRepo, _, cx| {
                cx.open_url(REPO_URL);
            });
    })
    .detach();
}

fn format_installed_extensions_for_clipboard(cx: &mut App) -> String {
    let store = ExtensionStore::global(cx);
    let store = store.read(cx);
    let mut lines = Vec::with_capacity(store.extension_index.extensions.len());

    for (extension_id, entry) in store.extension_index.extensions.iter() {
        let line = format!(
            "- {} ({}) v{}{}",
            entry.manifest.name,
            extension_id,
            entry.manifest.version,
            if entry.dev { " (dev)" } else { "" }
        );
        lines.push(line);
    }

    lines.sort();

    if lines.is_empty() {
        return "No extensions installed.".to_string();
    }

    format!(
        "Installed extensions ({}):\n{}",
        lines.len(),
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_goes_to_forge_with_the_details_filled_in() {
        let url = file_bug_report_url("OS: a & b", "1.36.0+stable.84", "abc123");
        assert!(url.starts_with("https://github.com/mentenaz/mentenaz.Forge.Super/issues/new?"));
        assert!(url.contains("template=bug_report.yml"));
        assert!(url.contains("version=1.36.0%2Bstable.84"));
        assert!(url.contains("commit=abc123"));
        assert!(url.ends_with("environment=OS%3A%20a%20%26%20b"));

        let mail = email_url("OS: x", "abc123");
        assert!(mail.starts_with("mailto:mentenaz@outlook.de?body="));
        assert!(mail.contains("Commit%3A%20abc123"));
        assert!(!email_url("OS: x", "").contains("Commit"));
    }
}
