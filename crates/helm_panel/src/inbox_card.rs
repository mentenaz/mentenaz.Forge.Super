//! One inbox item as a card: what it is, whether it needs work, and what
//! GitHub knows about it, so the list can be read without opening anything.
//!
//! The list gives every row the same height, so a card is always three lines.

use chrono::{DateTime, Utc};
use gpui::Hsla;
use gpui_component::list::ListItem;
use helm_backend::github::{InboxChecks, InboxItem, InboxPull, InboxReview};

use super::*;

/// Labels shown on a card before the rest are counted.
const LABELS_SHOWN: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shown {
    ToReview,
    Assigned,
    Yours,
}

/// How hot an item is: the colour of its edge and of its verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heat {
    /// It needs work before it can go anywhere.
    Work,
    /// It waits on a check or on someone.
    Waiting,
    /// Nothing stands in the way.
    Ready,
    Quiet,
}

/// The one thing to know about a pull request, the most pressing first.
fn verdict(pull: &InboxPull, shown: Shown) -> (Heat, String) {
    let said = |heat, text: &str| (heat, text.to_string());
    if pull.draft {
        return said(Heat::Quiet, "Draft");
    }
    if pull.conflicts {
        return said(Heat::Work, "Conflicts");
    }
    if pull.checks == Some(InboxChecks::Failing) {
        return said(Heat::Work, "Checks failing");
    }
    if shown == Shown::ToReview {
        return said(Heat::Work, "Needs your review");
    }
    if pull.review == Some(InboxReview::ChangesRequested) {
        return said(Heat::Work, "Changes requested");
    }
    if pull.open_threads > 0 {
        let threads = counted(pull.open_threads, "open thread", "open threads");
        return (Heat::Work, threads);
    }
    if pull.checks == Some(InboxChecks::Running) {
        return said(Heat::Waiting, "Checks running");
    }
    match (pull.review, pull.checks) {
        (Some(InboxReview::Approved), _) => said(Heat::Ready, "Approved"),
        (Some(InboxReview::Required), _) => said(Heat::Waiting, "Waiting for review"),
        (_, Some(InboxChecks::Passing)) => said(Heat::Ready, "Checks passed"),
        _ => said(Heat::Quiet, "Open"),
    }
}

/// "today", "3 days ago": how long since `iso`, as of `now`.
pub(super) fn age(iso: &str, now: DateTime<Utc>) -> String {
    let Ok(then) = DateTime::parse_from_rfc3339(iso) else {
        return short_date(iso);
    };
    let days = (now - then.with_timezone(&Utc)).num_days().max(0) as u64;
    let ago = |count, one, many| format!("{} ago", counted(count, one, many));
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=13 => ago(days, "day", "days"),
        14..=59 => ago(days / 7, "week", "weeks"),
        60..=729 => ago(days / 30, "month", "months"),
        _ => ago(days / 365, "year", "years"),
    }
}

fn label_color(hex: &str, fallback: Hsla) -> Hsla {
    u32::from_str_radix(hex, 16).map_or(fallback, |value| gpui::rgb(value).into())
}

/// An icon and a few words, as one unbroken piece of the details line.
fn detail(icon: &'static str, color: Hsla, text: String) -> gpui::Div {
    h_flex()
        .flex_none()
        .gap_1()
        .items_center()
        .child(Icon::empty().path(icon).xsmall().text_color(color))
        .child(text)
}

