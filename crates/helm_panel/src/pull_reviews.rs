//! The reviews submitted on a pull request: who approved or asked for
//! changes, and what they wrote with it.

use helm_backend::github::PullReview;

use super::pulls::tinted;
use super::*;

/// Who currently approves and who asks for changes, each in the order they
/// first did either. Only a reviewer's latest verdict counts: a later comment
/// leaves it standing, and a dismissal takes it away.
fn verdicts(reviews: &[PullReview]) -> (Vec<String>, Vec<String>) {
    let mut latest: Vec<(&str, Option<bool>)> = Vec::new();
    for review in reviews {
        let approves = match review.state.as_str() {
            "APPROVED" => Some(true),
            "CHANGES_REQUESTED" => Some(false),
            "DISMISSED" => None,
            _ => continue,
        };
        let login = author(review);
        match latest.iter_mut().find(|(known, _)| *known == login) {
            Some(entry) => entry.1 = approves,
            None => latest.push((login, approves)),
        }
    }
    let of = |wanted: bool| {
        latest
            .iter()
            .filter(|(_, approves)| *approves == Some(wanted))
            .map(|(login, _)| login.to_string())
            .collect()
    };
    (of(true), of(false))
}

fn author(review: &PullReview) -> &str {
    review
        .user
        .as_ref()
        .map_or("unknown", |user| user.login.as_str())
}

/// Whether a review has something of its own to show. GitHub files every line
/// comment and reply under a review too, with no summary and no verdict, and
/// keeps an unsubmitted one as pending.
fn is_shown(review: &PullReview) -> bool {
    match review.state.as_str() {
        "PENDING" => false,
        "COMMENTED" => review
            .body
            .as_deref()
            .is_some_and(|body| !body.trim().is_empty()),
        _ => true,
    }
}

impl HelmPanel {
    /// Asks GitHub for the reviews of pull request `number`. `quiet` is for
    /// the background check: a failure then leaves the screen as it is.
    pub(super) fn fetch_pr_reviews(&mut self, number: u64, quiet: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                gh_list_pull_reviews(&repo.owner.login, &repo.name, number, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started)
                    || this.selected_pr.as_ref().map(|pr| pr.number) != Some(number)
                {
                    return;
                }
                match result {
                    Ok(reviews) => {
                        this.pr_reviews = reviews;
                        this.pr_reviews_error = None;
                    }
                    Err(_) if quiet => {}
                    Err(error) => {
                        this.pr_reviews_error =
                            Some(format!("The reviews could not be loaded: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// The Reviews section of a pull request, or nothing when there are none.
    pub(super) fn render_reviews(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let (success, danger) = (theme.success, theme.danger);
        if let Some(error) = &self.pr_reviews_error {
            return Some(
                v_flex()
                    .p_3()
                    .child(div().text_xs().text_color(muted).child(error.clone())),
            );
        }
        let shown: Vec<&PullReview> = self
            .pr_reviews
            .iter()
            .filter(|review| is_shown(review))
            .collect();
        if shown.is_empty() {
            return None;
        }
        let (approved, changes) = verdicts(&self.pr_reviews);

        Some(
            v_flex()
                .p_3()
                .gap_2()
                .child(div().text_xs().font_semibold().child("Reviews"))
                .when(!changes.is_empty(), |column| {
                    column.child(
                        div()
                            .text_xs()
                            .text_color(danger)
                            .child(format!("Changes requested by {}", changes.join(", "))),
                    )
                })
                .when(!approved.is_empty(), |column| {
                    column.child(
                        div()
                            .text_xs()
                            .text_color(success)
                            .child(format!("Approved by {}", approved.join(", "))),
                    )
                })
                .children(shown.into_iter().map(|review| {
                    let (label, color) = match review.state.as_str() {
                        "APPROVED" => ("Approved", success),
                        "CHANGES_REQUESTED" => ("Changes requested", danger),
                        "DISMISSED" => ("Dismissed", muted),
                        _ => ("Commented", muted),
                    };
                    // `2026-01-31T10:00:00Z`: the date is enough.
                    let date = review
                        .submitted_at
                        .as_deref()
                        .and_then(|at| at.get(..10))
                        .unwrap_or_default()
                        .to_string();
                    let url = review.html_url.clone();
                    let body = review
                        .body
                        .as_deref()
                        .filter(|body| !body.trim().is_empty());
                    v_flex()
                        .gap_1()
                        .pt_2()
                        .border_t_1()
                        .border_color(border)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .text_xs()
                                .child(tinted(label, color))
                                .child(div().font_semibold().child(author(review).to_string()))
                                .child(div().text_color(muted).child(date))
                                .child(div().flex_1())
                                .child(
                                    Button::new(("helm-review-browser", review.id))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ExternalLink)
                                        .tooltip("Open in Browser")
                                        .on_click(move |_, _, cx| cx.open_url(&url)),
                                ),
                        )
                        .when_some(body, |column, body| {
                            column.child(div().text_sm().child(markdown(with_emojis(body))))
                        })
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn review(login: &str, state: &str, body: &str) -> PullReview {
        serde_json::from_value(json!({
            "id": 1,
            "user": { "login": login },
            "state": state,
            "body": body,
        }))
        .expect("a review the backend's type accepts")
    }

    #[test]
    fn the_latest_verdict_counts_and_a_comment_leaves_it() {
        let (approved, changes) = verdicts(&[
            review("ana", "CHANGES_REQUESTED", ""),
            review("ben", "APPROVED", ""),
            review("ana", "APPROVED", ""),
            review("ana", "COMMENTED", "One more thing"),
            review("cas", "CHANGES_REQUESTED", ""),
        ]);
        assert_eq!(approved, ["ana", "ben"]);
        assert_eq!(changes, ["cas"]);
    }

    #[test]
    fn a_dismissal_takes_the_verdict_away() {
        let (approved, changes) = verdicts(&[
            review("ana", "APPROVED", ""),
            review("ana", "DISMISSED", ""),
        ]);
        assert!(approved.is_empty() && changes.is_empty());
    }

    #[test]
    fn line_comments_and_unsent_reviews_are_not_listed() {
        assert!(!is_shown(&review("ana", "COMMENTED", " ")));
        assert!(!is_shown(&review("ana", "PENDING", "Draft")));
        assert!(is_shown(&review("ana", "COMMENTED", "Looks fine")));
        assert!(is_shown(&review("ana", "APPROVED", "")));
    }
}
