//! The inbox: everything open that waits on the signed-in account, with where
//! each pull request stands, in one GraphQL query. The REST search says none
//! of the latter.

use serde::Deserialize;
use serde_json::{Value, json};

use super::api::{GraphQlAnswer, fetch, graphql_failure};
use super::error::GhError;
use super::requests::{self, ApiRequest};
use super::types::{
    GhListLabel, GhListUser, GhState, Inbox, InboxChecks, InboxItem, InboxMatches, InboxPull,
    InboxReview, Issue,
};

const QUERY: &str = "
query($review: String!, $assignedPulls: String!, $assignedIssues: String!, $yours: String!) {
  review: search(query: $review, type: ISSUE, first: 50) { issueCount nodes { ...item } }
  assignedPulls: search(query: $assignedPulls, type: ISSUE, first: 50) { issueCount nodes { ...item } }
  assignedIssues: search(query: $assignedIssues, type: ISSUE, first: 50) { issueCount nodes { ...item } }
  yours: search(query: $yours, type: ISSUE, first: 50) { issueCount nodes { ...item } }
}
fragment item on SearchResultItem {
  __typename
  ... on Issue {
    number title url body createdAt updatedAt
    author { login avatarUrl }
    repository { nameWithOwner }
    labels(first: 10) { nodes { name color } }
    comments { totalCount }
    assignees(first: 5) { nodes { login } }
    milestone { title }
  }
  ... on PullRequest {
    number title url body createdAt updatedAt
    author { login avatarUrl }
    repository { nameWithOwner }
    labels(first: 10) { nodes { name color } }
    comments { totalCount }
    assignees(first: 5) { nodes { login } }
    milestone { title }
    isDraft headRefName baseRefName additions deletions changedFiles mergeable reviewDecision
    latestOpinionatedReviews(first: 20) { nodes { state } }
    reviewThreads(first: 50) { nodes { isResolved } }
    commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
  }
}";

