//! The detailed commit view: the changed files, the diff of the selected one and
//! the commit options together in one tab.
//!
//! A tick is the file's staged state in git, so it always agrees with the git
//! panel and the terminal. The message, amend, sign-off and skip-hooks settings
//! are the git panel's own.

use std::{ops::Range, sync::Arc};

use buffer_diff::{DiffHunkSecondaryStatus, DiffHunkStatus};
use editor::{DiffHunkRenderer, Editor, EditorElement};
use git::{
    Amend, Commit, DetailedCommit, GenerateCommitMessage, SkipHooks,
    repository::RepoPath,
    status::{FileStatus, StageStatus},
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, ScrollStrategy,
    Subscription, Task, UniformListScrollHandle, WeakEntity, Window, uniform_list,
};
use project::{
    DisableAiSettings,
    git_store::{GitStoreEvent, Repository, RepositoryEvent},
};
use settings::Settings as _;
use ui::{Checkbox, Tooltip, prelude::*};
use util::{ResultExt as _, paths::PathStyle};
use workspace::{
    Item, Workspace,
    notifications::{NotifyResultExt as _, NotifyTaskExt as _},
};

use crate::{
    git_panel::{
        CommitExtras, GitPanel, GitStatusEntry, commit_message_editor, git_commit_editor_style,
    },
    git_status_icon,
    solo_diff_view::SoloDiffView,
};

/// A tick box on every change in the diff, staging just that change.
struct TickHunkRenderer;

impl DiffHunkRenderer for TickHunkRenderer {
    fn render_hunk_controls(
        &self,
        row: u32,
        status: &DiffHunkStatus,
        hunk_range: std::ops::Range<multi_buffer::Anchor>,
        _is_created_file: bool,
        editor: &Entity<Editor>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let supports_staging = hunk_range
            .start
            .buffer_id()
            .and_then(|buffer_id| editor.read(cx).buffer().read(cx).diff_for(buffer_id))
            .and_then(|diff| diff.read(cx).operations())
            .is_some_and(|operations| operations.supports_staging());
        if !supports_staging {
            return None;
        }

        let toggle_state = match status.secondary {
            DiffHunkSecondaryStatus::NoSecondaryHunk
            | DiffHunkSecondaryStatus::SecondaryHunkRemovalPending => ToggleState::Selected,
            DiffHunkSecondaryStatus::OverlapsWithSecondaryHunk => ToggleState::Indeterminate,
            DiffHunkSecondaryStatus::HasSecondaryHunk
            | DiffHunkSecondaryStatus::SecondaryHunkAdditionPending => ToggleState::Unselected,
        };
        let stage = toggle_state != ToggleState::Selected;
        let editor = editor.clone();

        Some(
            Checkbox::new(("detailed-commit-hunk", row as u64), toggle_state)
                .on_click(move |_, window, cx| {
                    editor.update(cx, |editor, cx| {
                        editor.stage_or_unstage_diff_hunks(
                            stage,
                            vec![hunk_range.start..hunk_range.start],
                            window,
                            cx,
                        );
                    });
                })
                .into_any_element(),
        )
    }

    fn controls_always_visible(&self, _status: &DiffHunkStatus, _cx: &App) -> bool {
        true
    }
}

pub struct DetailedCommitView {
    git_panel: Entity<GitPanel>,
    workspace: WeakEntity<Workspace>,
    repository: Option<Entity<Repository>>,
    files: Vec<GitStatusEntry>,
    selected: Option<RepoPath>,
    diff: Option<Entity<SoloDiffView>>,
    load_diff_task: Option<Task<()>>,
    message_editor: Entity<Editor>,
    author_editor: Entity<Editor>,
    list_scroll_handle: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl DetailedCommitView {
    pub fn register(workspace: &mut Workspace) {
        workspace.register_action(|workspace, _: &DetailedCommit, window, cx| {
            Self::open(workspace, window, cx);
        });
    }

    fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        let existing = workspace.items_of_type::<Self>(cx).next();
        if let Some(existing) = existing {
            workspace.activate_item(&existing, true, true, window, cx);
            return;
        }
        let Some(git_panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        git_panel.update(cx, |git_panel, cx| git_panel.load_local_committer(cx));

        let view = cx.new(|cx| Self::new(git_panel, workspace, window, cx));
        workspace.add_item_to_active_pane(Box::new(view), None, true, window, cx);
    }

    fn new(
        git_panel: Entity<GitPanel>,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let project = workspace.project().clone();
        let buffer = git_panel.read(cx).commit_message_buffer(cx);
        let message_editor =
            cx.new(|cx| commit_message_editor(buffer, None, project.clone(), true, window, cx));
        let author_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Name <email>, empty for yourself", window, cx);
            editor
        });

