//! Running the failed checks of the pull request on screen again. Only
//! GitHub Actions can be asked to; other apps run their checks on their own.

use super::*;

/// The state of the button, forgotten when another pull request is opened.
#[derive(Default)]
pub(super) struct CheckRerun {
    sending: bool,
    error: Option<SharedString>,
}

/// The workflow run a check belongs to, from its page's address. `None` for
/// a check that is not an Actions job.
fn workflow_run(check: &CheckRun) -> Option<u64> {
    let (_, rest) = check.html_url.as_deref()?.split_once("/actions/runs/")?;
    rest.split('/').next()?.parse().ok()
}

fn has_failed(check: &CheckRun) -> bool {
    matches!(check.conclusion.as_deref(), Some("failure" | "timed_out"))
}

/// The workflow runs with a failed job that can be run again: GitHub only
/// takes a run once all of its jobs are done.
fn rerunnable(checks: &[CheckRun]) -> Vec<u64> {
    let mut runs: Vec<u64> = checks
        .iter()
        .filter(|check| has_failed(check))
        .filter_map(workflow_run)
        .filter(|run| {
            !checks
                .iter()
                .any(|check| workflow_run(check) == Some(*run) && check.status != "completed")
        })
        .collect();
    runs.sort_unstable();
    runs.dedup();
    runs
}

impl HelmPanel {
    fn rerun_failed_checks(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(number)) = (
            self.selected_repo.clone(),
            self.selected_pr.as_ref().map(|pr| pr.number),
        ) else {
            return;
        };
        let runs = rerunnable(&self.pr_checks);
        if runs.is_empty() || self.check_rerun.sending {
            return;
        }
        self.check_rerun = CheckRerun {
            sending: true,
            error: None,
        };
        cx.notify();
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let (asked, done) = on_tokio(async move {
                let mut asked = Vec::new();
                for run in runs {
                    if let Err(error) =
                        gh_rerun_failed_jobs(&repo.owner.login, &repo.name, run, &gh_state).await
                    {
                        return (asked, Err(error));
                    }
                    asked.push(run);
                }
                (asked, Ok(()))
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started)
                    || this.selected_pr.as_ref().map(|pr| pr.number) != Some(number)
                {
                    return;
                }
                this.check_rerun.sending = false;
                if let Err(error) = done {
                    log::warn!("helm_panel: re-running checks refused: {error}");
                    this.check_rerun.error = Some(format!("Not re-run: {error}").into());
                }
                // GitHub takes a moment to report them as queued. Showing it
                // now also starts the check for when they finish.
                for check in &mut this.pr_checks {
                    if has_failed(check)
                        && workflow_run(check).is_some_and(|run| asked.contains(&run))
                    {
                        check.status = "queued".into();
                        check.conclusion = None;
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// The button, when there is something to run again, and why the last try
    /// was refused.
    pub(super) fn render_check_rerun(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let error = self.check_rerun.error.clone();
        let sending = self.check_rerun.sending;
        let offered = sending || !rerunnable(&self.pr_checks).is_empty();
        if !offered && error.is_none() {
            return None;
        }
        let denied = self.denied(Need::Push);
        let danger = cx.theme().danger;
        Some(
            v_flex()
                .gap_1()
                .when(offered, |column| {
                    column.child(
                        h_flex().child(
                            Button::new("helm-pr-rerun")
                                .outline()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label(if sending {
                                    "Asking…"
                                } else {
                                    "Re-run failed"
                                })
                                .disabled(sending || denied.is_some())
                                .when_some(denied, |button, reason| button.tooltip(reason))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.rerun_failed_checks(cx)),
                                ),
                        ),
                    )
                })
                .when_some(error, |column, error| {
                    column.child(div().text_xs().text_color(danger).child(error))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(url: &str, status: &str, conclusion: Option<&str>) -> CheckRun {
        CheckRun {
            id: 0,
            name: "build".into(),
            status: status.into(),
            conclusion: conclusion.map(Into::into),
            html_url: Some(url.into()),
        }
    }

    #[test]
    fn only_finished_actions_runs_with_a_failure_are_run_again() {
        let job = "https://github.com/o/r/actions/runs/7/job/1";
        let other = "https://github.com/o/r/actions/runs/8/job/2";
        let app = "https://github.com/o/r/runs/3";
        let failed = check(job, "completed", Some("failure"));
        assert_eq!(rerunnable(&[failed.clone(), failed.clone()]), [7]);
        // Another job of the same run is still going.
        assert!(rerunnable(&[failed, check(job, "in_progress", None)]).is_empty());
        assert!(rerunnable(&[check(other, "completed", Some("success"))]).is_empty());
        assert!(rerunnable(&[check(app, "completed", Some("failure"))]).is_empty());
    }
}