fn request() -> ApiRequest {
    let search = |whose: &str| format!("is:open archived:false sort:updated-desc {whose}");
    requests::graphql(
        QUERY,
        json!({
            "review": search("is:pr review-requested:@me"),
            "assignedPulls": search("is:pr assignee:@me"),
            "assignedIssues": search("is:issue assignee:@me"),
            "yours": search("is:pr author:@me"),
        }),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Data {
    review: Search,
    assigned_pulls: Search,
    assigned_issues: Search,
    yours: Search,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    issue_count: u64,
    /// GitHub puts `null` where it will not show a result.
    nodes: Vec<Option<Value>>,
}

#[derive(Deserialize)]
struct Nodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    #[serde(rename = "__typename")]
    kind: String,
    number: u64,
    title: String,
    url: String,
    body: Option<String>,
    created_at: String,
    updated_at: String,
    author: Option<Author>,
    repository: Repository,
    labels: Option<Nodes<Label>>,
    comments: Count,
    assignees: Nodes<Login>,
    milestone: Option<Milestone>,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    head_ref_name: String,
    #[serde(default)]
    base_ref_name: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    changed_files: u64,
    mergeable: Option<String>,
    review_decision: Option<String>,
    latest_opinionated_reviews: Option<Nodes<State>>,
    review_threads: Option<Nodes<Thread>>,
    commits: Option<Nodes<CommitNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Author {
    login: String,
    #[serde(default)]
    avatar_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct Label {
    name: String,
    color: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Count {
    total_count: u64,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct Milestone {
    title: String,
}

#[derive(Deserialize)]
struct State {
    state: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    is_resolved: bool,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<State>,
}

impl Node {
    fn pull(&self) -> InboxPull {
        let checks = self
            .commits
            .as_ref()
            .and_then(|commits| commits.nodes.first())
            .and_then(|node| node.commit.status_check_rollup.as_ref())
            .map(|rollup| match rollup.state.as_str() {
                "SUCCESS" => InboxChecks::Passing,
                "FAILURE" | "ERROR" => InboxChecks::Failing,
                _ => InboxChecks::Running,
            });
        // A repository without review rules has no decision, so the reviews
        // themselves are read.
        let reviewed = |state: &str| {
            self.latest_opinionated_reviews
                .as_ref()
                .is_some_and(|reviews| reviews.nodes.iter().any(|review| review.state == state))
        };
        let review = match self.review_decision.as_deref() {
            Some("APPROVED") => Some(InboxReview::Approved),
            Some("CHANGES_REQUESTED") => Some(InboxReview::ChangesRequested),
            Some("REVIEW_REQUIRED") => Some(InboxReview::Required),
            _ if reviewed("CHANGES_REQUESTED") => Some(InboxReview::ChangesRequested),
            _ if reviewed("APPROVED") => Some(InboxReview::Approved),
            _ => None,
        };
        InboxPull {
            draft: self.is_draft,
            head: self.head_ref_name.clone(),
            base: self.base_ref_name.clone(),
            additions: self.additions,
            deletions: self.deletions,
            files: self.changed_files,
            checks,
            review,
            conflicts: self.mergeable.as_deref() == Some("CONFLICTING"),
            open_threads: self.review_threads.as_ref().map_or(0, |threads| {
                threads
                    .nodes
                    .iter()
                    .filter(|thread| !thread.is_resolved)
                    .count() as u64
            }),
        }
    }

    fn into_item(self) -> InboxItem {
        let pull = (self.kind == "PullRequest").then(|| self.pull());
        let labels: Vec<(String, String)> = self
            .labels
            .map(|labels| labels.nodes)
            .unwrap_or_default()
            .into_iter()
            .map(|label| (label.name, label.color))
            .collect();
        InboxItem {
            repository: self.repository.name_with_owner,
            issue: Issue {
                number: self.number,
                title: self.title,
                state: "open".into(),
                html_url: self.url,
                body: self.body,
                comments: self.comments.total_count,
                created_at: self.created_at,
                updated_at: self.updated_at,
                user: self.author.map(|author| GhListUser {
                    login: author.login,
                    avatar_url: author.avatar_url,
                }),
                labels: labels
                    .iter()
                    .map(|(name, _)| GhListLabel { name: name.clone() })
                    .collect(),
                pull_request: pull.as_ref().map(|_| json!({})),
            },
            labels,
            assignees: self
                .assignees
                .nodes
                .into_iter()
                .map(|one| one.login)
                .collect(),
            milestone: self.milestone.map(|milestone| milestone.title),
            pull,
        }
    }
}

impl Search {
    fn matches(self) -> Result<InboxMatches, GhError> {
        let items = self
            .nodes
            .into_iter()
            .flatten()
            .map(|node| {
                serde_json::from_value::<Node>(node)
                    .map(Node::into_item)
                    .map_err(|error| GhError::Other(format!("Could not read the inbox: {error}")))
            })
            .collect::<Result<_, _>>()?;
        Ok(InboxMatches {
            total_count: self.issue_count,
            items,
        })
    }
}

fn inbox(data: Data) -> Result<Inbox, GhError> {
    let mut assigned = data.assigned_pulls.matches()?;
    let issues = data.assigned_issues.matches()?;
    assigned.total_count += issues.total_count;
    assigned.items.extend(issues.items);
    assigned
        .items
        .sort_by(|a, b| b.issue.updated_at.cmp(&a.issue.updated_at));
    Ok(Inbox {
        review_requested: data.review.matches()?,
        assigned,
        yours: data.yours.matches()?,
    })
}

/// The signed-in account's open review requests, assignments and pull
/// requests.
pub async fn gh_get_inbox(state: &GhState) -> Result<Inbox, GhError> {
    let answer: GraphQlAnswer<Data> = fetch(state, request()).await?;
    // An organisation that wants single sign-on is reported as an error
    // beside the results from everywhere else, which are still shown.
    match answer.data {
        Some(data) => inbox(data),
        None => Err(graphql_failure(answer.errors, "load your inbox")
            .unwrap_or_else(|| GhError::Other("GitHub sent no inbox.".into()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_request_says_where_it_stands() {
        let pull = json!({
            "__typename": "PullRequest",
            "number": 3, "title": "Fix", "url": "u", "body": null,
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
            "author": { "login": "me", "avatarUrl": "a" },
            "repository": { "nameWithOwner": "me/tool" },
            "labels": { "nodes": [{ "name": "bug", "color": "d73a4a" }] },
            "comments": { "totalCount": 2 },
            "assignees": { "nodes": [] },
            "milestone": null,
            "isDraft": false, "headRefName": "fix", "baseRefName": "main",
            "additions": 5, "deletions": 1, "changedFiles": 1,
            "mergeable": "CONFLICTING", "reviewDecision": null,
            "latestOpinionatedReviews": { "nodes": [{ "state": "APPROVED" }] },
            "reviewThreads": { "nodes": [{ "isResolved": false }, { "isResolved": true }] },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE" } } }] }
        });
        let matches = Search {
            issue_count: 2,
            nodes: vec![Some(pull), None],
        }
        .matches()
        .unwrap();
        let item = &matches.items[0];
        assert_eq!(item.repository(), Some(("me", "tool")));
        let pull = item.pull.as_ref().unwrap();
        assert_eq!(pull.checks, Some(InboxChecks::Failing));
        assert_eq!(pull.review, Some(InboxReview::Approved));
        assert!(pull.conflicts);
        assert_eq!(pull.open_threads, 1);
    }
}
