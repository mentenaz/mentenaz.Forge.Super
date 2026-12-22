//! Bringing the branch of the pull request on screen up to date with the
//! branch it is to be merged into.

use std::time::Duration;

use super::*;

/// Forgotten when another pull request is opened.
#[derive(Default)]
pub(super) struct BranchUpdate {
    /// Commits of the base branch that the pull request lacks.
    behind: u64,
    sending: bool,
    error: Option<SharedString>,
}

impl HelmPanel {
    pub(super) fn fetch_pr_behind(&mut self, number: u64, cx: &mut Context<Self>) {
        let (Some(repo), Some(pr)) = (self.selected_repo.clone(), self.selected_pr.as_ref()) else {
            return;
        };
        let (base, head) = (pr.base.r#ref.clone(), pr.head.sha.clone());
        if pr.number != number || pr.state != "open" || base.is_empty() || head.is_empty() {
            return;
        }
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let compared = on_tokio(async move {
                fetch_compare(&gh_state, &repo.owner.login, &repo.name, &base, &head).await
            })
            .await;
            // Only a button depends on it, so a failure just leaves it out.
            let Ok(compared) = compared else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.is_current_state(&started)
                    && this.selected_pr.as_ref().map(|pr| pr.number) == Some(number)
                {
                    this.branch_update.behind = compared.behind_by;
                    cx.notify();
                }
            })
            .log_err();
        })
        .detach();
    }

    fn update_pull_branch(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(pr)) = (self.selected_repo.clone(), self.selected_pr.clone()) else {
            return;
        };
        if self.branch_update.sending {
            return;
        }
        self.branch_update.sending = true;
        self.branch_update.error = None;
        cx.notify();
        let number = pr.number;
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let done = on_tokio(async move {
                gh_update_pull_branch(
                    &repo.owner.login,
                    &repo.name,
                    number,
                    &pr.head.sha,
                    &gh_state,
                )
                .await
            })
            .await;
            // GitHub accepts the request and merges a moment later.
            if done.is_ok() {
                cx.background_executor().timer(Duration::from_secs(4)).await;
            }
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started)
                    || this.selected_pr.as_ref().map(|pr| pr.number) != Some(number)
                {
                    return;
                }
                this.branch_update.sending = false;
                match done {
                    Ok(()) => {
                        this.branch_update.behind = 0;
                        this.refresh_pr(number, false, cx);
                        this.fetch_pr_commits(number, true, cx);
                    }
                    Err(error) => {
                        log::warn!("helm_panel: updating the branch refused: {error}");
                        this.branch_update.error = Some(format!("Not updated: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// The button, when the branch is behind.
    pub(super) fn render_branch_update(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let state = &self.branch_update;
        if state.behind == 0 {
            return None;
        }
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let count = match state.behind {
            1 => "1 commit behind the base branch".to_string(),
            count => format!("{count} commits behind the base branch"),
        };
        Some(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Button::new("helm-pr-update-branch")
                                .outline()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label(if state.sending {
                                    "Updating…"
                                } else {
                                    "Update branch"
                                })
                                .disabled(state.sending)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.update_pull_branch(cx)),
                                ),
                        )
                        .child(div().text_xs().text_color(muted).child(count)),
                )
                .when_some(state.error.clone(), |column, error| {
                    column.child(div().text_xs().text_color(danger).child(error))
                }),
        )
    }
}
