//! The buttons of the Git panel's commit area, drawn with `gpui-component`.
//!
//! Kept apart from `git_panel.rs` so upstream merges stay small. Upstream's
//! own versions of these buttons are still there for the commit modal and the
//! detailed commit view, so a change upstream makes to them has to be repeated
//! here.
//!
//! Icons, menus and tooltips are the editor's: each button is wrapped in an
//! element that carries the editor's tooltip, so shortcuts keep showing.

use gpui::{AnyView, CursorStyle};
use gpui_component::{
    Disableable as _, Icon as GpuiIcon, Selectable as _, button::Button as GpuiButton,
};

use super::*;

/// An editor icon, for a `gpui-component` button.
fn icon(name: IconName) -> GpuiIcon {
    GpuiIcon::empty().path(name.path())
}

/// `child` with one of the editor's tooltips.
fn with_tooltip(
    id: &'static str,
    tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    child: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    div().id(id).tooltip(tooltip).child(child)
}

/// Lets a `gpui-component` button open one of the editor's popover menus.
pub(crate) struct MenuTrigger(GpuiButton);

impl ui::Clickable for MenuTrigger {
    fn on_click(self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        Self(self.0.on_click(handler))
    }

    fn cursor_style(self, cursor_style: CursorStyle) -> Self {
        Self(self.0.cursor(cursor_style))
    }
}

impl ui::Toggleable for MenuTrigger {
    fn toggle_state(self, selected: bool) -> Self {
        Self(self.0.selected(selected))
    }
}

impl IntoElement for MenuTrigger {
    type Element = <GpuiButton as IntoElement>::Element;

    fn into_element(self) -> Self::Element {
        self.0.into_element()
    }
}

