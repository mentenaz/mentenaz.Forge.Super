//! New comments on the lines of a pull request's diff: writing them, posting
//! one at once, or holding several and sending them with a review.

use gpui::{ElementId, WeakEntity};
use gpui_component::{
    diff::DiffLineRange,
    tab::{Tab, TabBar, TabVariant},
};
use helm_backend::github::helm_app_settings_url;

use super::super::review_threads::{lines_label, new_comment};
use super::*;

/// A comment on lines that GitHub does not have yet. It is kept on this
/// computer (see `pending`) until it is posted or removed.
pub(super) struct LineNote {
    pub(super) id: u64,
    pub(super) range: DiffLineRange,
    pub(super) editor: Editor,
    /// Held for the review, rather than still being written.
    pub(super) held: bool,
}

/// A text box with its Write and Preview tabs, and how sending it went.
#[derive(Clone)]
pub(crate) struct Editor {
    pub(crate) input: Entity<TextareaState>,
    suggestions: Entity<Suggestions>,
    pub(crate) preview: bool,
    pub(crate) sending: bool,
    error: Option<SharedString>,
    /// Whether the failure was GitHub not letting this account post.
    refused: bool,
}

impl Editor {
    pub(crate) fn new(placeholder: &'static str, window: &mut Window, cx: &mut App) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder(placeholder)
        });
        Self {
            suggestions: cx.new(|cx| Suggestions::new(input.clone(), cx)),
            input,
            preview: false,
            sending: false,
            error: None,
            refused: false,
        }
    }

    pub(crate) fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    pub(crate) fn set_sending(&mut self, sending: bool, cx: &mut App) {
        self.sending = sending;
        if sending {
            self.error = None;
            self.refused = false;
        }
        self.suggestions
            .update(cx, |suggestions, cx| suggestions.set_disabled(sending, cx));
    }

    pub(crate) fn failed(&mut self, error: &GhError, cx: &mut App) {
        self.set_sending(false, cx);
        self.refused = error.is_permission();
        self.error = Some(format!("Not sent: {error}").into());
    }
}

/// The review being finished: its verdict and summary.
#[derive(Clone)]
pub(super) struct FinishReview {
    editor: Editor,
    verdict: ReviewVerdict,
}

fn range_comment(range: &DiffLineRange, body: String) -> NewReviewComment {
    new_comment(
        range.path().to_string(),
        (range.start(), range.side() == DiffSide::Original),
        (range.end(), range.end_side() == DiffSide::Original),
        body,
    )
}

fn range_label(range: &DiffLineRange) -> String {
    lines_label(range.start(), range.end())
}

impl PullReviewItem {
    pub(super) fn held_count(&self) -> usize {
        self.notes.iter().filter(|note| note.held).count()
    }

    fn note_mut(&mut self, id: u64) -> Option<&mut LineNote> {
        self.notes.iter_mut().find(|note| note.id == id)
    }

