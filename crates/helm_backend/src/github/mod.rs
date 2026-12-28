//! GitHub (Helm) backend — ported from `github.rs`.
//!
//! Split into single-purpose submodules:
//! - `mod`: the public surface
//! - `oauth`: signing in with the OAuth device flow
//! - `gh_cli`: importing a token from the GitHub CLI (optional sign-in)
//! - `api`: REST API fetch helpers + endpoint functions
//! - `requests`: what each endpoint asks for, as data (method, path, body)
//! - `cache`: remembered answers (`ETag`s) and the rate limit
//! - `remote`: which GitHub repository a git remote URL points at
//! - `paging`: one page of a list, and reading the `Link` header
//! - `error`: `GhError`, and turning an HTTP answer into a value or an error
//! - `clone`: `git clone` with the account's token, streaming its output

mod api;
mod cache;
mod clone;
mod error;
mod dispatch;
mod inbox;
mod gh_cli;
mod oauth;
mod paging;
mod remote;
pub mod requests;
mod types;

pub use api::{
    compare_ref_movement, fetch_all, fetch_blob, fetch_blob_at_path, fetch_commit_detail,
    fetch_compare, fetch_page, fetch_page_under, fetch_readme, fetch_readme_at_path,
    fetch_repo_tree, fetch_tree_dir, peek_page, peek_page_under, resolve_ref, search_code,
    search_code_page, search_repositories, search_repositories_page,
};
pub use api::{
    gh_accept_org_invitation, gh_accept_repo_invitation, gh_add_collaborator, gh_create_pull,
    gh_create_issue_comment, gh_create_release, gh_create_repo, gh_create_review,
    gh_create_review_comment, gh_list_pull_reviews, gh_decline_org_invitation,
    gh_decline_repo_invitation, gh_delete_branch, gh_get_pull, gh_get_pull_diff, gh_list_emojis, gh_list_review_comments, gh_reply_to_review_comment, gh_list_check_runs, gh_merge_pull,
    gh_update_pull, gh_get_branches, gh_get_collaborators, gh_get_combined_status, gh_get_current_user,
    gh_get_org_detail, gh_get_org_logins, gh_get_org_role, gh_get_repo, gh_get_repo_invitations,
    gh_get_repos, gh_get_traffic_clones, gh_get_traffic_paths, gh_get_traffic_referrers,
    gh_get_traffic_views, gh_get_user, gh_get_verified_emails, gh_get_workflow_run,
    gh_get_workflow_run_jobs, gh_list_dependabot_alerts, gh_list_deployments,
    gh_list_issue_comments, gh_list_issues, gh_list_org_invitations, gh_list_package_versions,
    gh_list_packages, gh_list_pulls, gh_list_recent_commits, gh_list_releases,
    gh_list_secret_scanning_alerts, gh_list_tags, gh_list_workflow_runs, gh_remove_collaborator,
    gh_search_refs, gh_update_repo, gh_update_topics, gh_update_user, RefMatches, ThreadState,
    gh_list_review_threads, gh_set_thread_resolved, gh_update_review_comment,
    gh_delete_review_comment, gh_update_issue_comment, gh_delete_issue_comment, ViewedFiles,
    gh_list_viewed_files, gh_set_file_viewed, gh_set_review_request, gh_list_pull_commits, gh_set_pull_draft, gh_rerun_failed_jobs, gh_update_pull_branch, gh_get_issue_meta, gh_list_labels, gh_list_assignees, gh_change_issue, gh_toggle_reaction,
};
pub use cache::{CachedResponse, MAX_CACHED_RESPONSES, RateLimit, ResponseCache};
pub use clone::{
    CloneCancelSignal, CloneCanceller, CloneFailure, clone_canceller, clone_repo, git_auth_config,
};
pub use inbox::gh_get_inbox;
pub use dispatch::{WorkflowFile, gh_dispatch_workflow, gh_get_workflow_files};
pub use api::{
    gh_cancel_run, gh_download_artifact, gh_get_file_text, gh_get_job_log, gh_list_annotations,
    gh_list_artifacts, gh_rerun_job, gh_rerun_run,
};
pub use api::{
    gh_get_issue, gh_get_notifications, gh_get_unread_notifications, gh_mark_all_notifications_read, gh_mark_notification_read,
};
pub use error::{ErrorLink, GhError, RawResponse, interpret, interpret_empty, rate_limit_message};
pub use gh_cli::{
    GhCliAccount, GhCliSignInCancelSignal, GhCliSignInCanceller, GhCliSignInFailure, GhCliSignedIn,
    gh_cli_accounts, gh_cli_sign_in, gh_cli_sign_in_canceller, gh_cli_token, parse_device_prompt,
};
pub use oauth::{
    DeviceFlow, HELM_OAUTH_CLIENT_ID, HELM_OAUTH_SCOPES, PollOutcome, helm_app_settings_url,
    poll_for_token, request_device_code,
};
pub use paging::{Page, PageLinks, interpret_page, interpret_page_under, last_page, parse_link};
pub use remote::{GitHubRemote, parse_github_remote};

pub use types::{
    BlobData, BlobKind, Branch, CheckRun, CloneEvent, Collaborator, CombinedCommitStatus, Comment,
    CommitDetail, CommitFile, CommitSummary, CompareFile, CompareResult, Deployment,
    FileClassification, GhState, GitHubUser, GitHubUserDetail, Issue, MAX_CONCURRENT_REQUESTS,
    MAX_INLINE_IMAGE_BYTES, MAX_INLINE_TEXT_BYTES, MergeResult, OrgDetail, OrgInvitation, OrgMember, Package,
    PackageVersion, Pull, PullRef, PullRefRepo, Annotation, Artifact, GhNotification, NotificationSubject, Inbox, InboxChecks, InboxItem, InboxMatches, InboxPull, InboxReview, IssueMeta, Reactions, Readme, RefMovement, Release, ReviewComment, NewReviewComment, ReviewVerdict, PullReview, PullCommit, GitCommitInfo, GitSignature, Repo, RepoInvitation, RepoPermission,
    RepoPermissions, RepoRef, RepoTraffic, RepoTree, ResolvedRef, SearchCodeMatch,
    SearchCodeMatchFragment, SearchRepoResult, Tag, TreeEntry, TreeEntryKind, TreeLoadResult,
    TreeNode, WorkflowJob, WorkflowRun, WorkflowStep, build_tree, classify_file, classify_ref_movement,
};
