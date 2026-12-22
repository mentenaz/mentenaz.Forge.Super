//! The labels and assignees of the issue or pull request on screen.

use gpui::Hsla;
use helm_backend::github::requests;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Label,
    Assignee,
}

/// Forgotten when another issue or pull request is opened.
#[derive(Default)]
pub(super) struct ItemMeta {
    number: u64,
    meta: Option<IssueMeta>,
    /// What can be chosen, while one of the two lists is open.
    picker: Option<(Kind, Option<Vec<String>>)>,
    busy: bool,
    error: Option<SharedString>,
}

impl ItemMeta {
    fn chosen(&self, kind: Kind) -> Vec<String> {
        let Some(meta) = &self.meta else {
            return Vec::new();
        };
        match kind {
            Kind::Label => meta.labels.iter().map(|label| label.name.clone()).collect(),
            Kind::Assignee => meta
                .assignees
                .iter()
                .map(|user| user.login.clone())
                .collect(),
        }
    }
}

impl HelmPanel {
    /// Reads them for the item just opened.
    pub(super) fn load_item_meta(&mut self, number: u64, cx: &mut Context<Self>) {
        self.item_meta = ItemMeta {
            number,
            ..Default::default()
        };
        self.fetch_item_meta(number, cx);
    }

    fn fetch_item_meta(&mut self, number: u64, cx: &mut Context<Self>) {
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                gh_get_issue_meta(&repo.owner.login, &repo.name, number, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started) || this.item_meta.number != number {
                    return;
                }
                this.item_meta.busy = false;
                match result {
                    Ok(meta) => this.item_meta.meta = Some(meta),
                    Err(error) => {
                        this.item_meta.error =
                            Some(format!("Labels and assignees did not load: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Opens the list of labels or people, or closes it.
    fn toggle_meta_picker(&mut self, kind: Kind, cx: &mut Context<Self>) {
        cx.notify();
        if self
            .item_meta
            .picker
            .take()
            .is_some_and(|(open, _)| open == kind)
        {
            return;
        }
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        self.item_meta.picker = Some((kind, None));
        self.item_meta.error = None;
        let number = self.item_meta.number;
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                let (owner, name) = (&repo.owner.login, &repo.name);
                match kind {
                    Kind::Label => gh_list_labels(owner, name, &gh_state).await,
                    Kind::Assignee => gh_list_assignees(owner, name, &gh_state).await,
                }
            })
            .await;
            this.update(cx, |this, cx| {
                let still_open = this.item_meta.picker.as_ref().map(|(open, _)| *open);
                if !this.is_current_state(&started)
                    || this.item_meta.number != number
                    || still_open != Some(kind)
                {
                    return;
                }
                match result {
                    Ok(choices) => this.item_meta.picker = Some((kind, Some(choices))),
                    Err(error) => {
                        this.item_meta.picker = None;
                        this.item_meta.error = Some(format!("Could not list them: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn set_meta(&mut self, kind: Kind, value: String, on: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        if self.item_meta.busy {
            return;
        }
        self.item_meta.busy = true;
        self.item_meta.error = None;
        cx.notify();
        let number = self.item_meta.number;
        let (owner, name) = (&repo.owner.login, &repo.name);
        let request = match kind {
            Kind::Label => requests::set_label(owner, name, number, &value, on),
            Kind::Assignee => requests::set_assignee(owner, name, number, &value, on),
        };
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let done = on_tokio(async move { gh_change_issue(request, &gh_state).await }).await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started) || this.item_meta.number != number {
                    return;
                }
                if let Err(error) = done {
                    log::warn!("helm_panel: label or assignee change refused: {error}");
                    this.item_meta.error = Some(format!("Not changed: {error}").into());
                }
                // Read again either way, to show what GitHub now has.
                this.fetch_item_meta(number, cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    pub(super) fn render_item_meta(&self, number: u64, cx: &mut Context<Self>) -> gpui::Div {
        // The state is for the item opened last.
        if self.item_meta.number != number {
            return div();
        }
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        v_flex()
            .gap_2()
            .child(self.render_meta_row(Kind::Label, "Labels", muted, cx))
            .child(self.render_meta_row(Kind::Assignee, "Assignees", muted, cx))
            .when_some(self.item_meta.error.clone(), |column, error| {
                column.child(div().text_xs().text_color(danger).child(error))
            })
    }

    fn render_meta_row(
        &self,
        kind: Kind,
        title: &'static str,
        muted: Hsla,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let id = match kind {
            Kind::Label => 0usize,
            Kind::Assignee => 1,
        };
        let denied = self.denied(Need::Triage);
        let chosen = self.item_meta.chosen(kind);
        let picker = self
            .item_meta
            .picker
            .as_ref()
            .filter(|(open, _)| *open == kind);
        let note = |text: &'static str| div().text_xs().text_color(muted).child(text);

        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(div().text_xs().font_semibold().child(title))
                    .when(chosen.is_empty(), |row| row.child(note("None")))
                    .children(chosen.iter().map(|value| chip(value.clone())))
                    .child(
                        Button::new(("helm-meta-edit", id))
                            .ghost()
                            .xsmall()
                            .label(if picker.is_some() { "Done" } else { "Edit" })
                            .disabled(denied.is_some() || self.item_meta.meta.is_none())
                            .when_some(denied, |button, reason| button.tooltip(reason))
                            .on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_meta_picker(kind, cx)
                                }),
                            ),
                    ),
            )
            .when_some(picker, |column, (_, choices)| match choices {
                None => column.child(note("Loading…")),
                Some(choices) if choices.is_empty() => {
                    column.child(note("The repository has none to choose from."))
                }
                Some(choices) => column.child(h_flex().flex_wrap().gap_1().children(
                    choices.iter().enumerate().map(|(index, choice)| {
                        let on = chosen.contains(choice);
                        let value = choice.clone();
                        Button::new(("helm-meta-choice", index))
                            .outline()
                            .xsmall()
                            .label(choice.clone())
                            .when(on, |button| button.icon(IconName::Check))
                            .disabled(self.item_meta.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_meta(kind, value.clone(), !on, cx)
                            }))
                    }),
                )),
            })
    }
}