        let git_store = project.read(cx).git_store().clone();
        let subscriptions = vec![
            cx.subscribe_in(&git_store, window, |this, _, event, window, cx| {
                if matches!(
                    event,
                    GitStoreEvent::ActiveRepositoryChanged(_)
                        | GitStoreEvent::RepositoryRemoved(_)
                        | GitStoreEvent::RepositoryUpdated(
                            _,
                            RepositoryEvent::StatusesChanged
                                | RepositoryEvent::HeadChanged
                                | RepositoryEvent::PendingOpsChanged { .. },
                            true,
                        )
                ) {
                    this.refresh(window, cx);
                }
            }),
            // Amend, sign-off, skip hooks and a running commit live on the panel.
            cx.observe(&git_panel, |_, _, cx| cx.notify()),
            cx.observe(&author_editor, |_, _, cx| cx.notify()),
            cx.observe(&message_editor, |_, _, cx| cx.notify()),
        ];

        let mut this = Self {
            git_panel,
            workspace: workspace.weak_handle(),
            repository: None,
            files: Vec::new(),
            selected: None,
            diff: None,
            load_diff_task: None,
            message_editor,
            author_editor,
            list_scroll_handle: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        // Deferred: `workspace` is being updated while this view is built, and
        // loading a diff reads it.
        cx.defer_in(window, |this, window, cx| this.refresh(window, cx));
        this.repository = project.read(cx).active_repository(cx);
        this
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let repository = workspace.read(cx).project().read(cx).active_repository(cx);
        let repository_changed = repository.as_ref().map(Entity::entity_id)
            != self.repository.as_ref().map(Entity::entity_id);
        if repository_changed {
            self.selected = None;
            self.diff = None;
            self.load_diff_task = None;
        }
        self.repository = repository;
        self.files = self
            .repository
            .as_ref()
            .map(|repository| {
                repository
                    .read(cx)
                    .cached_status()
                    .map(|entry| GitStatusEntry {
                        staging: entry.status.staging(),
                        repo_path: entry.repo_path,
                        status: entry.status,
                        diff_stat: entry.diff_stat,
                    })
                    .collect()
            })
            .unwrap_or_default();

        let selection_still_changed = self
            .selected
            .as_ref()
            .is_some_and(|selected| self.files.iter().any(|file| &file.repo_path == selected));
        if !selection_still_changed {
            self.diff = None;
            self.load_diff_task = None;
            self.selected = None;
            if let Some(first) = self.files.first().map(|file| file.repo_path.clone()) {
                self.select(first, window, cx);
            }
        }
        cx.notify();
    }

    fn select(&mut self, repo_path: RepoPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repository) = self.repository.clone() else {
            return;
        };
        if self.selected.as_ref() == Some(&repo_path) && self.diff.is_some() {
            return;
        }
        self.selected = Some(repo_path.clone());
        self.diff = None;
        if let Some(index) = self
            .files
            .iter()
            .position(|file| file.repo_path == repo_path)
        {
            self.list_scroll_handle
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }

