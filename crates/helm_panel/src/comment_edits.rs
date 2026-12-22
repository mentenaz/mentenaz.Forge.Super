//! A comment on the conversation of an issue or pull request, and changing
//! or deleting your own.

use super::*;

impl HelmPanel {
    /// One posted comment, or the box rewriting it.
    pub(super) fn render_conversation_comment(
        &self,
        comment: &Comment,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = cx.theme();
        let (foreground, border) = (theme.foreground, theme.border);
        let id = comment.id;
        let author = comment
            .user
            .as_ref()
            .map(|user| user.login.clone())
            .unwrap_or_default();
        let mine = !self.account.is_empty() && author.eq_ignore_ascii_case(&self.account);
        let body = comment.body.clone().unwrap_or_default();
        let (quoted, written) = (body.clone(), body.clone());
        let editor = self
            .comment_edit
            .as_ref()
            .filter(|(editing, _)| *editing == id)
            .map(|(_, editor)| editor);

        v_flex()
            .gap_1()
            .pb_3()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_semibold()
                            .text_color(foreground)
                            .child(author),
                    )
                    .child(
                        Button::new(("helm-comment-quote", id))
                            .ghost()
                            .xsmall()
                            .label("Quote reply")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.quote_in_comment_box(&quoted, window, cx)
                            })),
                    )
                    .when(mine && editor.is_none(), |row| {
                        row.child(
                            Button::new(("helm-comment-edit", id))
                                .ghost()
                                .xsmall()
                                .label("Edit")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_comment(id, &written, window, cx)
                                })),
                        )
                        .child(
                            Button::new(("helm-comment-delete", id))
                                .ghost()
                                .xsmall()
                                .label("Delete")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.delete_comment(id, window, cx)
                                })),
                        )
                    }),
            )
            .child(match editor {
                Some(editor) => self.render_comment_edit(id, editor, cx).into_any_element(),
                None => div()
                    .text_sm()
                    .child(markdown(with_emojis(&body)))
                    .into_any_element(),
            })
            .child(self.render_comment_reactions(comment, cx))
    }

    fn render_comment_edit(&self, id: u64, editor: &Editor, cx: &mut Context<Self>) -> gpui::Div {
        let panel = cx.weak_entity();
        let body = render_editor(
            "helm-comment-edit-view",
            id,
            editor,
            move |preview, cx| {
                panel
                    .update(cx, |this, cx| {
                        if let Some((_, editor)) = this.comment_edit.as_mut() {
                            editor.preview = preview;
                            cx.notify();
                        }
                    })
                    .log_err();
            },
            cx,
        );
        v_flex().gap_2().child(body).child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new(("helm-comment-edit-cancel", id))
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .disabled(editor.sending)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.comment_edit = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(("helm-comment-edit-save", id))
                        .primary()
                        .xsmall()
                        .label(if editor.sending { "Saving…" } else { "Save" })
                        .disabled(editor.sending)
                        .on_click(cx.listener(move |this, _, _, cx| this.save_comment(id, cx))),
                ),
        )
    }

    fn edit_comment(&mut self, id: u64, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = Editor::new("Comment… Markdown works here.", window, cx);
        let body = body.to_string();
        editor.input.update(cx, |input, cx| {
            input.set_value(body, window, cx);
            input.focus(window, cx);
        });
        self.comment_edit = Some((id, editor));
        cx.notify();
    }

    fn save_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        let Some((_, editor)) = self
            .comment_edit
            .as_mut()
            .filter(|(editing, _)| *editing == id)
        else {
            return;
        };
        let body = editor.text(cx);
        if body.is_empty() || editor.sending {
            return;
        }
        editor.set_sending(true, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let saved = on_tokio(async move {
                gh_update_issue_comment(&repo.owner.login, &repo.name, id, &body, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started) {
                    return;
                }
                match saved {
                    Ok(saved) => {
                        if let Some(comment) = this
                            .detail_comments
                            .iter_mut()
                            .find(|comment| comment.id == id)
                        {
                            comment.body = saved.body;
                        }
                        this.comment_edit.take_if(|(editing, _)| *editing == id);
                    }
                    Err(error) => {
                        if let Some((_, editor)) = this
                            .comment_edit
                            .as_mut()
                            .filter(|(editing, _)| *editing == id)
                        {
                            editor.failed(&error, cx);
                        }
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn delete_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "Delete this comment?",
            Some("It is removed from GitHub and cannot be brought back."),
            &["Delete", "Cancel"],
            cx,
        );
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let deleted = on_tokio(async move {
                gh_delete_issue_comment(&repo.owner.login, &repo.name, id, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started) {
                    return;
                }
                match deleted {
                    Ok(()) => this.detail_comments.retain(|comment| comment.id != id),
                    Err(error) => this.notify(format!("Could not delete the comment: {error}"), cx),
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}
