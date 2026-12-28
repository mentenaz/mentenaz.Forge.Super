//! GitHub notifications in the title bar's bell. Unlike the inbox, which shows
//! the account in use, this asks for every listed account, whether or not a
//! Helm panel is open.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use forge_notifications::{Kind, Notification, Source};
use gpui::{
    App, AppContext as _, AsyncApp, Context, Global, PromptLevel, Subscription, Task, WeakEntity,
    Window,
};
use helm_backend::github::{
    GhNotification, GhState, gh_get_unread_notifications, gh_mark_notification_read,
};
use helm_backend::on_tokio;
use settings::{Settings as _, SettingsStore};
use workspace::MultiWorkspace;

use crate::accounts::read_token;
use crate::{HelmPanel, HelmPanelSettings, HelmScreen, inbox_notifications};

/// GitHub asks for no more than once a minute, and longer when it is busy.
const POLL_EVERY: Duration = Duration::from_secs(120);

/// The reasons [`forge_notifications::lists_github_reason`] sorts into its five
/// switches, one for each.
const ONE_OF_EACH_REASON: [&str; 5] = [
    "review_requested",
    "mention",
    "assign",
    "ci_activity",
    "subscribed",
];

struct GitHubBell {
    /// One per account, kept so that GitHub can answer "unchanged".
    states: HashMap<String, Arc<GhState>>,
    /// Each account's unread threads as last fetched.
    fetched: HashMap<String, Vec<GhNotification>>,
    /// What has been put in the bell: the entry's key, and the thread's
    /// `updated_at` then. A dismissed entry stays here, so it stays away until
    /// something new happens on the thread.
    listed: HashMap<String, String>,
    /// Accounts whose last request failed, so that each is logged once.
    failing: HashSet<String>,
    _poll: Task<()>,
    _settings: Subscription,
}

struct GlobalGitHubBell(#[allow(dead_code)] gpui::Entity<GitHubBell>);

impl Global for GlobalGitHubBell {}

pub(super) fn init(cx: &mut App) {
    let bell = cx.new(|cx: &mut Context<GitHubBell>| GitHubBell {
        states: HashMap::new(),
        fetched: HashMap::new(),
        listed: HashMap::new(),
        failing: HashSet::new(),
        _poll: cx.spawn(async move |this, cx| {
            loop {
                poll(&this, cx).await;
                cx.background_executor().timer(POLL_EVERY).await;
            }
        }),
        // A switch turned off takes its entries away at once.
        _settings: cx.observe_global::<SettingsStore>(|this: &mut GitHubBell, cx| this.sync(cx)),
    });
    cx.set_global(GlobalGitHubBell(bell));
}

async fn poll(bell: &WeakEntity<GitHubBell>, cx: &mut AsyncApp) {
    let logins: Vec<String> = cx.update(|cx| {
        let wanted = ONE_OF_EACH_REASON
            .iter()
            .any(|reason| forge_notifications::lists_github_reason(reason, cx));
        if !wanted {
            return Vec::new();
        }
        HelmPanelSettings::get_global(cx)
            .accounts
            .iter()
            .map(|account| account.login.clone())
            .collect()
    });

    for login in logins {
        let token = match read_token(&login, cx).await {
            Ok(Some(token)) => token,
            Ok(None) => {
                bell.update(cx, |this, _| this.fetched.remove(&login)).ok();
                continue;
            }
            Err(error) => {
                log::warn!("helm_panel: could not read the token for {login}: {error:#}");
                continue;
            }
        };
        let Ok(state) = bell.update(cx, |this, cx| {
            this.states
                .entry(login.clone())
                .or_insert_with(|| Arc::new(GhState::new(cx.http_client())))
                .clone()
        }) else {
            return;
        };
        let result = on_tokio(async move {
            // Setting a token forgets the earlier answers, so only a changed
            // one is set.
            if state.token().await.as_deref() != Some(token.as_str()) {
                state.set_token(Some(token)).await;
            }
            gh_get_unread_notifications(&state).await
        })
        .await;
        bell.update(cx, |this, _| match result {
            Ok(items) => {
                this.failing.remove(&login);
                this.fetched.insert(login, items);
            }
            Err(error) => {
                // A fine-grained token, for one, cannot read notifications.
                if this.failing.insert(login.clone()) {
                    log::warn!("helm_panel: no notifications for {login}: {error}");
                }
            }
        })
        .ok();
    }

    bell.update(cx, |this, cx| this.sync(cx)).ok();
}

impl GitHubBell {
    /// Brings the bell in line with what was fetched and what is switched on.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let settings = HelmPanelSettings::get_global(cx);
        let mut wanted = Vec::new();
        for (login, items) in &self.fetched {
            let Some(account) = settings.account(login) else {
                continue;
            };
            for item in items {
                if item.unread && forge_notifications::lists_github_reason(&item.reason, cx) {
                    wanted.push((
                        format!("{login}/{}", item.id),
                        login.clone(),
                        account.display_name().to_string(),
                        item.clone(),
                    ));
                }
            }
        }
        // Oldest first, as each one pushed goes on top.
        wanted.sort_by(|a, b| a.3.updated_at.cmp(&b.3.updated_at));

        let threads: Vec<(&str, &str)> = wanted
            .iter()
            .map(|one| (one.0.as_str(), one.3.updated_at.as_str()))
            .collect();
        let (gone, new) = changes(&mut self.listed, &threads);
        for key in gone {
            forge_notifications::retract(Source::GitHub, &key, cx);
        }
        for (ix, (key, login, account, item)) in wanted.into_iter().enumerate() {
            if new.contains(&ix) {
                forge_notifications::push(entry(key, login, &account, item), cx);
            }
        }
    }
}