        let load = SoloDiffView::embedded(
            repo_path,
            repository,
            self.workspace.clone(),
            Arc::new(TickHunkRenderer),
            window,
            cx,
        );
        let workspace = self.workspace.clone();
        // Replacing the task drops a load for a file that is no longer selected.
        self.load_diff_task = Some(cx.spawn_in(window, async move |this, cx| {
            let diff = load.await.notify_workspace_async_err(workspace, cx);
            this.update(cx, |this, cx| {
                this.diff = diff;
                this.load_diff_task = None;
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn set_staged(
        &mut self,
        repo_paths: Vec<RepoPath>,
        stage: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.repository.clone() else {
            return;
        };
        let task = repository.update(cx, |repository, cx| {
            if stage {
                repository.stage_entries(repo_paths, cx)
            } else {
                repository.unstage_entries(repo_paths, cx)
            }
        });
        task.detach_and_notify_err(self.workspace.clone(), window, cx);
        cx.notify();
    }

    fn stage_status(&self, file: &GitStatusEntry, cx: &App) -> StageStatus {
        match &self.repository {
            Some(repository) => GitPanel::stage_status_for_entry(file, repository.read(cx)),
            None => file.staging,
        }
    }

    /// The `--author` value: `Ok(None)` when the field is empty, `Err` when it
    /// is filled in but not `Name <email>`.
    fn author(&self, cx: &App) -> Result<Option<(SharedString, SharedString)>, ()> {
        parse_author(&self.author_editor.read(cx).text(cx))
    }

    /// Whether the commit buttons are enabled, and why if not.
    fn can_commit(&self, cx: &mut Context<Self>) -> (bool, &'static str) {
        if self.author(cx).is_err() {
            return (false, "Write the author as Name <email>");
        }
        let has_staged = self
            .files
            .iter()
            .any(|file| self.stage_status(file, cx).has_staged());
        let (can_commit, reason, amend) = self.git_panel.update(cx, |git_panel, cx| {
            let (can_commit, reason) = git_panel.configure_commit_button(cx);
            (can_commit, reason, git_panel.amend_pending())
        });
        if can_commit && !has_staged && !amend {
            (false, "Tick the files to commit")
        } else {
            (can_commit, reason)
        }
    }

    fn commit(&mut self, push_after: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_commit(cx).0 {
            return;
        }
        let Ok(author) = self.author(cx) else {
            return;
        };
        telemetry::event!("Git Committed", source = "Detailed Commit");
        self.git_panel.update(cx, |git_panel, cx| {
            let options = git_panel.commit_options();
            git_panel.commit_changes_with(
                options,
                CommitExtras {
                    author,
                    staged_only: true,
                    push_after,
                },
                window,
                cx,
            );
        });
    }

    fn on_commit(&mut self, _: &Commit, window: &mut Window, cx: &mut Context<Self>) {
        self.commit(false, window, cx);
    }

    fn on_amend(&mut self, _: &Amend, window: &mut Window, cx: &mut Context<Self>) {
        let amend_pending = self.git_panel.read(cx).amend_pending();
        if amend_pending {
            self.commit(false, window, cx);
        } else {
            self.set_amend(true, cx);
        }
    }

    fn set_amend(&mut self, amend: bool, cx: &mut Context<Self>) {
        self.git_panel.update(cx, |git_panel, cx| {
            if amend && git_panel.head_commit(cx).is_none() {
                return;
            }
            git_panel.set_amend_pending(amend, cx);
            if amend {
                git_panel.load_last_commit_message(cx);
            }
        });
    }

    fn open_selected_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((repository, repo_path)) = self.repository.as_ref().zip(self.selected.as_ref())
        else {
            return;
        };
        let Some(project_path) = repository.read(cx).repo_path_to_project_path(repo_path, cx)
        else {
            return;
        };
        let workspace = self.workspace.clone();
        let open = self.workspace.update(cx, |workspace, cx| {
            workspace.open_path(project_path, None, true, window, cx)
        });
        if let Some(open) = open.log_err() {
            open.detach_and_notify_err(workspace, window, cx);
        }
    }

    fn render_file(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let file = self.files.get(index)?;
        let repo_path = file.repo_path.clone();
        let stage_status = self.stage_status(file, cx);
        let selected = self.selected.as_ref() == Some(&repo_path);
        let path_style = PathStyle::local();
        let name = repo_path
            .file_name()
            .map(|name| name.to_string())
            .unwrap_or_else(|| repo_path.as_ref().display(path_style).into_owned());
        let directory = repo_path
            .parent()
            .map(|parent| parent.display(path_style).into_owned())
            .unwrap_or_default();
        let toggle_state = match stage_status {
            StageStatus::Staged => ToggleState::Selected,
            StageStatus::PartiallyStaged => ToggleState::Indeterminate,
            StageStatus::Unstaged => ToggleState::Unselected,
        };
        let status: FileStatus = file.status;

        Some(
            h_flex()
                .id(("detailed-commit-file", index))
                .w_full()
                .h_7()
                .px_2()
                .gap_2()
                .cursor_pointer()
                .when(selected, |this| {
                    this.bg(cx.theme().colors().element_selected)
                })
                .hover(|style| style.bg(cx.theme().colors().element_hover))
                .child(
                    Checkbox::new(("detailed-commit-stage", index), toggle_state).on_click({
                        let view = cx.weak_entity();
                        let repo_path = repo_path.clone();
                        move |_, window, cx| {
                            cx.stop_propagation();
                            let stage = stage_status != StageStatus::Staged;
                            view.update(cx, |view, cx| {
                                view.set_staged(vec![repo_path.clone()], stage, window, cx)
                            })
                            .log_err();
                        }
                    }),
                )
                .child(git_status_icon(status))
                .child(Label::new(name).size(LabelSize::Small))
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(directory)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select(repo_path.clone(), window, cx);
                }))
                .into_any_element(),
        )
    }

    fn render_file_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let staged = self
            .files
            .iter()
            .filter(|file| self.stage_status(file, cx).has_staged())
            .count();
        let all_state = if staged == 0 {
            ToggleState::Unselected
        } else if self
            .files
            .iter()
            .all(|file| self.stage_status(file, cx) == StageStatus::Staged)
        {
            ToggleState::Selected
        } else {
            ToggleState::Indeterminate
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        Checkbox::new("detailed-commit-stage-all", all_state)
                            .disabled(self.files.is_empty())
                            .on_click({
                                let view = cx.weak_entity();
                                move |_, window, cx| {
                                    let stage = all_state != ToggleState::Selected;
                                    view.update(cx, |view, cx| {
                                        let repo_paths = view
                                            .files
                                            .iter()
                                            .map(|file| file.repo_path.clone())
                                            .collect();
                                        view.set_staged(repo_paths, stage, window, cx)
                                    })
                                    .log_err();
                                }
                            }),
                    )
                    .child(
                        Label::new(format!("{staged} of {} files staged", self.files.len()))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
            )
            .map(|this| {
                if self.files.is_empty() {
                    let message = if self.repository.is_some() {
                        "No changes"
                    } else {
                        "No Git repository"
                    };
                    this.child(div().p_2().child(Label::new(message).color(Color::Muted)))
                } else {
                    this.child(
                        uniform_list(
                            "detailed-commit-files",
                            self.files.len(),
                            cx.processor(|this, range: Range<usize>, _, cx| {
                                range
                                    .filter_map(|index| this.render_file(index, cx))
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.list_scroll_handle)
                        .flex_1(),
                    )
                }
            })
    }

    fn render_input(&self, editor: &Entity<Editor>, cx: &App) -> Div {
        let font_size =
            theme_settings::ThemeSettings::get_global(cx).git_commit_buffer_font_size(cx);
        div()
            .w_full()
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(cx.theme().colors().border)
            .bg(cx.theme().colors().editor_background)
            .child(EditorElement::new(
                editor,
                git_commit_editor_style(font_size, cx),
            ))
    }

    fn render_option(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        cx: &mut Context<Self>,
        toggle: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Checkbox {
        let view = cx.weak_entity();
        Checkbox::new(id, checked.into())
            .label(label)
            .on_click(move |_, window, cx| {
                view.update(cx, |view, cx| toggle(view, window, cx))
                    .log_err();
            })
    }

    fn render_commit_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (can_commit, reason) = self.can_commit(cx);
        let (amend, signoff, skip_hooks, has_head, label, generate_message) =
            self.git_panel.update(cx, |git_panel, cx| {
                (
                    git_panel.amend_pending(),
                    git_panel.signoff_enabled(),
                    git_panel.skip_hooks_enabled(),
                    git_panel.head_commit(cx).is_some(),
                    if git_panel.amend_pending() {
                        "Amend"
                    } else {
                        "Commit"
                    },
                    git_panel.render_generate_commit_message_button(false, cx),
                )
            });
        let push_label = if amend {
            "Amend and Push"
        } else {
            "Commit and Push"
        };

        v_flex()
            .flex_none()
            .p_2()
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                h_flex()
                    .justify_between()
                    .child(Label::new("Commit Message").size(LabelSize::Small))
                    .children(generate_message),
            )
            .child(self.render_input(&self.message_editor, cx))
            .child(Label::new("Author").size(LabelSize::Small))
            .child(self.render_input(&self.author_editor, cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_3()
                    .when(has_head, |this| {
                        this.child(self.render_option(
                            "detailed-commit-amend",
                            "Amend",
                            amend,
                            cx,
                            move |this, _, cx| this.set_amend(!amend, cx),
                        ))
                    })
                    .child(self.render_option(
                        "detailed-commit-signoff",
                        "Sign-off",
                        signoff,
                        cx,
                        move |this, _, cx| {
                            this.git_panel.update(cx, |git_panel, cx| {
                                git_panel.set_signoff_enabled(!signoff, cx)
                            })
                        },
                    ))
                    .child(self.render_option(
                        "detailed-commit-skip-hooks",
                        "Skip hooks",
                        skip_hooks,
                        cx,
                        |this, window, cx| {
                            this.git_panel.update(cx, |git_panel, cx| {
                                git_panel.toggle_skip_hooks(&SkipHooks, window, cx)
                            })
                        },
                    )),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("detailed-commit-push", push_label)
                            .style(ButtonStyle::Outlined)
                            .disabled(!can_commit)
                            .tooltip(Tooltip::text(reason))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.commit(true, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("detailed-commit-commit", label)
                            .style(ButtonStyle::Filled)
                            .disabled(!can_commit)
                            .tooltip(Tooltip::text(reason))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.commit(false, window, cx)),
                            ),
                    ),
            )
    }

