//! The list behind the title bar's bell. Anything with an [`App`] can [`push`]
//! to it; views redraw through `cx.observe_global::<Notifications>`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, Global, SharedString, Window};
use settings::{RegisterSetting, Settings, SettingsStore};

/// The oldest are dropped beyond this.
pub const MAX_NOTIFICATIONS: usize = 50;

type OpenHandler = Arc<dyn Fn(&mut Window, &mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Info,
    Success,
    Error,
}

/// Where one came from: the heading it is listed under, and what can be
/// switched off in settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Tasks,
    Scripts,
    Database,
    Forge,
    GitHub,
}

impl Source {
    pub fn title(self) -> &'static str {
        match self {
            Source::Tasks => "Tasks",
            Source::Scripts => "Scripts",
            Source::Database => "Database",
            Source::Forge => "Forge",
            Source::GitHub => "GitHub",
        }
    }
}

#[derive(RegisterSetting)]
struct BellSettings {
    tasks: bool,
    scripts: bool,
    database: bool,
    forge: bool,
    github_reviews: bool,
    github_mentions: bool,
    github_assignments: bool,
    github_checks: bool,
    github_activity: bool,
}

impl Settings for BellSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let bell = content.notification_bell.clone().unwrap_or_default();
        BellSettings {
            tasks: bell.tasks.unwrap_or(true),
            scripts: bell.scripts.unwrap_or(true),
            database: bell.database.unwrap_or(true),
            forge: bell.forge.unwrap_or(true),
            github_reviews: bell.github_reviews.unwrap_or(true),
            github_mentions: bell.github_mentions.unwrap_or(true),
            github_assignments: bell.github_assignments.unwrap_or(true),
            github_checks: bell.github_checks.unwrap_or(true),
            github_activity: bell.github_activity.unwrap_or(true),
        }
    }
}

fn is_listed(source: Source, cx: &App) -> bool {
    // Tests of other crates may have no settings at all.
    if !cx.has_global::<SettingsStore>() {
        return true;
    }
    BellSettings::try_get(cx).is_none_or(|settings| match source {
        Source::Tasks => settings.tasks,
        Source::Scripts => settings.scripts,
        Source::Database => settings.database,
        Source::Forge => settings.forge,
        Source::GitHub => {
            settings.github_reviews
                || settings.github_mentions
                || settings.github_assignments
                || settings.github_checks
                || settings.github_activity
        }
    })
}

/// Whether GitHub notifications sent for `reason` (the API's `reason` field)
/// are switched on.
pub fn lists_github_reason(reason: &str, cx: &App) -> bool {
    if !cx.has_global::<SettingsStore>() {
        return true;
    }
    BellSettings::try_get(cx).is_none_or(|settings| match reason {
        "review_requested" | "approval_requested" => settings.github_reviews,
        "mention" | "team_mention" => settings.github_mentions,
        "assign" => settings.github_assignments,
        "ci_activity" => settings.github_checks,
        _ => settings.github_activity,
    })
}

/// A notification that has not been added yet.
pub struct Notification {
    source: Source,
    kind: Kind,
    title: SharedString,
    detail: Option<SharedString>,
    on_open: Option<OpenHandler>,
    key: Option<SharedString>,
    age: Duration,
}

impl Notification {
    pub fn new(source: Source, kind: Kind, title: impl Into<SharedString>) -> Self {
        Self {
            source,
            kind,
            title: title.into(),
            detail: None,
            on_open: None,
            key: None,
            age: Duration::ZERO,
        }
    }