/// What differs from the last time: the keys to take out of the bell (read
/// elsewhere, switched off, or of an account no longer listed), and which of
/// `threads`, as (key, `updated_at`), to put in it. `listed` is brought up to
/// date.
fn changes(
    listed: &mut HashMap<String, String>,
    threads: &[(&str, &str)],
) -> (Vec<String>, Vec<usize>) {
    let keep: HashSet<&str> = threads.iter().map(|(key, _)| *key).collect();
    let gone: Vec<String> = listed
        .keys()
        .filter(|key| !keep.contains(key.as_str()))
        .cloned()
        .collect();
    for key in &gone {
        listed.remove(key);
    }
    let mut new = Vec::new();
    for (ix, (key, updated_at)) in threads.iter().enumerate() {
        if listed.get(*key).map(String::as_str) != Some(*updated_at) {
            listed.insert((*key).to_string(), (*updated_at).to_string());
            new.push(ix);
        }
    }
    (gone, new)
}

fn entry(key: String, login: String, account: &str, item: GhNotification) -> Notification {
    let detail = format!(
        "{} · {} · {account}",
        inbox_notifications::reason(&item.reason),
        item.repository.full_name,
    );
    let age = chrono::DateTime::parse_from_rfc3339(&item.updated_at)
        .ok()
        .and_then(|at| chrono::Utc::now().signed_duration_since(at).to_std().ok())
        .unwrap_or_default();
    let kind = kind(&item.reason, &item.subject.title);
    Notification::new(Source::GitHub, kind, item.subject.title.clone())
        .key(key)
        .age(age)
        .detail(detail)
        .on_open(move |window, cx| open(login.clone(), item.clone(), window, cx))
}

/// A finished workflow run says how it went only in its title ("CI workflow run
/// failed for main branch"). Anything else is just news.
fn kind(reason: &str, title: &str) -> Kind {
    if reason != "ci_activity" {
        Kind::Info
    } else if title.contains(" run failed") {
        Kind::Error
    } else if title.contains(" run succeeded") {
        Kind::Success
    } else {
        Kind::Info
    }
}