    fn render_diff(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self
            .selected
            .as_ref()
            .map(|repo_path| repo_path.as_ref().display(PathStyle::local()).into_owned());

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .when_some(path, |this, path| {
                this.child(
                    h_flex()
                        .px_2()
                        .py_1()
                        .justify_between()
                        .border_b_1()
                        .border_color(cx.theme().colors().border_variant)
                        .child(Label::new(path).size(LabelSize::Small))
                        .child(
                            Button::new("detailed-commit-open-file", "Open File")
                                .label_size(LabelSize::Small)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_selected_file(window, cx)
                                })),
                        ),
                )
            })
            .child(match &self.diff {
                Some(diff) => div()
                    .flex_1()
                    .min_h_0()
                    .child(diff.clone())
                    .into_any_element(),
                None => h_flex()
                    .flex_1()
                    .justify_center()
                    .child(
                        Label::new(if self.load_diff_task.is_some() {
                            "Loading diff…"
                        } else {
                            "No file selected"
                        })
                        .color(Color::Muted),
                    )
                    .into_any_element(),
            })
    }
}

fn parse_author(text: &str) -> Result<Option<(SharedString, SharedString)>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (name, email) = text
        .strip_suffix('>')
        .and_then(|rest| rest.split_once('<'))
        .ok_or(())?;
    let (name, email) = (name.trim(), email.trim());
    if name.is_empty() || email.is_empty() || email.contains(['<', '>']) {
        return Err(());
    }
    Ok(Some((name.to_string().into(), email.to_string().into())))
}