    /// Names the thing it is about. A later one from the same source with the
    /// same key replaces it, and [`retract`] takes it away.
    pub fn key(mut self, key: impl Into<SharedString>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// How long ago it happened, when that was before now.
    pub fn age(mut self, age: Duration) -> Self {
        self.age = age;
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// What clicking it does.
    pub fn on_open(mut self, on_open: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open = Some(Arc::new(on_open));
        self
    }
}

#[derive(Clone)]
pub struct Entry {
    /// Stays with the entry, so dismissing one cannot hit another that has
    /// arrived in the meantime.
    pub id: u64,
    pub source: Source,
    pub kind: Kind,
    pub title: SharedString,
    pub detail: Option<SharedString>,
    pub on_open: Option<OpenHandler>,
    pub at: Instant,
    pub unread: bool,
    key: Option<SharedString>,
}

/// Newest first.
#[derive(Default)]
pub struct Notifications {
    entries: Vec<Entry>,
    next_id: u64,
}

impl Global for Notifications {}

impl Notifications {
    /// The same thing again moves to the top instead of being listed twice.
    fn add(&mut self, notification: Notification) {
        self.entries.retain(|entry| {
            if entry.source != notification.source {
                return true;
            }
            match &notification.key {
                Some(key) => entry.key.as_ref() != Some(key),
                None => {
                    entry.kind != notification.kind
                        || entry.title != notification.title
                        || entry.detail != notification.detail
                }
            }
        });
        self.next_id += 1;
        self.entries.insert(
            0,
            Entry {
                id: self.next_id,
                source: notification.source,
                kind: notification.kind,
                title: notification.title,
                detail: notification.detail,
                on_open: notification.on_open,
                at: Instant::now()
                    .checked_sub(notification.age)
                    .unwrap_or_else(Instant::now),
                unread: true,
                key: notification.key,
            },
        );
        self.entries.truncate(MAX_NOTIFICATIONS);
    }
}

pub fn push(notification: Notification, cx: &mut App) {
    if !is_listed(notification.source, cx) {
        return;
    }
    cx.default_global::<Notifications>().add(notification);
}

pub fn dismiss(id: u64, cx: &mut App) {
    cx.default_global::<Notifications>()
        .entries
        .retain(|entry| entry.id != id);
}

/// Takes away the entry `source` listed under `key`, if it is still there.
pub fn retract(source: Source, key: &str, cx: &mut App) {
    let listed = |entry: &Entry| entry.source == source && entry.key.as_deref() == Some(key);
    if !cx
        .try_global::<Notifications>()
        .is_some_and(|list| list.entries.iter().any(listed))
    {
        return;
    }
    cx.default_global::<Notifications>()
        .entries
        .retain(|entry| !listed(entry));
}

pub fn clear(cx: &mut App) {
    cx.default_global::<Notifications>().entries.clear();
}

pub fn mark_all_read(cx: &mut App) {
    let has_unread = cx
        .try_global::<Notifications>()
        .is_some_and(|list| list.entries.iter().any(|entry| entry.unread));
    if !has_unread {
        return;
    }
    for entry in &mut cx.default_global::<Notifications>().entries {
        entry.unread = false;
    }
}

/// The entries whose source is switched on, newest first.
pub fn all(cx: &App) -> Vec<Entry> {
    cx.try_global::<Notifications>()
        .map_or_else(Vec::new, |list| {
            list.entries
                .iter()
                .filter(|entry| is_listed(entry.source, cx))
                .cloned()
                .collect()
        })
}

pub fn unread_count(cx: &App) -> usize {
    all(cx).iter().filter(|entry| entry.unread).count()
}

/// `entries` under their sources. The source with the newest entry comes first,
/// and each keeps the order it was given.
pub fn grouped(entries: Vec<Entry>) -> Vec<(Source, Vec<Entry>)> {
    let mut groups: Vec<(Source, Vec<Entry>)> = Vec::new();
    for entry in entries {
        match groups
            .iter_mut()
            .find(|(source, _)| *source == entry.source)
        {
            Some((_, group)) => group.push(entry),
            None => groups.push((entry.source, vec![entry])),
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(list: &Notifications) -> Vec<&str> {
        list.entries.iter().map(|e| e.title.as_ref()).collect()
    }

    #[test]
    fn newest_first_and_repeats_move_up_instead_of_piling_up() {
        let mut list = Notifications::default();
        list.add(Notification::new(Source::Tasks, Kind::Error, "build"));
        list.add(Notification::new(Source::Tasks, Kind::Info, "other"));
        list.add(Notification::new(Source::Tasks, Kind::Error, "build"));
        assert_eq!(titles(&list), ["build", "other"]);

        // A different outcome of the same thing is its own entry.
        list.add(Notification::new(Source::Tasks, Kind::Success, "build"));
        assert_eq!(titles(&list), ["build", "build", "other"]);
    }

    #[test]
    fn ids_are_not_reused_and_the_list_is_capped() {
        let mut list = Notifications::default();
        for n in 0..MAX_NOTIFICATIONS + 5 {
            list.add(Notification::new(Source::Tasks, Kind::Info, n.to_string()));
        }
        assert_eq!(list.entries.len(), MAX_NOTIFICATIONS);
        assert_eq!(list.entries[0].id, (MAX_NOTIFICATIONS + 5) as u64);
        assert!(list.entries.iter().all(|entry| entry.unread));
    }

    #[test]
    fn a_key_replaces_the_earlier_entry_whatever_it_said() {
        let mut list = Notifications::default();
        list.add(Notification::new(Source::GitHub, Kind::Info, "old title").key("me/1"));
        list.add(Notification::new(Source::GitHub, Kind::Info, "same").key("me/2"));
        list.add(Notification::new(Source::GitHub, Kind::Info, "same").key("me/3"));
        list.add(Notification::new(Source::GitHub, Kind::Info, "new title").key("me/1"));
        assert_eq!(titles(&list), ["new title", "same", "same"]);
    }

    #[test]
    fn groups_follow_the_newest_entry() {
        let mut list = Notifications::default();
        for (source, title) in [
            (Source::Tasks, "first"),
            (Source::Scripts, "second"),
            (Source::Tasks, "third"),
            (Source::Forge, "fourth"),
        ] {
            list.add(Notification::new(source, Kind::Info, title));
        }
        let groups: Vec<_> = grouped(list.entries)
            .into_iter()
            .map(|(source, entries)| {
                let titles: Vec<_> = entries.iter().map(|e| e.title.to_string()).collect();
                (source, titles.join(" "))
            })
            .collect();
        assert_eq!(
            groups,
            [
                (Source::Forge, "fourth".to_string()),
                (Source::Tasks, "third first".to_string()),
                (Source::Scripts, "second".to_string()),
            ]
        );
    }
}
