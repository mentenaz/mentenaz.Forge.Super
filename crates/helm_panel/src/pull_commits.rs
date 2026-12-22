//! The commits of the pull request on screen.

use helm_backend::github::GhError;

use super::*;

/// How many are listed before asking for the rest.
const SHOWN: usize = 10;

/// The commits section, forgotten when another pull request is opened.
#[derive(Default)]
pub(super) struct PullCommits {
    commits: Vec<PullCommit>,
    error: Option<SharedString>,
    all: bool,
}

/// The first line of a commit message.
fn subject(message: &str) -> &str {
    message.lines().next().unwrap_or_default()
}

impl HelmPanel {
    /// Asks GitHub for the commits of pull request `number`. `quiet` is for
    /// the background check: a failure then leaves the screen as it is.
    pub(super) fn fetch_pr_commits(&mut self, number: u64, quiet: bool, cx: &mut Context<Self>) {
        // New commits are what changes how far behind the branch is.
        self.fetch_pr_behind(number, cx);
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let result: Result<Vec<PullCommit>, GhError> = on_tokio(async move {
                gh_list_pull_commits(&repo.owner.login, &repo.name, number, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started)
                    || this.selected_pr.as_ref().map(|pr| pr.number) != Some(number)
                {
                    return;
                }
                match result {
                    Ok(commits) => {
                        this.commits_of_pr.commits = commits;
                        this.commits_of_pr.error = None;
                    }
                    Err(_) if quiet => {}
                    Err(error) => {
                        this.commits_of_pr.error =
                            Some(format!("The commits could not be loaded: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// The Commits section, or nothing until there is something to say.
    pub(super) fn render_pr_commits(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let state = &self.commits_of_pr;
        if let Some(error) = &state.error {
            return Some(
                v_flex()
                    .p_3()
                    .child(div().text_xs().text_color(muted).child(error.clone())),
            );
        }
        let count = state.commits.len();
        if count == 0 {
            return None;
        }
        let shown = if state.all { count } else { count.min(SHOWN) };
        // Oldest first, as on GitHub; the newest are the ones to keep in view.
        let hidden = count - shown;

        Some(
            v_flex()
                .p_3()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .child(format!("Commits ({count})")),
                )
                .when(count > SHOWN, |column| {
                    column.child(
                        h_flex().child(
                            Button::new("helm-pr-commits-all")
                                .ghost()
                                .xsmall()
                                .label(if state.all {
                                    "Show fewer".to_string()
                                } else {
                                    format!("Show {hidden} earlier")
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.commits_of_pr.all = !this.commits_of_pr.all;
                                    cx.notify();
                                })),
                        ),
                    )
                })
                .children(
                    state
                        .commits
                        .iter()
                        .enumerate()
                        .skip(hidden)
                        .map(|(index, commit)| {
                            let signature = commit.commit.author.as_ref();
                            let author = commit.author.as_ref().map_or_else(
                                || signature.map_or_else(String::new, |by| by.name.clone()),
                                |user| user.login.clone(),
                            );
                            // `2026-01-31T10:00:00Z`: the date is enough.
                            let date = signature
                                .and_then(|by| by.date.get(..10))
                                .unwrap_or_default();
                            let short_sha: String = commit.sha.chars().take(7).collect();
                            let url = commit.html_url.clone();
                            v_flex()
                                .id(("helm-pr-commit", index))
                                .px_1()
                                .py_0p5()
                                .rounded_md()
                                .cursor_pointer()
                                .hover(|row| row.bg(hover))
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .child(subject(&commit.commit.message).to_string()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(format!("{short_sha} · {author} · {date}")),
                                )
                                .on_click(move |_, _, cx| cx.open_url(&url))
                        }),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_line_of_a_message_is_listed() {
        assert_eq!(subject("Fix the thing\n\nBecause."), "Fix the thing");
        assert_eq!(subject(""), "");
    }
}
