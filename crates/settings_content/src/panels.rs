use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use settings_macros::{MergeFrom, with_fallible_options};

use crate::{DockPosition, DockSide};

/// Settings for a sidebar-shaped panel, which can sit in the left or right
/// dock.
#[with_fallible_options]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, MergeFrom)]
pub struct SidePanelSettingsContent {
    /// Whether to show the panel button in the status bar.
    ///
    /// Default: true
    pub button: Option<bool>,
    /// Where to dock the panel.
    ///
    /// Default: left
    pub dock: Option<DockSide>,
}

/// What the title bar's bell lists. The pop-ups themselves are not affected.
#[with_fallible_options]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, MergeFrom)]
pub struct NotificationBellSettingsContent {
    /// Tasks that finished or failed.
    ///
    /// Default: true
    pub tasks: Option<bool>,
    /// Script Runner runs that finished or failed.
    ///
    /// Default: true
    pub scripts: Option<bool>,
    /// Saved connections that could not be reconnected, lost sessions, and
    /// long queries.
    ///
    /// Default: true
    pub database: Option<bool>,
    /// Errors and messages from Forge Super itself.
    ///
    /// Default: true
    pub forge: Option<bool>,
    /// GitHub: pull request reviews and deployment approvals asked of you.
    ///
    /// Default: true
    pub github_reviews: Option<bool>,
    /// GitHub: mentions of you or your team.
    ///
    /// Default: true
    pub github_mentions: Option<bool>,
    /// GitHub: issues and pull requests assigned to you.
    ///
    /// Default: true
    pub github_assignments: Option<bool>,
    /// GitHub: finished workflow runs.
    ///
    /// Default: true
    pub github_checks: Option<bool>,
    /// GitHub: everything else, such as replies and watched repositories.
    ///
    /// Default: true
    pub github_activity: Option<bool>,
}

/// Which of Forge's language services exist. One that is off has no panel, package manager,
/// commands, offers, scans or version selection. Changes apply after a reload.
#[with_fallible_options]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, MergeFrom)]
pub struct ServicesSettingsContent {
    /// Node.js: the Node panel, npm manager, `npm install` offer and each project's Node version.
    ///
    /// Default: true
    pub node: Option<bool>,
    /// .NET: the .NET panel and NuGet manager.
    ///
    /// Default: true
    pub dotnet: Option<bool>,
    /// Python: the Python panel, package manager and each project's Python version.
    ///
    /// Default: true
    pub python: Option<bool>,
    /// Rust: the Rust panel and Cargo manager.
    ///
    /// Default: true
    pub rust: Option<bool>,
}

/// Settings for the Helm (GitHub) panel.
#[with_fallible_options]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, MergeFrom)]
pub struct HelmPanelSettingsContent {
    /// Whether to show the panel button in the status bar.
    ///
    /// Default: true
    pub button: Option<bool>,
    /// Where to dock the panel.
    ///
    /// Default: left
    pub dock: Option<DockSide>,
    /// The GitHub login a workspace uses when it has not picked one.
    ///
    /// Default: none (the only account, if there is exactly one)
    pub default_account: Option<String>,
    /// The GitHub accounts signed in to from Helm. The tokens themselves are
    /// kept in the system credential store, never here, so an account listed
    /// on a machine without its token shows as needing sign-in.
    ///
    /// Default: []
    pub accounts: Option<Vec<HelmAccountContent>>,
}

/// A GitHub account signed in to from Helm.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HelmAccountContent {
    /// The GitHub login.
    pub login: String,
    /// GitHub's numeric id for the account. Unlike the login it never
    /// changes, so an account renamed on GitHub is still recognised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// Logins the account had before it was renamed on GitHub, so a
    /// workspace that remembers an old one still finds it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub former_logins: Vec<String>,
    /// A name to show for the account instead of the login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The colour the account is shown in ("#rrggbb"), to tell windows
    /// using different accounts apart. Without it, one is picked from the
    /// login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// How the account was signed in. Decides how a missing scope is added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<HelmAccountSource>,
    /// The name commits are authored with in workspaces that use this
    /// account. Written into each repository's own `.git/config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_name: Option<String>,
    /// The email commits are authored with in workspaces that use this
    /// account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_email: Option<String>,
}

/// How a Helm account's token was obtained.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HelmAccountSource {
    /// Helm's own OAuth App ("Login with GitHub").
    OauthApp,
    /// Copied once from the GitHub CLI ("Use GitHub CLI").
    GhCli,
    /// A pasted personal access token.
    Token,
}

/// Settings for a panel that can sit in any of the three docks.
#[with_fallible_options]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, MergeFrom)]
pub struct DockablePanelSettingsContent {
    /// Whether to show the panel button in the status bar.
    ///
    /// Default: true
    pub button: Option<bool>,
    /// Where to dock the panel.
    ///
    /// Default: bottom
    pub dock: Option<DockPosition>,
}

/// Settings for a panel whose layout only works in the bottom dock.
#[with_fallible_options]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, MergeFrom)]
pub struct BottomPanelSettingsContent {
    /// Whether to show the panel button in the status bar.
    ///
    /// Default: true
    pub button: Option<bool>,
}