impl EventEmitter<()> for DetailedCommitView {}

impl Focusable for DetailedCommitView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.message_editor.focus_handle(cx)
    }
}

impl Item for DetailedCommitView {
    type Event = ();

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::GitBranch).color(Color::Muted))
    }

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "Commit Changes".into()
    }

    fn telemetry_event_text(&self) -> Option<&'static str> {
        Some("Detailed Commit View Opened")
    }
}

impl Render for DetailedCommitView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .key_context("GitCommit")
            .on_action(cx.listener(Self::on_commit))
            .on_action(cx.listener(Self::on_amend))
            .on_action(cx.listener(|this, action: &SkipHooks, window, cx| {
                this.git_panel.update(cx, |git_panel, cx| {
                    git_panel.toggle_skip_hooks(action, window, cx)
                })
            }))
            .when(!DisableAiSettings::get_global(cx).disable_ai, |this| {
                this.on_action(cx.listener(|this, _: &GenerateCommitMessage, _, cx| {
                    this.git_panel
                        .update(cx, |git_panel, cx| git_panel.generate_commit_message(cx))
                }))
            })
            .size_full()
            .items_start()
            .bg(cx.theme().colors().editor_background)
            .child(
                v_flex()
                    .w(rems(26.))
                    .flex_none()
                    .h_full()
                    .border_r_1()
                    .border_color(cx.theme().colors().border)
                    .bg(cx.theme().colors().panel_background)
                    .child(self.render_file_list(cx))
                    .child(self.render_commit_form(cx)),
            )
            .child(self.render_diff(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_author;

    #[test]
    fn parses_the_author_field() {
        assert_eq!(parse_author("  "), Ok(None));
        assert_eq!(
            parse_author("Ada Lovelace <ada@example.com>"),
            Ok(Some(("Ada Lovelace".into(), "ada@example.com".into())))
        );
        assert_eq!(parse_author("Ada Lovelace"), Err(()));
        assert_eq!(parse_author("<ada@example.com>"), Err(()));
        assert_eq!(parse_author("Ada <>"), Err(()));
        assert_eq!(parse_author("Ada <a> <b>"), Err(()));
    }
}
