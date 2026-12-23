//! Helm's profile screens: the signed-in user's profile and menu, the
//! identity header shown above it, other users' profiles, and editing your own.

use super::*;

impl HelmPanel {
    /// User clicked a username shown elsewhere in the panel (e.g. a
    /// collaborator row) — opens their public profile.
    pub(super) fn open_user_profile(&mut self, username: String, cx: &mut Context<Self>) {
        self.navigate_to(HelmScreen::UserProfile, cx);
        self.load_user_profile(username, cx);
    }

    pub(super) fn load_user_profile(&mut self, username: String, cx: &mut Context<Self>) {
        self.viewed_user = None;
        self.load_with(
            cx,
            |gh_state| async move { gh_get_user(username, &gh_state).await },
            |this, user| this.viewed_user = Some(user),
        );
    }

    /// Opens the "Edit profile" modal, prefilled from `self.user`.
    pub(super) fn open_edit_profile_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(user) = self.user.clone() else {
            return;
        };
        self.open_workspace_modal(HelmModalKind::EditProfile(user), window, cx);
    }

    /// Updates the signed-in user's profile. GitHub's `/user` PATCH endpoint
    /// needs the `user` OAuth scope, which Helm's sign-in requests up front
    /// (`HELM_OAUTH_SCOPES`). A pasted token may not have it; in that case
    /// `run_action` sends this through the auth gate for `user`, where the
    /// device code is shown, and re-sends it.
    pub(super) fn handle_update_profile(
        &mut self,
        name: String,
        bio: String,
        company: String,
        location: String,
        blog: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changes = json!({
            "name": name,
            "bio": bio,
            "company": company,
            "location": location,
            "blog": blog,
        });
        self.run_action(HelmAction::UpdateProfile { changes }, true, cx);
    }

    /// "View Profile" — stats row plus nav rows into Edit
    /// Profile/Repositories/Organizations/Invitations/Account Security.
    /// Organizations and Repositories show real counts; Invitations shows
    /// its count only when there are pending invites to surface
    /// (`repo_invitation_count`, loaded by [`Self::load_repo_invitations`]).
    /// OrgList/RepoList land on real screens; the remaining rows are
    /// informational for now.
    pub(super) fn render_profile(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted_foreground = cx.theme().muted_foreground;

        let Some(user) = self.user.clone() else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_4()
                .child(
                    div()
                        .text_sm()
                        .text_color(muted_foreground)
                        .child("No profile data."),
                )
                .into_any_element();
        };

        let total_repos = user.public_repos + user.total_private_repos.unwrap_or(0);
        let stats = div().px_3().py_2().child(
            DescriptionList::vertical()
                .bordered(false)
                .columns(3)
                .item("Followers", fmt_num(user.followers), 1)
                .item("Following", fmt_num(user.following), 1)
                .item("Repositories", fmt_num(total_repos), 1),
        );

        v_flex()
            .size_full()
            .child(stats)
            .child(Separator::horizontal())
            .child(v_flex().p_3().gap_2().children(card_rows(
                self.profile_rows()
                    .iter()
                    .map(|row| self.profile_card(row, cx))
                    .collect(),
            )))
            .into_any_element()
    }

    fn profile_card(&self, row: &NavRow, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let id = row.id;
        // The count the row carries, when it has one.
        let count = row.hint.as_deref().and_then(|hint| hint.parse().ok());
        // The editor's own icons stand in where the library ships none.
        let (icon, description) = match id {
            "edit-profile" => (
                Icon::empty().path("icons/pencil.svg"),
                "Name, bio and links".to_string(),
            ),
            "repos" => (
                Icon::new(IconName::FolderOpen),
                counted(count.unwrap_or(0), "repository", "repositories"),
            ),
            "orgs" => (
                Icon::new(IconName::Building2),
                counted(count.unwrap_or(0), "organization", "organizations"),
            ),
            "invitations" => (
                Icon::empty().path("icons/envelope.svg"),
                counted(count.unwrap_or(0), "waiting", "waiting"),
            ),
            _ => (
                Icon::empty().path("icons/lock.svg"),
                "Opens github.com".to_string(),
            ),
        };
        nav_card(
            format!("helm-profile-{id}"),
            CardPicture::Icon(icon),
            row.label,
            Some(description),
            false,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| this.open_profile_row(id, window, cx)))
    }

    /// The rows of the Profile screen's menu. Organizations and Invitations
    /// are there only when there are some.
    pub(super) fn profile_rows(&self) -> Vec<NavRow> {
        let Some(user) = self.user.as_ref() else {
            return Vec::new();
        };
        let total_repos = user.public_repos + user.total_private_repos.unwrap_or(0);
        let mut rows = vec![
            NavRow {
                id: "edit-profile",
                label: "Edit Profile",
                hint: None,
            },
            NavRow {
                id: "repos",
                label: "Repositories",
                hint: Some(total_repos.to_string()),
            },
        ];
        if !self.org_logins.items.is_empty() {
            rows.push(NavRow {
                id: "orgs",
                label: "Organizations",
                hint: Some(self.org_logins.items.len().to_string()),
            });
        }
        if self.repo_invitation_count > 0 {
            rows.push(NavRow {
                id: "invitations",
                label: "Invitations",
                hint: Some(self.repo_invitation_count.to_string()),
            });
        }
        rows.push(NavRow {
            id: "account-security",
            label: "Account Security",
            hint: None,
        });
        rows
    }

    /// What a click on a Profile card does.
    pub(super) fn open_profile_row(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            "orgs" => self.navigate_to(HelmScreen::OrgList, cx),
            "repos" => self.open_repo_list(cx),
            "invitations" => self.navigate_to(HelmScreen::Invitations, cx),
            "edit-profile" => self.open_edit_profile_dialog(window, cx),
            // No per-account security API is wired up (the Dependabot and
            // secret-scanning alerts elsewhere in this panel belong to a
            // repository, not an account), so this opens GitHub's own
            // settings page instead of doing nothing.
            "account-security" => cx.open_url("https://github.com/settings/security"),
            _ => {}
        }
    }

    /// The identity strip shown between the panel header and the current
    /// screen on every authenticated screen (mirrors the old app's
    /// `render_identity_header`, with the org-identity swap since `OrgDetail`
    /// landed). `None` before `self.user` has loaded, which in practice only
    /// happens on Gate/Auth (excluded by `render`'s `show_nav` condition
    /// anyway).
    pub(super) fn render_identity_header(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let muted_foreground = cx.theme().muted_foreground;

        // `OrgDetail` swaps in the org's own avatar/name instead of the
        // user's — matches the old app's `PanelHeader`/`OrgHeader` split.
        // `selected_org` being set but `org_detail` still loading just
        // hides the header for a moment, rather than flashing stale user
        // identity.
        let (avatar_url, name, login, description) = if self.selected_org.is_some() {
            let org = self.org_detail.as_ref()?;
            (
                org.avatar_url.clone(),
                org.name.clone().unwrap_or_else(|| org.login.clone()),
                org.login.clone(),
                org.description.clone(),
            )
        } else {
            let user = self.user.as_ref()?;
            (
                user.avatar_url.clone(),
                user.name.clone().unwrap_or_else(|| user.login.clone()),
                user.login.clone(),
                user.bio.clone(),
            )
        };

        Some(
            v_flex()
                .flex_shrink_0()
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .px_3()
                        .py_2()
                        .child(github_avatar(&avatar_url, &login, PROFILE_AVATAR_SIZE))
                        .child(
                            v_flex()
                                .gap_0()
                                .min_w_0()
                                .child(div().font_semibold().child(name))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted_foreground)
                                        .child(format!("@{login}")),
                                )
                                .when_some(
                                    description.filter(|bio| !bio.trim().is_empty()),
                                    |el, bio| {
                                        el.child(
                                            div().text_xs().text_color(muted_foreground).child(bio),
                                        )
                                    },
                                ),
                        ),
                )
                .child(Separator::horizontal()),
        )
    }

    /// Main menu: a card for each destination, with Logout across the
    /// bottom. Organizations only shows once real org data confirms the
    /// account actually belongs to any.
    pub(super) fn render_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (inbox, rows): (Vec<_>, Vec<_>) =
            self.menu_rows().into_iter().partition(|item| item.id == "inbox");
        let (logout, items): (Vec<_>, Vec<_>) = rows.into_iter().partition(|item| item.danger);
        let cards = items.iter().map(|item| self.menu_card(item, cx)).collect();
        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .children(inbox.iter().map(|item| self.menu_card(item, cx)))
            .children(card_rows(cards))
            .children(logout.iter().map(|item| self.menu_card(item, cx)))
    }

    fn menu_card(&self, item: &MenuItem, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let id = item.id;
        let (icon, description) = match id {
            "inbox" => (Icon::new(IconName::Inbox), self.inbox.summary()),
            "profile" => (
                Icon::new(IconName::User),
                "Your details and account".to_string(),
            ),
            "orgs" => (
                Icon::new(IconName::Building2),
                counted(
                    self.org_logins.items.len() as u64,
                    "organization",
                    "organizations",
                ),
            ),
            "repos" => (
                Icon::new(IconName::FolderOpen),
                "Browse and clone yours".to_string(),
            ),
            "github-search" => (
                Icon::new(IconName::Search),
                "Find any repository".to_string(),
            ),
            "create" => (Icon::new(IconName::Plus), "Start a new one".to_string()),
            _ => (
                // The editor's own icon: the library does not ship a sign-out one.
                Icon::empty().path("icons/exit.svg"),
                "Sign out of GitHub".to_string(),
            ),
        };
        nav_card(
            format!("helm-menu-{id}"),
            CardPicture::Icon(icon),
            item.label,
            Some(description),
            item.danger,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| this.open_menu_row(id, window, cx)))
    }

    /// The main menu's rows.
    pub(super) fn menu_rows(&self) -> Vec<MenuItem> {
        [
            MenuItem {
                id: "inbox",
                label: "Inbox",
                danger: false,
            },
            MenuItem {
                id: "profile",
                label: "View Profile",
                danger: false,
            },
            MenuItem {
                id: "orgs",
                label: "Organizations",
                danger: false,
            },
            MenuItem {
                id: "repos",
                label: "Repositories",
                danger: false,
            },
            MenuItem {
                id: "github-search",
                label: "Search GitHub",
                danger: false,
            },
            MenuItem {
                id: "create",
                label: "Create Repository",
                danger: false,
            },
            MenuItem {
                id: "logout",
                label: "Logout",
                danger: true,
            },
        ]
        .into_iter()
        .filter(|item| item.id != "orgs" || !self.org_logins.items.is_empty())
        .collect()
    }

    /// What a click on a main menu card does.
    pub(super) fn open_menu_row(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match id {
            "logout" => self.handle_logout(cx),
            "inbox" => self.navigate_to(HelmScreen::Inbox, cx),
            "profile" => self.navigate_to(HelmScreen::Profile, cx),
            "orgs" => self.navigate_to(HelmScreen::OrgList, cx),
            "repos" => self.open_repo_list(cx),
            "github-search" => self.open_github_search(cx),
            "create" => self.open_create_repo_dialog(window, cx),
            _ => {}
        }
    }

    /// A public profile view for someone other than the signed-in user,
    /// reached via [`Self::open_user_profile`] (e.g. clicking a
    /// collaborator). Read-only — editing is only available on `Profile`,
    /// the signed-in user's own screen.
    pub(super) fn render_user_profile(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted_foreground = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;

        if self.load_state == LoadState::Loading {
            return loading_screen("Loading profile…", cx);
        }

        let Some(user) = self.viewed_user.clone() else {
            return v_flex()
                .gap_3()
                .p_4()
                .child(
                    div()
                        .text_sm()
                        .text_color(muted_foreground)
                        .child("Failed to load profile"),
                )
                .into_any_element();
        };

        let url = user.html_url.clone();

        v_flex()
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .child(github_avatar(&user.avatar_url, &user.login, PROFILE_AVATAR_SIZE))
                    .child(
                        v_flex()
                            .gap_0()
                            .min_w_0()
                            .child(
                                div()
                                    .font_semibold()
                                    .text_color(foreground)
                                    .child(user.name.clone().unwrap_or_else(|| user.login.clone())),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_foreground)
                                    .child(format!("@{}", user.login)),
                            ),
                    )
                    .child(
                        Button::new("helm-user-profile-open-browser")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .tooltip("Open in Browser")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            )
            .child(Separator::horizontal())
            .when_some(user.bio.clone(), |col, bio| {
                col.child(div().p_3().text_sm().text_color(foreground).child(bio))
            })
            .child(
                div().px_3().py_2().child(
                    DescriptionList::vertical()
                        .bordered(false)
                        .columns(3)
                        .item("Repositories", fmt_num(user.public_repos), 1)
                        .item("Followers", fmt_num(user.followers), 1)
                        .item("Following", fmt_num(user.following), 1),
                ),
            )
            .when(
                user.company.is_some() || user.location.is_some(),
                |column| {
                    let mut about = DescriptionList::horizontal()
                        .bordered(false)
                        .columns(1)
                        .label_width(px(80.));
                    if let Some(company) = user.company.clone() {
                        about = about.item("Company", company, 1);
                    }
                    if let Some(location) = user.location.clone() {
                        about = about.item("Location", location, 1);
                    }
                    column
                        .child(Separator::horizontal())
                        .child(div().px_3().py_2().child(about))
                },
            )
            .into_any_element()
    }
}