fn open(login: String, item: GhNotification, window: &mut Window, cx: &mut App) {
    let Some(multi_workspace) = window.root::<MultiWorkspace>().flatten() else {
        return;
    };
    let workspace = multi_workspace.read(cx).workspace().clone();
    workspace.update(cx, |workspace, cx| {
        workspace.focus_panel::<HelmPanel>(window, cx);
        if let Some(panel) = workspace.panel::<HelmPanel>(cx) {
            panel.update(cx, |panel, cx| {
                panel.open_from_bell(login, item, window, cx)
            });
        }
    });
}

impl HelmPanel {
    /// Opens a notification the bell listed for `login`, asking first if this
    /// workspace uses another account.
    fn open_from_bell(
        &mut self,
        login: String,
        item: GhNotification,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .bound_login(cx)
            .is_some_and(|bound| bound.eq_ignore_ascii_case(&login));
        if same {
            self.pending_bell = Some(item);
            self.show_pending_bell(cx);
            return;
        }
        let name = HelmPanelSettings::get_global(cx)
            .account(&login)
            .map_or_else(
                || login.clone(),
                |account| account.display_name().to_string(),
            );
        let answer = window.prompt(
            PromptLevel::Info,
            &format!("Switch Helm to {name}?"),
            Some(
                "This notification belongs to that account. \
                 This workspace will use it for git too.",
            ),
            &["Switch", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| {
                this.switch_account(login, cx);
                // After the switch, which forgets the old account's.
                this.pending_bell = Some(item);
            })
            .ok();
        })
        .detach();
    }

    /// Opens the waiting notification once the account is signed in.
    pub(super) fn show_pending_bell(&mut self, cx: &mut Context<Self>) {
        if self.user.is_none() {
            if !self.account_loading {
                self.start_session(cx);
            }
            return;
        }
        let Some(item) = self.pending_bell.take() else {
            return;
        };
        if self.screen != HelmScreen::Inbox {
            self.navigate_to(HelmScreen::Inbox, cx);
        }
        // Opening one marks it read, which the inbox only does for threads it
        // has loaded.
        let loaded = self
            .inbox
            .notifications
            .items
            .iter()
            .any(|one| one.id == item.id);
        if !loaded {
            let gh_state = self.gh_state.clone();
            let id = item.id.clone();
            self.send_read(
                on_tokio(async move { gh_mark_notification_read(&id, &gh_state).await }),
                cx,
            );
        }
        self.open_notification(item, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_runs_show_how_they_went() {
        let failed = "CI workflow run failed for main branch";
        assert_eq!(kind("ci_activity", failed), Kind::Error);
        assert_eq!(
            kind("ci_activity", "CI workflow run succeeded for main branch"),
            Kind::Success
        );
        assert_eq!(
            kind("ci_activity", "CI workflow run cancelled for main branch"),
            Kind::Info
        );
        // A pull request whose title happens to say so is not a run.
        assert_eq!(kind("review_requested", failed), Kind::Info);
    }

    #[test]
    fn a_thread_is_listed_once_until_something_new_happens_on_it() {
        let mut listed = HashMap::new();
        let first = [("me/1", "10:00"), ("me/2", "10:05")];
        assert_eq!(changes(&mut listed, &first), (vec![], vec![0, 1]));
        // The same answer again adds nothing, so a dismissed one stays away.
        assert_eq!(changes(&mut listed, &first), (vec![], vec![]));
        // One was commented on, the other read on github.com.
        assert_eq!(
            changes(&mut listed, &[("me/1", "11:00")]),
            (vec!["me/2".to_string()], vec![0])
        );
        // Unread again later, it is listed again.
        assert_eq!(
            changes(&mut listed, &[("me/1", "11:00"), ("me/2", "10:05")]),
            (vec![], vec![1])
        );
    }
}
