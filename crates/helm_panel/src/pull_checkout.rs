//! Checking out the branch of the pull request on screen in the open project.
//!
//! Nothing is ever reset or forced: a local branch is only fast-forwarded,
//! and `git` refuses a switch that would overwrite uncommitted changes. All
//! of it goes through `attach`'s runner, which asks the trust gate.

use std::path::{Path, PathBuf};

use helm_backend::github::{Pull, parse_github_remote};

use super::attach::{git, git_as_account};
use super::*;

/// The state of the button, forgotten when another pull request is opened.
#[derive(Default)]
pub(super) struct Checkout {
    running: bool,
    /// How the last try ended, and whether it failed.
    result: Option<(SharedString, bool)>,
}

/// Where the open project could take the pull request from.
struct Target {
    dir: PathBuf,
    /// The git remote that is the pull request's repository.
    remote: &'static str,
    /// Tracked files with uncommitted changes.
    changes: usize,
}

/// What to fetch and which local branch to make of it.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    /// The pull request comes from another repository.
    fork: bool,
    branch: String,
    fetch: String,
    /// What the local branch starts at, and is brought up to.
    from: String,
}

fn plan(remote: &str, repository: &str, pr: &Pull) -> Result<Plan, String> {
    let fork = pr
        .head
        .repo
        .as_ref()
        .is_none_or(|head| !head.full_name.eq_ignore_ascii_case(repository));
    if fork {
        // GitHub keeps every pull request's commits in the repository it is
        // open on, fork or not.
        return Ok(Plan {
            fork,
            branch: format!("pr-{}", pr.number),
            fetch: format!("pull/{}/head", pr.number),
            from: "FETCH_HEAD".into(),
        });
    }
    let branch = pr.head.r#ref.clone();
    // `git` would read it as an option.
    if branch.is_empty() || branch.starts_with('-') {
        return Err(format!("`{branch}` is not a branch name"));
    }
    Ok(Plan {
        fork,
        fetch: format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}"),
        from: format!("refs/remotes/{remote}/{branch}"),
        branch,
    })
}

async fn check_out(
    plan: &Plan,
    dir: &Path,
    token: Option<&str>,
    remote: &str,
) -> Result<String, String> {
    git_as_account(&["fetch", remote, &plan.fetch], dir, token).await?;
    let branch = plan.branch.as_str();
    let local = format!("refs/heads/{branch}");
    if git(&["show-ref", "--verify", "--quiet", &local], dir)
        .await
        .is_err()
    {
        // A branch of this repository tracks it, so it can be pushed to.
        let track = if plan.fork { "--no-track" } else { "--track" };
        git(&["switch", "-c", branch, track, &plan.from], dir).await?;
        return Ok(format!("Checked out {branch}"));
    }
    git(&["switch", branch], dir).await?;
    match git(&["merge", "--ff-only", &plan.from], dir).await {
        Ok(()) => Ok(format!("Checked out {branch}")),
        Err(error) => Err(format!(
            "Switched to {branch}, but did not update it: it could not be fast-forwarded. {error}"
        )),
    }
}

impl HelmPanel {
    /// The open project, if it is a clone of the repository in view.
    fn checkout_target(&self, cx: &App) -> Option<Target> {
        let full_name = &self.selected_repo.as_ref()?.full_name;
        let workspace = self.workspace.upgrade()?;
        let project = workspace.read(cx).project().read(cx);
        let repository = project.git_store().read(cx).active_repository()?;
        let repository = repository.read(cx);
        let is_this = |url: &Option<String>| {
            url.as_deref()
                .and_then(parse_github_remote)
                .is_some_and(|remote| {
                    format!("{}/{}", remote.owner, remote.name).eq_ignore_ascii_case(full_name)
                })
        };
        let remote = if is_this(&repository.remote_origin_url) {
            "origin"
        } else if is_this(&repository.remote_upstream_url) {
            "upstream"
        } else {
            return None;
        };
        Some(Target {
            dir: repository.work_directory_abs_path.to_path_buf(),
            remote,
            changes: repository
                .cached_status()
                .filter(|entry| !entry.status.is_untracked())
                .count(),
        })
    }

