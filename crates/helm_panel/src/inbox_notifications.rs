//! The inbox's Notifications tab: what has happened since the account last
//! looked, why it was told, and marking it read.

use gpui_component::list::ListItem;
use helm_backend::github::{
    GhNotification, gh_get_notifications, gh_mark_all_notifications_read, gh_mark_notification_read,
};

use super::*;

/// As many as one request brings.
const FETCHED: u64 = 50;

#[derive(Default)]
pub(super) struct Notifications {
    pub(super) items: Vec<GhNotification>,
    state: LoadState,
    error: String,
    error_link: Option<ErrorLink>,
    /// When `items` arrived; `None` until they first have.
    loaded_at: Option<Instant>,
    loading: bool,
}

impl Notifications {
    pub(super) fn unread(&self) -> u64 {
        self.items.iter().filter(|one| one.unread).count() as u64
    }

    /// The line under the tab's card.
    pub(super) fn summary(&self) -> String {
        if self.loaded_at.is_none() {
            return match self.state {
                LoadState::Error => "Could not be loaded".into(),
                _ => "Loading…".into(),
            };
        }
        match self.unread() {
            0 => "Nothing unread".into(),
            // There may be more than were fetched.
            FETCHED => format!("{FETCHED}+ unread"),
            unread => format!("{unread} unread"),
        }
    }

    pub(super) fn status(&self) -> ListStatus<HelmPanel> {
        ListStatus {
            state: self.state,
            error: self.error.clone(),
            error_link: self.error_link.clone(),
            is_empty: self.items.is_empty(),
            refreshing: false,
            pager: None,
        }
    }
}

/// Why GitHub sent it, as it reads on a card.
pub(super) fn reason(reason: &str) -> String {
    match reason {
        "mention" => "Mentioned you",
        "team_mention" => "Mentioned your team",
        "review_requested" => "Review requested",
        "approval_requested" => "Approval requested",
        "assign" => "Assigned to you",
        "author" => "On yours",
        "comment" => "Reply",
        "ci_activity" => "Checks",
        "state_change" => "You changed it",
        "subscribed" => "Watching",
        "manual" => "Subscribed",
        "security_alert" => "Security alert",
        other => return other.replace('_', " "),
    }
    .to_string()
}

pub(super) fn notification_card(
    ix: usize,
    notification: &GhNotification,
    panel: WeakEntity<HelmPanel>,
    cx: &App,
) -> ListItem {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let unread = notification.unread;
    let edge = if unread { theme.primary } else { theme.border };
    let badge = if unread { theme.primary } else { muted };
    let icon = match notification.subject.kind.as_str() {
        "PullRequest" => "icons/pull_request.svg",
        "Issue" => "icons/circle.svg",
        "CheckSuite" => "icons/warning.svg",
        "Discussion" => "icons/chat.svg",
        _ => "icons/thread.svg",
    };
    let number = notification
        .subject_id()
        .filter(|_| matches!(notification.subject.kind.as_str(), "PullRequest" | "Issue"))
        .map(|number| format!(" #{number}"))
        .unwrap_or_default();
    let place = format!(
        "{}{number} · {}",
        notification.repository.full_name,
        inbox_card::age(&notification.updated_at, chrono::Utc::now()),
    );
    let id = notification.id.clone();

    ListItem::new(("helm-notification", ix)).child(
        h_flex()
            .w_full()
            .min_w_0()
            .items_stretch()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(div().w_1().flex_none().bg(edge))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .p_2()
                    .child(
                        h_flex()
                            .h_5()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::empty()
                                    .path(icon)
                                    .xsmall()
                                    .flex_none()
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .when(unread, |title| title.font_semibold())
                                    .text_color(if unread { theme.foreground } else { muted })
                                    .child(notification.subject.title.clone()),
                            )
                            .child(
                                Pill::custom(badge.opacity(0.2), badge, badge.opacity(0.3))
                                    .xsmall()
                                    .rounded_full()
                                    .flex_none()
                                    .child(reason(&notification.reason)),
                            ),
                    )
                    .child(
                        h_flex()
                            .h_5()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .min_w_0()
                            .text_xs()
                            .text_color(muted)
                            .child(div().min_w_0().truncate().child(place))
                            .when(unread, |line| {
                                line.child(
                                    Button::new(("helm-notification-read", ix))
                                        .ghost()
                                        .xsmall()
                                        .flex_none()
                                        .label("Mark read")
                                        .on_click(move |_, _, cx| {
                                            // Not also a click on the card.
                                            cx.stop_propagation();
                                            panel
                                                .update(cx, |panel, cx| {
                                                    panel.mark_notification_read(id.clone(), cx)
                                                })
                                                .log_err();
                                        }),
                                )
                            }),
                    ),
            ),
    )
}