impl GitPanel {
    /// The two buttons beside the message editor.
    pub(super) fn render_area_editor_buttons(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = cx.theme().colors().text_muted;
        let editor_focus_handle = self.commit_editor.focus_handle(cx);
        let list_focus_handle = self.list_focus_handle.clone();
        let (fill_icon, fill_label) = if self.commit_editor_layout.is_expanded() {
            (IconName::Minimize, "Collapse Commit Editor")
        } else {
            (IconName::Maximize, "Expand Commit Editor")
        };

        v_flex()
            .h_full()
            .gap_px()
            .p_1p5()
            .child(with_tooltip(
                "expand-commit-editor-tip",
                move |_, cx| {
                    Tooltip::for_action_in(
                        "Open Commit Modal",
                        &git::ExpandCommitEditor,
                        &editor_focus_handle,
                        cx,
                    )
                },
                GpuiButton::new("expand-commit-editor")
                    .ghost()
                    .xsmall()
                    .icon(icon(IconName::MaximizeAlt).text_color(muted))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(git::ExpandCommitEditor.boxed_clone(), cx)
                    }),
            ))
            .child(with_tooltip(
                "fill-commit-editor-tip",
                move |_, cx| {
                    Tooltip::for_action_in(
                        fill_label,
                        &git::ToggleFillCommitEditor,
                        &list_focus_handle,
                        cx,
                    )
                },
                GpuiButton::new("fill-commit-editor")
                    .ghost()
                    .xsmall()
                    .icon(icon(fill_icon).text_color(muted))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(git::ToggleFillCommitEditor.boxed_clone(), cx)
                    }),
            ))
    }

    pub(super) fn render_area_toggle_editor_button(&self) -> impl IntoElement + use<> {
        let (toggle_icon, label) = if self.commit_editor_layout.is_collapsed() {
            (IconName::ChevronUp, "Show Commit Editor")
        } else {
            (IconName::ChevronDown, "Hide Commit Editor")
        };
        let focus_handle = self.list_focus_handle.clone();

        with_tooltip(
            "toggle-commit-editor-tip",
            move |_, cx| Tooltip::for_action_in(label, &git::ToggleCommitEditor, &focus_handle, cx),
            GpuiButton::new("toggle-commit-editor")
                .ghost()
                .xsmall()
                .icon(icon(toggle_icon))
                .on_click(|_, window, cx| {
                    window.dispatch_action(git::ToggleCommitEditor.boxed_clone(), cx)
                }),
        )
    }

    /// Generating a commit message, and the model picker beside it.
    pub(super) fn render_area_generate_button(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !agent_settings::AgentSettings::get_global(cx).enabled(cx) {
            return None;
        }

        if self.generate_commit_message_task.is_some() {
            return Some(
                h_flex()
                    .gap_1()
                    .child(with_tooltip(
                        "cancel-generate-commit-message-tip",
                        Tooltip::text("Cancel Commit Message Generation"),
                        GpuiButton::new("cancel-generate-commit-message")
                            .danger()
                            .xsmall()
                            .icon(icon(IconName::Stop))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.generate_commit_message_task.take();
                                cx.notify();
                            })),
                    ))
                    .child(
                        Label::new("Generating Commit…")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .into_any_element(),
            );
        }

        let model_registry = LanguageModelRegistry::read_global(cx);
        let has_configuration_error = model_registry
            .configuration_error(model_registry.commit_message_model(cx), cx)
            .is_some();
        let can_commit = self.can_commit();
        let editor_focus_handle = self.commit_editor.focus_handle(cx);

        let button = GpuiButton::new("generate-commit-message")
            .ghost()
            .xsmall()
            .icon(icon(IconName::AiEdit))
            .disabled(!can_commit || has_configuration_error)
            .on_click(cx.listener(|this, _, _, cx| this.generate_commit_message(cx)));
        let wrapper = div().id("generate-commit-message-tip").child(button);
        let wrapper = if can_commit && has_configuration_error {
            wrapper.hoverable_tooltip(|_, cx| {
                cx.new(|cx| GenerateCommitMessageConfigurationTooltip::new(cx))
                    .into()
            })
        } else {
            wrapper.tooltip(move |_, cx| {
                if !can_commit {
                    Tooltip::simple("No Changes to Commit", cx)
                } else {
                    Tooltip::for_action_in(
                        "Generate Commit Message",
                        &git::GenerateCommitMessage,
                        &editor_focus_handle,
                        cx,
                    )
                }
            })
        };

        Some(
            h_flex()
                .gap_0p5()
                .child(wrapper)
                .child(Divider::vertical())
                .child(self.commit_message_model_selector.clone())
                .into_any_element(),
        )
    }

    pub(super) fn render_area_co_authors(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let potential_co_authors = self.potential_co_authors(cx);
        if potential_co_authors.is_empty() {
            return None;
        }
        let (label, author_icon) = if self.add_coauthors {
            ("Remove co-authored-by", IconName::Person)
        } else {
            ("Add co-authored-by", IconName::UserCheck)
        };

        Some(
            with_tooltip(
                "co-authors-tip",
                move |_, cx| {
                    let title = format!(
                        "{}:{}{}",
                        label,
                        if potential_co_authors.len() == 1 {
                            ""
                        } else {
                            "\n"
                        },
                        potential_co_authors
                            .iter()
                            .map(|(name, email)| format!(" {} <{}>", name, email))
                            .join("\n")
                    );
                    Tooltip::simple(title, cx)
                },
                GpuiButton::new("co-authors")
                    .ghost()
                    .xsmall()
                    .icon(icon(author_icon))
                    .selected(self.add_coauthors)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.add_coauthors = !this.add_coauthors;
                        cx.notify();
                    })),
            )
            .into_any_element(),
        )
    }

    /// Commit, with its menu of amend, sign-off and the rest.
    pub(super) fn render_area_commit_button(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (can_commit, tooltip) = self.configure_commit_button(cx);
        let title = self.commit_button_title();
        let focus_handle = self.commit_editor.focus_handle(cx);
        let options = self.commit_options();
        let menu_open = self.commit_menu_handle.is_deployed();
        let chevron = if menu_open {
            IconName::ChevronUp
        } else {
            IconName::ChevronDown
        };

        let commit = GpuiButton::new("commit-area-commit")
            .primary()
            .small()
            .label(title)
            .disabled(!can_commit || self.modal_open)
            .on_click(cx.listener(|this, _, window, cx| {
                telemetry::event!("Git Committed", source = "Git Panel");
                let options = this.commit_options();
                this.commit_changes(options, window, cx);
            }));
        let commit = with_tooltip(
            "commit-area-commit-tip",
            move |_, cx| {
                if can_commit {
                    Tooltip::with_meta_in(
                        tooltip,
                        Some(&git::Commit),
                        format!(
                            "git commit{}{}{}",
                            if options.amend { " --amend" } else { "" },
                            if options.signoff { " --signoff" } else { "" },
                            if options.no_verify {
                                " --no-verify"
                            } else {
                                ""
                            }
                        ),
                        &focus_handle,
                        cx,
                    )
                } else {
                    Tooltip::simple(tooltip, cx)
                }
            },
            commit,
        );

        let menu = self.render_git_commit_menu_with_trigger(
            "commit-area-menu".into(),
            MenuTrigger(
                GpuiButton::new("commit-area-menu-trigger")
                    .primary()
                    .small()
                    .icon(icon(chevron))
                    .disabled(self.generate_commit_message_task.is_some()),
            ),
            cx,
        );

        h_flex()
            .id("commit-wrapper")
            .gap_px()
            .on_hover(cx.listener(move |this, hovered, _, cx| {
                this.show_placeholders =
                    *hovered && !this.has_staged_changes() && !this.has_unstaged_conflicts();
                cx.notify()
            }))
            .child(commit)
            .child(menu)
    }

    pub(super) fn render_area_cancel_amend_button(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        GpuiButton::new("cancel")
            .outline()
            .xsmall()
            .label("Cancel")
            .on_click(cx.listener(|this, _, _, cx| this.set_amend_pending(false, cx)))
    }

    pub(super) fn render_area_uncommit_button(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let has_unstaged = self.has_unstaged_changes();
        with_tooltip(
            "undo-tip",
            move |_, cx| {
                Tooltip::with_meta(
                    "Uncommit",
                    Some(&git::Uncommit),
                    if has_unstaged {
                        "git reset HEAD^ --soft"
                    } else {
                        "git reset HEAD^"
                    },
                    cx,
                )
            },
            GpuiButton::new("undo")
                .ghost()
                .xsmall()
                .icon(icon(IconName::Undo))
                .on_click(cx.listener(|this, _, window, cx| this.uncommit(window, cx))),
        )
    }

    pub(super) fn render_area_git_graph_button(&self) -> impl IntoElement + use<> {
        with_tooltip(
            "git-graph-button-tip",
            |_, cx| Tooltip::for_action("Open Git Graph", &crate::git_graph::Open, cx),
            GpuiButton::new("git-graph-button")
                .ghost()
                .xsmall()
                .icon(icon(IconName::GitGraph))
                .on_click(|_, window, cx| {
                    window.dispatch_action(crate::git_graph::Open.boxed_clone(), cx)
                }),
        )
    }
}
