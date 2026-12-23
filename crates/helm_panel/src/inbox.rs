//! What is waiting on the account, across every repository: reviews asked of
//! it, what is assigned to it, and its own open pull requests.

use gpui_component::tab::{Tab, TabBar, TabVariant};
use helm_backend::github::{Inbox as GhInbox, InboxItem, InboxMatches, gh_get_inbox, gh_get_repo};

use super::*;

/// The home page asks again when what it has is older than this. GitHub
/// allows few searches a minute.
const STALE_AFTER: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Inbox {
    found: GhInbox,
    /// The tab showing, in the order of [`TABS`].
    tab: usize,
    state: LoadState,
    error: String,
    error_link: Option<ErrorLink>,
    /// When `found` arrived; `None` until it first has.
    loaded_at: Option<Instant>,
    loading: bool,
    /// An item is being opened, so a second click does not open another.
    opening: bool,
    open_error: Option<SharedString>,
}

const TABS: [(&str, &str); 3] = [
    ("To review", "Nobody is waiting for your review"),
    ("Assigned", "Nothing is assigned to you"),
    ("Yours", "You have no open pull requests"),
];

impl Inbox {
    fn matches(&self, tab: usize) -> &InboxMatches {
        match tab {
            0 => &self.found.review_requested,
            1 => &self.found.assigned,
            _ => &self.found.yours,
        }
    }

    /// Which of the tabs is showing, which decides what a card leads with.
    pub(super) fn tab(&self) -> inbox_card::Shown {
        match self.tab {
            0 => inbox_card::Shown::ToReview,
            1 => inbox_card::Shown::Assigned,
            _ => inbox_card::Shown::Yours,
        }
    }

    pub(super) fn shown(&self) -> &InboxMatches {
        self.matches(self.tab)
    }

    /// The line under the home page's Inbox card.
    pub(super) fn summary(&self) -> String {
        if self.loaded_at.is_none() {
            return match self.state {
                LoadState::Error => "Could not be loaded".into(),
                _ => "Loading…".into(),
            };
        }
        summary(
            self.found.review_requested.total_count,
            self.found.assigned.total_count,
            self.found.yours.total_count,
        )
    }
}

fn summary(to_review: u64, assigned: u64, yours: u64) -> String {
    let parts: Vec<String> = [
        (to_review, "to review"),
        (assigned, "assigned"),
        (yours, "yours"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, what)| format!("{count} {what}"))
    .collect();
    if parts.is_empty() {
        "Nothing waiting for you".into()
    } else {
        parts.join(" · ")
    }
}

impl HelmPanel {
    /// Asks GitHub what is waiting. Unless `force`d, a recent answer is
    /// kept. What is on screen stays there while the new one is fetched.
    pub(super) fn load_inbox(&mut self, force: bool, cx: &mut Context<Self>) {
        let fresh = self
            .inbox
            .loaded_at
            .is_some_and(|at| at.elapsed() < STALE_AFTER);
        if self.user.is_none() || self.inbox.loading || (fresh && !force) {
            return;
        }
        self.inbox.loading = true;
        if self.inbox.loaded_at.is_none() {
            self.inbox.state = LoadState::Loading;
        }
        cx.notify();
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { gh_get_inbox(&gh_state).await }).await;
            this.update(cx, |this, cx| {
                // The account was switched meanwhile.
                if !this.is_current_state(&started) {
                    return;
                }
                this.inbox.loading = false;
                match result {
                    Ok(found) => {
                        this.inbox.found = found;
                        this.inbox.loaded_at = Some(Instant::now());
                        this.inbox.state = LoadState::Idle;
                    }
                    Err(error) => {
                        this.inbox.state = LoadState::Error;
                        this.inbox.error_link = error.link();
                        this.inbox.error = error.to_string();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens an item's own screen, after fetching its repository (and, for a
    /// pull request, the pull request), which a search result does not carry.
    pub(super) fn open_inbox_item(&mut self, item: InboxItem, cx: &mut Context<Self>) {
        let Some((owner, name)) = item.repository() else {
            return;
        };
        if self.inbox.opening {
            return;
        }
        let (owner, name) = (owner.to_string(), name.to_string());
        self.inbox.opening = true;
        self.inbox.open_error = None;
        cx.notify();
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let number = item.issue.number;
            let is_pull = item.is_pull();
            let result = on_tokio(async move {
                let repo = gh_get_repo(owner.clone(), name.clone(), &gh_state).await?;
                let pull = if is_pull {
                    Some(gh_get_pull(owner, name, number, &gh_state).await?)
                } else {
                    None
                };
                Ok::<_, GhError>((repo, pull))
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started) {
                    return;
                }
                this.inbox.opening = false;
                // The user went elsewhere while it loaded.
                if this.screen != HelmScreen::Inbox {
                    return;
                }
                match result {
                    Ok((repo, pull)) => {
                        this.selected_repo = Some(repo);
                        match pull {
                            Some(pull) => this.open_pr_detail(pull, cx),
                            None => this.open_issue_detail(item.issue, cx),
                        }
                    }
                    Err(error) => {
                        this.inbox.open_error = Some(error.to_string().into());
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_inbox(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let muted_foreground = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let shown = self.inbox.shown();
        let listed = shown.items.len() as u64;

        let header = v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        TabBar::new("helm-inbox-tabs")
                            .with_variant(TabVariant::Underline)
                            .xsmall()
                            .selected_index(self.inbox.tab)
                            .children(TABS.iter().enumerate().map(|(tab, (label, _))| {
                                let count = self.inbox.matches(tab).total_count;
                                Tab::new().label(if self.inbox.loaded_at.is_some() {
                                    format!("{label} {count}")
                                } else {
                                    label.to_string()
                                })
                            }))
                            .on_click(cx.listener(|this, tab: &usize, _, cx| {
                                this.inbox.tab = *tab;
                                this.inbox.open_error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("helm-inbox-refresh")
                            .ghost()
                            .xsmall()
                            .label(if self.inbox.loading {
                                "Refreshing…"
                            } else {
                                "Refresh"
                            })
                            .disabled(self.inbox.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load_inbox(true, cx))),
                    ),
            )
            .when(self.inbox.opening, |header| {
                header.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Spinner::new().small())
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted_foreground)
                                .child("Opening…"),
                        ),
                )
            })
            .when_some(self.inbox.open_error.clone(), |header, error| {
                header.child(div().text_xs().text_color(danger).child(error))
            })
            .when(shown.total_count > listed && listed > 0, |header| {
                header.child(div().text_xs().text_color(muted_foreground).child(format!(
                    "Showing the {listed} most recently updated of {}",
                    shown.total_count
                )))
            });

        let (_, empty) = TABS[self.inbox.tab.min(TABS.len() - 1)];
        self.list_screen(
            ListStatus {
                state: self.inbox.state,
                error: self.inbox.error.clone(),
                error_link: self.inbox.error_link.clone(),
                is_empty: shown.items.is_empty(),
                refreshing: false,
                pager: None,
            },
            &self.inbox_list,
            Some(header.into_any_element()),
            ListLabels {
                loading: "Loading your inbox…",
                error: "Failed to load your inbox",
                empty,
            },
            |this, cx| this.load_inbox(true, cx),
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::summary;

    #[test]
    fn the_card_names_only_what_there_is() {
        assert_eq!(summary(0, 0, 0), "Nothing waiting for you");
        assert_eq!(summary(2, 0, 1), "2 to review · 1 yours");
    }
}