impl HelmPanel {
    /// Asks GitHub for the notifications. Unless `force`d, a recent answer is
    /// kept.
    pub(super) fn load_notifications(&mut self, force: bool, cx: &mut Context<Self>) {
        let notifications = &mut self.inbox.notifications;
        let fresh = notifications
            .loaded_at
            .is_some_and(|at| at.elapsed() < inbox::STALE_AFTER);
        if self.user.is_none() || notifications.loading || (fresh && !force) {
            return;
        }
        notifications.loading = true;
        if notifications.loaded_at.is_none() {
            notifications.state = LoadState::Loading;
        }
        cx.notify();
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { gh_get_notifications(&gh_state).await }).await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started) {
                    return;
                }
                let notifications = &mut this.inbox.notifications;
                notifications.loading = false;
                match result {
                    Ok(items) => {
                        notifications.items = items;
                        notifications.loaded_at = Some(Instant::now());
                        notifications.state = LoadState::Idle;
                    }
                    Err(error) => {
                        notifications.state = LoadState::Error;
                        notifications.error_link = error.link();
                        notifications.error = error.to_string();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Marks one as read, on screen at once and then on GitHub.
    pub(super) fn mark_notification_read(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(one) = self
            .inbox
            .notifications
            .items
            .iter_mut()
            .find(|one| one.id == id && one.unread)
        else {
            return;
        };
        one.unread = false;
        cx.notify();
        let gh_state = self.gh_state.clone();
        self.send_read(
            on_tokio(async move { gh_mark_notification_read(&id, &gh_state).await }),
            cx,
        );
    }

    pub(super) fn mark_all_notifications_read(&mut self, cx: &mut Context<Self>) {
        let items = &mut self.inbox.notifications.items;
        let Some(until) = items.iter().map(|one| one.updated_at.clone()).max() else {
            return;
        };
        for one in items {
            one.unread = false;
        }
        cx.notify();
        let gh_state = self.gh_state.clone();
        self.send_read(
            on_tokio(async move { gh_mark_all_notifications_read(&until, &gh_state).await }),
            cx,
        );
    }

    /// Says so if GitHub did not take a mark, and asks again what is unread.
    pub(super) fn send_read(
        &mut self,
        sent: impl Future<Output = Result<(), GhError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        let started = self.gh_state.clone();
        cx.spawn(async move |this, cx| {
            let Err(error) = sent.await else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.is_current_state(&started) {
                    this.inbox.open_error = Some(error.to_string().into());
                    this.load_notifications(true, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens what a notification is about, in Helm where it has a screen for
    /// it, and marks it read as opening it on GitHub would.
    pub(super) fn open_notification(
        &mut self,
        notification: GhNotification,
        cx: &mut Context<Self>,
    ) {
        let Some((owner, name)) = notification.repository() else {
            return;
        };
        let (owner, name) = (owner.to_string(), name.to_string());
        self.mark_notification_read(notification.id.clone(), cx);
        let number = notification
            .subject_id()
            .and_then(|id| id.parse::<u64>().ok());
        let target = match (notification.subject.kind.as_str(), number) {
            ("PullRequest", Some(number)) => inbox::Target::Pull(number),
            ("Issue", Some(number)) => inbox::Target::Issue(number, None),
            ("CheckSuite", _) => inbox::Target::Section(HelmScreen::WorkflowRuns),
            ("Release", _) => inbox::Target::Section(HelmScreen::Releases),
            (kind, _) => {
                let page = match (kind, notification.subject_id()) {
                    ("Discussion", _) => "/discussions".to_string(),
                    ("Commit", Some(hash)) => format!("/commit/{hash}"),
                    _ => String::new(),
                };
                cx.open_url(&format!("https://github.com/{owner}/{name}{page}"));
                return;
            }
        };
        self.open_from_inbox(owner, name, target, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::reason;

    #[test]
    fn reasons_read_as_words() {
        assert_eq!(reason("ci_activity"), "Checks");
        assert_eq!(reason("invitation"), "invitation");
    }
}