    fn check_out_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(target), Some(pr), Some(repo)) = (
            self.checkout_target(cx),
            self.selected_pr.clone(),
            self.selected_repo.clone(),
        ) else {
            return;
        };
        if self.checkout.running {
            return;
        }
        let plan = match plan(target.remote, &repo.full_name, &pr) {
            Ok(plan) => plan,
            Err(error) => {
                self.checkout.result = Some((error.into(), true));
                cx.notify();
                return;
            }
        };
        let mut warnings = Vec::new();
        if plan.fork {
            warnings.push(
                "This branch comes from a fork. Its code lands in your project, and building or \
                 running it runs whatever it contains. Read the changes first."
                    .to_string(),
            );
        }
        match target.changes {
            0 => {}
            1 => warnings.push("1 file with uncommitted changes comes with you.".to_string()),
            count => warnings.push(format!(
                "{count} files with uncommitted changes come with you."
            )),
        }
        let answer = (!warnings.is_empty()).then(|| {
            window.prompt(
                PromptLevel::Warning,
                &format!("Check out {}?", plan.branch),
                Some(&warnings.join("\n\n")),
                &["Check out", "Cancel"],
                cx,
            )
        });
        let number = pr.number;
        let gh_state = self.gh_state.clone();
        cx.spawn(async move |this, cx| {
            if let Some(answer) = answer
                && answer.await.ok() != Some(0)
            {
                return;
            }
            let started = this.update(cx, |this, cx| {
                this.checkout = Checkout {
                    running: true,
                    result: None,
                };
                cx.notify();
            });
            if started.is_err() {
                return;
            }
            let done = on_tokio(async move {
                let token = gh_state.token().await;
                check_out(&plan, &target.dir, token.as_deref(), target.remote).await
            })
            .await;
            this.update(cx, |this, cx| {
                // The message belongs to the pull request it was asked for on.
                if this.selected_pr.as_ref().map(|pr| pr.number) == Some(number) {
                    this.checkout = Checkout {
                        running: false,
                        result: Some(match done {
                            Ok(message) => (message.into(), false),
                            Err(error) => (error.into(), true),
                        }),
                    };
                    cx.notify();
                }
            })
            .log_err();
        })
        .detach();
    }

    pub(super) fn render_checkout(&self, cx: &mut Context<Self>) -> gpui::Div {
        let available = self.checkout_target(cx).is_some();
        let running = self.checkout.running;
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        v_flex()
            .gap_1()
            .child(
                h_flex().child(
                    Button::new("helm-pr-checkout")
                        .outline()
                        .xsmall()
                        .icon(gpui_component::Icon::empty().path("icons/git_branch.svg"))
                        .label(if running {
                            "Checking out…"
                        } else {
                            "Check out"
                        })
                        .disabled(running || !available)
                        .when(!available, |button| {
                            button.tooltip("Open a clone of this repository to check it out")
                        })
                        .on_click(
                            cx.listener(|this, _, window, cx| this.check_out_pull(window, cx)),
                        ),
                ),
            )
            .when_some(self.checkout.result.clone(), |column, (message, failed)| {
                column.child(
                    div()
                        .text_xs()
                        .text_color(if failed { danger } else { muted })
                        .child(message),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helm_backend::github::PullRef;

    fn pull(branch: &str, head: Option<&str>) -> Pull {
        let mut pr: Pull = serde_json::from_value(serde_json::json!({
            "number": 12, "title": "t", "state": "open"
        }))
        .expect("a pull request");
        pr.head = PullRef {
            r#ref: branch.into(),
            repo: head.map(|full_name| helm_backend::github::PullRefRepo {
                full_name: full_name.into(),
            }),
            ..Default::default()
        };
        pr
    }

    #[test]
    fn a_fork_gets_a_branch_named_after_the_pull_request() {
        for head in [Some("someone/r"), None] {
            let plan = plan("origin", "o/r", &pull("main", head)).expect("a plan");
            assert!(plan.fork);
            assert_eq!(
                (plan.branch.as_str(), plan.fetch.as_str()),
                ("pr-12", "pull/12/head")
            );
        }
    }

    #[test]
    fn a_branch_of_the_repository_keeps_its_name() {
        let plan = plan("origin", "o/r", &pull("topic/x", Some("O/R"))).expect("a plan");
        assert!(!plan.fork);
        assert_eq!(plan.from, "refs/remotes/origin/topic/x");
    }

    #[test]
    fn a_name_git_would_read_as_an_option_is_refused() {
        assert!(super::plan("origin", "o/r", &pull("--force", Some("o/r"))).is_err());
    }
}