    /// Opens a comment box under `range`, or returns to the one already there.
    pub(super) fn add_note(
        &mut self,
        range: DiffLineRange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff
            .update(cx, |diff, cx| diff.set_selected_lines(None, cx));
        let existing = self
            .notes
            .iter()
            .find(|note| !note.held && note.range == range);
        let input = match existing {
            Some(note) => note.editor.input.clone(),
            None => {
                let editor = Editor::new("Comment… Markdown works here.", window, cx);
                let input = editor.input.clone();
                self.next_note += 1;
                self.notes.push(LineNote {
                    id: self.next_note,
                    range,
                    editor,
                    held: false,
                });
                input
            }
        };
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn hold_note(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(note) = self.note_mut(id)
            && !note.editor.text(cx).is_empty()
        {
            note.held = true;
            note.editor.preview = false;
            note.editor.error = None;
            self.save_pending(cx);
            cx.notify();
        }
    }

    fn edit_note(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(note) = self.note_mut(id) {
            note.held = false;
            note.editor
                .input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }
    }

    fn remove_note(&mut self, id: u64, cx: &mut Context<Self>) {
        self.notes.retain(|note| note.id != id);
        self.save_pending(cx);
        cx.notify();
    }

    /// Posts one comment on its own, without a review.
    fn post_note(&mut self, id: u64, cx: &mut Context<Self>) {
        let commit = self.head_sha.clone();
        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let number = self.target.number;
        let gh_state = self.gh_state.clone();
        let Some(note) = self.note_mut(id) else {
            return;
        };
        let body = note.editor.text(cx);
        if body.is_empty() || note.editor.sending {
            return;
        }
        let comment = range_comment(&note.range, body);
        note.editor.set_sending(true, cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let sent = on_tokio(async move {
                gh_create_review_comment(&owner, &name, number, &commit, &comment, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                match sent {
                    Ok(comment) => {
                        this.remove_note(id, cx);
                        this.add_thread(comment);
                        // The new thread's state, so it can be resolved.
                        this.reload_comments(cx);
                    }
                    Err(error) => {
                        if let Some(note) = this.note_mut(id) {
                            note.editor.failed(&error, cx);
                        }
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Shows a comment just posted without loading the pull request again,
    /// which would lose the place in the diff.
    fn add_thread(&mut self, comment: ReviewComment) {
        // A Refresh that ran while sending may have brought it already.
        if self
            .threads
            .iter()
            .any(|thread| thread.comments.iter().any(|known| known.id == comment.id))
        {
            return;
        }
        Arc::make_mut(&mut self.threads).extend(group_threads(vec![comment]));
        self.count_comments();
    }

    pub(super) fn toggle_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish.take().is_none() {
            let editor = Editor::new("Summary… Markdown works here.", window, cx);
            editor.input.update(cx, |input, cx| input.focus(window, cx));
            self.finish = Some(FinishReview {
                editor,
                verdict: ReviewVerdict::Comment,
            });
        }
        cx.notify();
    }

    fn submit_review(&mut self, cx: &mut Context<Self>) {
        let held: Vec<(u64, NewReviewComment)> = self
            .notes
            .iter()
            .filter(|note| note.held)
            .map(|note| (note.id, range_comment(&note.range, note.editor.text(cx))))
            .collect();
        let Some(finish) = self.finish.as_mut() else {
            return;
        };
        if finish.editor.sending {
            return;
        }
        let verdict = finish.verdict;
        let summary = finish.editor.text(cx);
        let missing = match verdict {
            ReviewVerdict::RequestChanges if summary.is_empty() => {
                Some("Say what should change in the summary.")
            }
            ReviewVerdict::Comment if summary.is_empty() && held.is_empty() => {
                Some("Write a summary, or add a comment on a line.")
            }
            _ => None,
        };
        if let Some(missing) = missing {
            finish.editor.error = Some(missing.into());
            cx.notify();
            return;
        }
        finish.editor.set_sending(true, cx);
        cx.notify();

        let commit = self.head_sha.clone();
        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let number = self.target.number;
        let gh_state = self.gh_state.clone();
        let (ids, comments): (Vec<u64>, Vec<NewReviewComment>) = held.into_iter().unzip();
        cx.spawn(async move |this, cx| {
            let sent = on_tokio(async move {
                gh_create_review(
                    &owner, &name, number, &commit, verdict, &summary, &comments, &gh_state,
                )
                .await
            })
            .await;
            this.update(cx, |this, cx| {
                match sent {
                    Ok(()) => {
                        this.finish = None;
                        this.notes.retain(|note| !ids.contains(&note.id));
                        this.save_pending(cx);
                        this.reload_comments(cx);
                    }
                    Err(error) => {
                        if let Some(finish) = this.finish.as_mut() {
                            finish.editor.failed(&error, cx);
                        }
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Reads the comments again, leaving the diff where it is.
    pub(super) fn reload_comments(&mut self, cx: &mut Context<Self>) {
        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let number = self.target.number;
        let gh_state = self.gh_state.clone();
        cx.spawn(async move |this, cx| {
            let (comments, states) = on_tokio(async move {
                tokio::join!(
                    gh_list_review_comments(&owner, &name, number, &gh_state),
                    gh_list_review_threads(&owner, &name, number, &gh_state),
                )
            })
            .await;
            this.update(cx, |this, cx| {
                this.set_comments(comments);
                this.set_thread_states(states);
                this.count_comments();
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// The panel under the header where a review is finished.
    pub(super) fn render_finish(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let finish = self.finish.as_ref()?;
        let held = self.held_count();
        let writing = self.notes.len() - held;
        // GitHub only takes a plain comment from the pull request's author.
        let own = !self.viewer.is_empty() && self.viewer.eq_ignore_ascii_case(&self.author);
        let verdicts = [
            ("finish-comment", "Comment", ReviewVerdict::Comment),
            ("finish-approve", "Approve", ReviewVerdict::Approve),
            (
                "finish-changes",
                "Request changes",
                ReviewVerdict::RequestChanges,
            ),
        ];
        let theme = cx.theme();
        let mut note = match held {
            0 => "No line comments to send with it.".to_string(),
            1 => "Sends 1 pending line comment with it.".to_string(),
            count => format!("Sends {count} pending line comments with it."),
        };
        if writing > 0 {
            note.push_str(" Comments still being written are not included.");
        }
        let muted = theme.muted_foreground;
        let border = theme.border;
        let sending = finish.editor.sending;

        let this = cx.weak_entity();
        let tabs = this.clone();
        let body = render_editor(
            "finish-view",
            0,
            &finish.editor,
            move |preview, cx| {
                tabs.update(cx, |tab, cx| {
                    if let Some(finish) = tab.finish.as_mut() {
                        finish.editor.preview = preview;
                        cx.notify();
                    }
                })
                .log_err();
            },
            cx,
        );

        Some(
            v_flex()
                .flex_none()
                .w_full()
                .p_3()
                .gap_2()
                .border_b_1()
                .border_color(border)
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(720.))
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_1()
                                .children(verdicts.map(|(id, label, verdict)| {
                                    let blocked = own && verdict != ReviewVerdict::Comment;
                                    Button::new(id)
                                        .outline()
                                        .xsmall()
                                        .label(label)
                                        .selected(finish.verdict == verdict)
                                        .disabled(sending || blocked)
                                        .when(blocked, |button| {
                                            button.tooltip("Not on your own pull request")
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(finish) = this.finish.as_mut() {
                                                finish.verdict = verdict;
                                                finish.editor.error = None;
                                                cx.notify();
                                            }
                                        }))
                                })),
                        )
                        .child(body)
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().text_xs().text_color(muted).child(note))
                                .child(div().flex_1())
                                .child(
                                    Button::new("finish-cancel")
                                        .ghost()
                                        .xsmall()
                                        .label("Cancel")
                                        .disabled(sending)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.finish = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("finish-submit")
                                        .primary()
                                        .xsmall()
                                        .label(if sending {
                                            "Submitting…"
                                        } else {
                                            "Submit review"
                                        })
                                        .disabled(sending)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.submit_review(cx)),
                                        ),
                                ),
                        ),
                ),
        )
    }
}

/// The Write and Preview tabs, what they show, and the last error.
pub(crate) fn render_editor(
    name: &'static str,
    id: u64,
    editor: &Editor,
    on_preview: impl Fn(bool, &mut App) + 'static,
    cx: &mut App,
) -> gpui::Div {
    let body = if editor.preview {
        let written = editor.text(cx);
        let written = if written.is_empty() {
            "Nothing to preview.".to_string()
        } else {
            written
        };
        div()
            .min_h_16()
            .text_sm()
            .child(TextView::markdown(
                (ElementId::Name(name.into()), format!("preview-{id}")),
                with_emojis(&written),
            ))
            .into_any_element()
    } else {
        editor.suggestions.clone().into_any_element()
    };
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .child(
            TabBar::new((name, id))
                .with_variant(TabVariant::Underline)
                .xsmall()
                .selected_index(usize::from(editor.preview))
                .child(Tab::new().label("Write"))
                .child(Tab::new().label("Preview"))
                .on_click(move |selected: &usize, _, cx| on_preview(*selected == 1, cx)),
        )
        .child(body)
        .when_some(editor.error.clone(), |column, error| {
            column.child(div().text_xs().text_color(theme.danger).child(error))
        })
        .when(editor.refused, |column| {
            column.child(
                h_flex().child(
                    Button::new(("editor-access", id))
                        .ghost()
                        .xsmall()
                        .label("Helm's GitHub Access")
                        .on_click(|_, _, cx| cx.open_url(&helm_app_settings_url())),
                ),
            )
        })
}

/// What a note's card needs to show, taken out of the tab for the renderer.
#[derive(Clone)]
pub(super) struct NoteCard {
    pub(super) id: u64,
    pub(super) range: DiffLineRange,
    editor: Editor,
    held: bool,
}

impl NoteCard {
    pub(super) fn new(note: &LineNote) -> Self {
        Self {
            id: note.id,
            range: note.range.clone(),
            editor: note.editor.clone(),
            held: note.held,
        }
    }
}

/// A comment being written, or held for the review. `reviewing` says whether
/// any comment is already held.
pub(super) fn render_note(
    note: &NoteCard,
    reviewing: bool,
    tab: &WeakEntity<PullReviewItem>,
    cx: &mut App,
) -> gpui::AnyElement {
    let id = note.id;
    let body = if note.held {
        let written = note.editor.text(cx);
        let (edit, delete) = (tab.clone(), tab.clone());
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .child(TextView::markdown(("line-note", id), with_emojis(&written))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .child(
                        Button::new(("line-note-delete", id))
                            .ghost()
                            .xsmall()
                            .label("Delete")
                            .on_click(move |_, _, cx| {
                                delete
                                    .update(cx, |tab, cx| tab.remove_note(id, cx))
                                    .log_err();
                            }),
                    )
                    .child(
                        Button::new(("line-note-edit", id))
                            .outline()
                            .xsmall()
                            .label("Edit")
                            .on_click(move |_, window, cx| {
                                edit.update(cx, |tab, cx| tab.edit_note(id, window, cx))
                                    .log_err();
                            }),
                    ),
            )
    } else {
        let tabs = tab.clone();
        let editor = render_editor(
            "line-note-view",
            id,
            &note.editor,
            move |preview, cx| {
                tabs.update(cx, |tab, cx| {
                    if let Some(note) = tab.note_mut(id) {
                        note.editor.preview = preview;
                        cx.notify();
                    }
                })
                .log_err();
            },
            cx,
        );
        let sending = note.editor.sending;
        let (cancel, single, hold) = (tab.clone(), tab.clone(), tab.clone());
        v_flex().gap_2().child(editor).child(
            h_flex()
                .gap_2()
                .child(div().flex_1())
                .child(
                    Button::new(("line-note-cancel", id))
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .disabled(sending)
                        .on_click(move |_, _, cx| {
                            cancel
                                .update(cx, |tab, cx| tab.remove_note(id, cx))
                                .log_err();
                        }),
                )
                // GitHub takes no single comment while a review is pending.
                .when(!reviewing, |row| {
                    row.child(
                        Button::new(("line-note-single", id))
                            .outline()
                            .xsmall()
                            .label(if sending {
                                "Sending…"
                            } else {
                                "Add single comment"
                            })
                            .disabled(sending)
                            .on_click(move |_, _, cx| {
                                single.update(cx, |tab, cx| tab.post_note(id, cx)).log_err();
                            }),
                    )
                })
                .child(
                    Button::new(("line-note-hold", id))
                        .primary()
                        .xsmall()
                        .label(if reviewing {
                            "Add to review"
                        } else {
                            "Start a review"
                        })
                        .disabled(sending)
                        .on_click(move |_, _, cx| {
                            hold.update(cx, |tab, cx| tab.hold_note(id, cx)).log_err();
                        }),
                ),
        )
    };

    let theme = cx.theme();
    div()
        .w_full()
        .p_2()
        // The diff is set in a code font; comments are prose.
        .font_family(theme.font_family.clone())
        .child(
            v_flex()
                .w_full()
                .max_w(px(720.))
                .gap_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(if note.held {
                    theme.warning
                } else {
                    theme.border
                })
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(range_label(&note.range))
                        .when(note.held, |row| {
                            row.child(div().text_color(theme.warning).child("Pending"))
                        }),
                )
                .child(body),
        )
        .into_any_element()
}
