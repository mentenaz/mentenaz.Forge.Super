//! Asking for a review of the pull request on screen, and withdrawing it.

use super::pulls::tinted;
use super::*;

/// The state of the Reviewers section, forgotten when another pull request
/// is opened.
#[derive(Default)]
pub(super) struct ReviewerRequests {
    /// Who can be asked, once the list to pick from has been opened.
    picker: Option<Candidates>,
    /// A request or withdrawal on its way, by login.
    busy: Option<String>,
    error: Option<SharedString>,
}

enum Candidates {
    Loading,
    Loaded(Vec<String>),
    Failed(SharedString),
}

impl HelmPanel {
    /// Opens the list of who can be asked, or closes it.
    fn toggle_reviewer_picker(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.reviewers.picker.take().is_some() {
            return;
        }
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        self.reviewers.picker = Some(Candidates::Loading);
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                gh_get_collaborators(repo.owner.login, repo.name, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                // Closed again, or another account, while it loaded.
                if !this.is_current_state(&started) || this.reviewers.picker.is_none() {
                    return;
                }
                this.reviewers.picker = Some(match result {
                    Ok(people) => {
                        Candidates::Loaded(people.into_iter().map(|person| person.login).collect())
                    }
                    Err(error) => {
                        Candidates::Failed(format!("Could not list who to ask: {error}").into())
                    }
                });
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn set_review_request(&mut self, login: String, requested: bool, cx: &mut Context<Self>) {
        let (Some(repo), Some(number)) = (
            self.selected_repo.clone(),
            self.selected_pr.as_ref().map(|pr| pr.number),
        ) else {
            return;
        };
        if self.reviewers.busy.is_some() {
            return;
        }
        self.reviewers.busy = Some(login.clone());
        self.reviewers.error = None;
        cx.notify();
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let done = on_tokio(async move {
                gh_set_review_request(
                    &repo.owner.login,
                    &repo.name,
                    number,
                    &login,
                    requested,
                    &gh_state,
                )
                .await
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started)
                    || this.selected_pr.as_ref().map(|pr| pr.number) != Some(number)
                {
                    return;
                }
                this.reviewers.busy = None;
                match done {
                    Ok(()) => {
                        this.reviewers.picker = None;
                        this.refresh_pr(number, true, cx);
                    }
                    Err(error) => {
                        this.reviewers.error = Some(format!("Not changed: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Who has been asked and has not answered, and the way to ask another.
    pub(super) fn render_reviewers(&self, pr: &Pull, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let danger = theme.danger;
        let denied = self.denied(Need::Triage);
        let busy = self.reviewers.busy.clone();
        let asked: Vec<String> = pr
            .requested_reviewers
            .iter()
            .map(|user| user.login.clone())
            .collect();
        let author = pr.user.as_ref().map(|user| user.login.clone());

        v_flex()
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_xs().font_semibold().child("Reviewers"))
                    .child(
                        Button::new("helm-reviewer-add")
                            .ghost()
                            .xsmall()
                            .label(if self.reviewers.picker.is_some() {
                                "Cancel"
                            } else {
                                "Request review"
                            })
                            .disabled(denied.is_some())
                            .when_some(denied, |button, reason| button.tooltip(reason))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.toggle_reviewer_picker(cx)),
                            ),
                    ),
            )
            .when(asked.is_empty(), |column| {
                column.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("No review requested."),
                )
            })
            .children(asked.iter().enumerate().map(|(index, login)| {
                let withdrawn = login.clone();
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .child(tinted("Waiting", warning))
                    .child(div().flex_1().child(login.clone()))
                    .child(
                        Button::new(("helm-reviewer-remove", index))
                            .ghost()
                            .xsmall()
                            .label("Withdraw")
                            .disabled(denied.is_some() || busy.is_some())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_review_request(withdrawn.clone(), false, cx)
                            })),
                    )
            }))
            .when_some(self.reviewers.picker.as_ref(), |column, picker| {
                let note = |text: SharedString| div().text_xs().text_color(muted).child(text);
                match picker {
                    Candidates::Loading => column.child(note("Loading…".into())),
                    Candidates::Failed(error) => column.child(note(error.clone())),
                    Candidates::Loaded(people) => {
                        // The author cannot review their own, and nobody is
                        // asked twice.
                        let open: Vec<&String> = people
                            .iter()
                            .filter(|login| Some(*login) != author.as_ref())
                            .filter(|login| !asked.contains(login))
                            .collect();
                        if open.is_empty() {
                            return column
                                .child(note("Nobody else has access to this repository.".into()));
                        }
                        column.child(h_flex().flex_wrap().gap_1().children(
                            open.into_iter().enumerate().map(|(index, login)| {
                                let chosen = login.clone();
                                Button::new(("helm-reviewer-pick", index))
                                    .outline()
                                    .xsmall()
                                    .label(login.clone())
                                    .disabled(busy.is_some())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_review_request(chosen.clone(), true, cx)
                                    }))
                            }),
                        ))
                    }
                }
            })
            .when_some(self.reviewers.error.clone(), |column, error| {
                column.child(div().text_xs().text_color(danger).child(error))
            })
    }
}