pub(super) fn inbox_card(ix: usize, item: &InboxItem, shown: Shown, cx: &App) -> ListItem {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let now = Utc::now();
    let (heat, words) = match &item.pull {
        Some(pull) => verdict(pull, shown),
        None => (Heat::Quiet, "Issue".to_string()),
    };
    let edge = match heat {
        Heat::Work => theme.danger,
        Heat::Waiting => theme.warning,
        Heat::Ready => theme.success,
        Heat::Quiet => theme.border,
    };
    let badge = if heat == Heat::Quiet { muted } else { edge };
    let icon = if item.is_pull() {
        "icons/pull_request.svg"
    } else {
        "icons/circle.svg"
    };

    let author = item.issue.user.clone().filter(|_| shown != Shown::Yours);
    let place = format!("{} #{}", item.repository, item.issue.number);
    let times = format!(
        "updated {} · opened {}",
        age(&item.issue.updated_at, now),
        age(&item.issue.created_at, now),
    );

    // What GitHub knows beyond the verdict. What does not fit is cut off, so
    // the most telling comes first.
    let mut details = h_flex()
        .h_5()
        .gap_3()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_xs()
        .text_color(muted);
    if let Some(pull) = &item.pull {
        details = match pull.checks {
            Some(InboxChecks::Passing) => {
                details.child(detail("icons/check.svg", theme.success, "checks".into()))
            }
            Some(InboxChecks::Failing) => {
                details.child(detail("icons/x_circle.svg", theme.danger, "checks".into()))
            }
            Some(InboxChecks::Running) => details.child(detail(
                "icons/load_circle.svg",
                theme.warning,
                "checks".into(),
            )),
            None => details,
        };
        details = match pull.review {
            Some(InboxReview::Approved) => {
                details.child(detail("icons/check.svg", theme.success, "approved".into()))
            }
            Some(InboxReview::ChangesRequested) => {
                details.child(detail("icons/warning.svg", theme.danger, "changes".into()))
            }
            _ => details,
        };
        if pull.open_threads > 0 {
            let threads = pull.open_threads.to_string();
            details = details.child(detail("icons/thread.svg", theme.warning, threads));
        }
    }
    if item.issue.comments > 0 {
        let comments = item.issue.comments.to_string();
        details = details.child(detail("icons/chat.svg", muted, comments));
    }
    if let Some(pull) = &item.pull {
        details = details.child(
            h_flex()
                .flex_none()
                .gap_1()
                .child(
                    div()
                        .text_color(theme.success)
                        .child(format!("+{}", fmt_num(pull.additions))),
                )
                .child(
                    div()
                        .text_color(theme.danger)
                        .child(format!("−{}", fmt_num(pull.deletions))),
                )
                .child(counted(pull.files, "file", "files")),
        );
    }
    details = details.children(item.labels.iter().take(LABELS_SHOWN).map(|(name, hex)| {
        let color = label_color(hex, muted);
        Pill::custom(color.opacity(0.25), theme.foreground, color.opacity(0.6))
            .xsmall()
            .rounded_full()
            .flex_none()
            .child(name.clone())
    }));
    if item.labels.len() > LABELS_SHOWN {
        details = details.child(format!("+{}", item.labels.len() - LABELS_SHOWN));
    }
    if let Some(milestone) = &item.milestone {
        details = details.child(format!("Milestone: {milestone}"));
    }
    if !item.assignees.is_empty() && shown != Shown::Assigned {
        details = details.child(format!("Assigned: {}", item.assignees.join(", ")));
    }
    if let Some(pull) = &item.pull {
        details = details.child(format!("{} → {}", pull.head, pull.base));
    }

    ListItem::new(("helm-inbox", ix)).child(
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
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(item.issue.title.clone()),
                            )
                            .child(
                                Pill::custom(badge.opacity(0.2), badge, badge.opacity(0.3))
                                    .xsmall()
                                    .rounded_full()
                                    .flex_none()
                                    .child(words),
                            ),
                    )
                    .child(
                        h_flex()
                            .h_5()
                            .gap_1()
                            .items_center()
                            .min_w_0()
                            .text_xs()
                            .text_color(muted)
                            .when_some(author, |line, author| {
                                line.child(github_avatar(&author.avatar_url, &author.login, 16.))
                                    .child(div().flex_none().child(author.login))
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(format!("{place} · {times}")),
                            ),
                    )
                    .child(details),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_names_the_most_pressing_thing() {
        let pull = InboxPull {
            review: Some(InboxReview::Approved),
            checks: Some(InboxChecks::Failing),
            ..Default::default()
        };
        assert_eq!(verdict(&pull, Shown::Yours).0, Heat::Work);
        let ready = InboxPull {
            checks: Some(InboxChecks::Passing),
            ..pull
        };
        assert_eq!(
            verdict(&ready, Shown::Yours),
            (Heat::Ready, "Approved".to_string())
        );
        assert_eq!(verdict(&ready, Shown::ToReview).1, "Needs your review");
    }

    #[test]
    fn ages_read_as_people_say_them() {
        let now = DateTime::parse_from_rfc3339("2026-03-20T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(age("2026-03-20T01:00:00Z", now), "today");
        assert_eq!(age("2026-03-17T01:00:00Z", now), "3 days ago");
        assert_eq!(age("2026-02-20T12:00:00Z", now), "4 weeks ago");
    }
}
