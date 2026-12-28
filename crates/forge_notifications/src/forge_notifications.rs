//! The list behind the title bar's bell. Anything with an [`App`] can [`push`]
//! to it; views redraw through `cx.observe_global::<Notifications>`.

use std::sync::Arc;
use std::time::Instant;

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
}

impl Source {
    pub fn title(self) -> &'static str {
        match self {
            Source::Tasks => "Tasks",
            Source::Scripts => "Scripts",
            Source::Database => "Database",
            Source::Forge => "Forge",
        }
    }
}

#[derive(RegisterSetting)]
struct BellSettings {
    tasks: bool,
    scripts: bool,
    database: bool,
    forge: bool,
}

impl Settings for BellSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let bell = content.notification_bell.clone().unwrap_or_default();
        BellSettings {
            tasks: bell.tasks.unwrap_or(true),
            scripts: bell.scripts.unwrap_or(true),
            database: bell.database.unwrap_or(true),
            forge: bell.forge.unwrap_or(true),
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
    })
}

/// A notification that has not been added yet.
pub struct Notification {
    source: Source,
    kind: Kind,
    title: SharedString,
    detail: Option<SharedString>,
    on_open: Option<OpenHandler>,
}

impl Notification {
    pub fn new(source: Source, kind: Kind, title: impl Into<SharedString>) -> Self {
        Self {
            source,
            kind,
            title: title.into(),
            detail: None,
            on_open: None,
        }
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
            entry.source != notification.source
                || entry.kind != notification.kind
                || entry.title != notification.title
                || entry.detail != notification.detail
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
                at: Instant::now(),
                unread: true,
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
