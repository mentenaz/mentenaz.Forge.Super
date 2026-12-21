//! A thread's card in the review tab, and the reply being written under it.

use gpui::WeakEntity;
use helm_backend::github::helm_app_settings_url;

use super::super::review_threads::quote;
use super::*;

/// A reply not yet sent. It outlives a Refresh.
#[derive(Clone)]
pub(super) struct ReplyDraft {
    input: Entity<TextareaState>,
    suggestions: Entity<Suggestions>,
    preview: bool,
    sending: bool,
    error: Option<SharedString>,
    /// Whether the failure was GitHub not letting this account post.
    refused: bool,
}

impl PullReviewItem {
    /// Opens the reply box of a thread, adding `quoted` as a quote below
    /// anything already written there.
    fn open_reply(
        &mut self,
        thread: u64,
        quoted: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self.drafts.entry(thread).or_insert_with(|| {
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 12)
                    .placeholder("Reply… Markdown works here.")
            });
            ReplyDraft {
                suggestions: cx.new(|cx| Suggestions::new(input.clone(), cx)),
                input,
                preview: false,
                sending: false,
                error: None,
                refused: false,
            }
        });
        if draft.sending {
            return;
        }
        draft.preview = false;
        draft.input.update(cx, |input, cx| {
            if let Some(quoted) = quoted {
                let written = input.value().trim_end().to_string();
                let gap = if written.is_empty() { "" } else { "\n\n" };
                let text = format!("{written}{gap}{}\n\n", quote(quoted));
                input.set_value(text, window, cx);
            }
            let end = input.value().len();
            input.set_selected_range(end..end, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn send_reply(&mut self, thread: u64, cx: &mut Context<Self>) {
        let Some(draft) = self.drafts.get_mut(&thread) else {
            return;
        };
        let body = draft.input.read(cx).value().trim().to_string();
        if body.is_empty() || draft.sending {
            return;
        }
        draft.sending = true;
        draft.error = None;
        draft.refused = false;
        draft
            .suggestions
            .update(cx, |suggestions, cx| suggestions.set_disabled(true, cx));
        cx.notify();

        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let number = self.target.number;
        let gh_state = self.gh_state.clone();
        cx.spawn(async move |this, cx| {
            let sent = on_tokio(async move {
                gh_reply_to_review_comment(&owner, &name, number, thread, &body, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                match sent {
                    Ok(comment) => {
                        this.drafts.remove(&thread);
                        this.add_reply(thread, comment);
                    }
                    Err(error) => {
                        if let Some(draft) = this.drafts.get_mut(&thread) {
                            draft.sending = false;
                            draft
                                .suggestions
                                .update(cx, |suggestions, cx| suggestions.set_disabled(false, cx));
                            draft.refused = error.is_permission();
                            draft.error = Some(format!("Not sent: {error}").into());
                        }
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Shows a sent reply without loading the pull request again, which would
    /// lose the place in the diff.
    fn add_reply(&mut self, thread: u64, comment: ReviewComment) {
        let Some(shown) = Arc::make_mut(&mut self.threads)
            .iter_mut()
            .find(|shown| shown.first_comment_id() == Some(thread))
        else {
            return;
        };
        // A Refresh that ran while sending may have brought it already.
        if shown.comments.iter().any(|known| known.id == comment.id) {
            return;
        }
        if let Some(file) = self
            .files
            .iter_mut()
            .find(|file| file.path.as_ref() == shown.path)
        {
            file.comments += 1;
        }
        shown.comments.push(comment);
    }
}

/// A thread's comments, oldest first, and the reply to them. `on_its_line`
/// says whether it is shown under the line it is about, or has to say where
/// that was.
pub(super) fn render_thread(
    thread: &ReviewThread,
    on_its_line: bool,
    draft: Option<&ReplyDraft>,
    tab: &WeakEntity<PullReviewItem>,
    cx: &mut App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let place = match thread.anchor {
        Anchor::File => Some("On the whole file".to_string()),
        Anchor::Outdated { line } => Some(match line {
            Some(line) => format!("Outdated: was on line {line}"),
            None => "Outdated".to_string(),
        }),
        Anchor::Line { line, .. } if !on_its_line => Some(format!("On line {line}")),
        Anchor::Line { .. } => None,
    };
    let first = thread.first_comment_id();
    let comments = thread.comments.iter().enumerate().map(|(index, comment)| {
        let author = comment
            .user
            .as_ref()
            .map_or_else(|| "unknown".to_string(), |user| user.login.clone());
        // `2026-01-31T10:00:00Z`: the date is enough.
        let date = comment.created_at.get(..10).unwrap_or_default().to_string();
        let url = comment.html_url.clone();
        let body = comment.body.clone().unwrap_or_default();
        let quoted = body.clone();
        let tab = tab.clone();
        v_flex()
            .gap_1()
            .p_2()
            .when(index > 0, |comment| {
                comment.border_t_1().border_color(theme.border)
            })
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(div().font_semibold().child(author))
                    .child(div().text_color(theme.muted_foreground).child(date))
                    .child(div().flex_1())
                    .when_some(first, |row, first| {
                        row.child(
                            Button::new(("review-comment-quote", comment.id))
                                .ghost()
                                .xsmall()
                                .label("Quote reply")
                                .on_click(move |_, window, cx| {
                                    tab.update(cx, |tab, cx| {
                                        tab.open_reply(first, Some(&quoted), window, cx)
                                    })
                                    .log_err();
                                }),
                        )
                    })
                    .child(
                        Button::new(("review-comment-browser", comment.id))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .tooltip("Open in Browser")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            )
            .child(div().text_sm().child(TextView::markdown(
                ("review-comment", comment.id),
                with_emojis(&body),
            )))
    });
    let comments: Vec<_> = comments.collect();
    let reply = first.map(|first| {
        let url = thread
            .comments
            .first()
            .map(|comment| comment.html_url.clone())
            .unwrap_or_default();
        render_reply(first, url, draft, tab, cx)
    });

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
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .when_some(place, |card, place| {
                    card.child(
                        div()
                            .px_2()
                            .pt_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(place),
                    )
                })
                .children(comments)
                .children(reply),
        )
        .into_any_element()
}

/// The foot of a thread: a Reply button, or the reply being written. `url` is
/// the thread on GitHub, where files can be attached.
fn render_reply(
    thread: u64,
    url: String,
    draft: Option<&ReplyDraft>,
    tab: &WeakEntity<PullReviewItem>,
    cx: &mut App,
) -> gpui::Div {
    let theme = cx.theme();
    let footer = v_flex()
        .gap_2()
        .p_2()
        .border_t_1()
        .border_color(theme.border);
    let Some(draft) = draft else {
        let tab = tab.clone();
        return footer.child(
            h_flex().child(
                Button::new(("review-reply", thread))
                    .outline()
                    .xsmall()
                    .label("Reply")
                    .on_click(move |_, window, cx| {
                        tab.update(cx, |tab, cx| tab.open_reply(thread, None, window, cx))
                            .log_err();
                    }),
            ),
        );
    };

    let body = if draft.preview {
        let written = draft.input.read(cx).value().to_string();
        let written = if written.trim().is_empty() {
            "Nothing to preview.".to_string()
        } else {
            written
        };
        div()
            .min_h_16()
            .text_sm()
            .child(TextView::markdown(
                ("review-reply-preview", thread),
                with_emojis(&written),
            ))
            .into_any_element()
    } else {
        draft.suggestions.clone().into_any_element()
    };

    let theme = cx.theme();
    let tabs = tab.clone();
    let cancel = tab.clone();
    let send = tab.clone();
    footer
        .child(
            h_flex().child(
                ButtonGroup::new(("review-reply-view", thread))
                    .outline()
                    .xsmall()
                    .child(Button::new("write").label("Write").selected(!draft.preview))
                    .child(
                        Button::new("preview")
                            .label("Preview")
                            .selected(draft.preview),
                    )
                    .on_click(move |selected: &Vec<usize>, _, cx| {
                        let preview = selected.contains(&1);
                        tabs.update(cx, |tab, cx| {
                            if let Some(draft) = tab.drafts.get_mut(&thread) {
                                draft.preview = preview;
                                cx.notify();
                            }
                        })
                        .log_err();
                    }),
            ),
        )
        .child(body)
        .when_some(draft.error.clone(), |footer, error| {
            footer.child(div().text_xs().text_color(theme.danger).child(error))
        })
        .child(
            h_flex()
                .gap_2()
                .child(
                    Button::new(("review-reply-attach", thread))
                        .ghost()
                        .xsmall()
                        .icon(IconName::ExternalLink)
                        .label("Attach in Browser")
                        .tooltip("Screenshots and videos are added on github.com")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
                .when(draft.refused, |row| {
                    row.child(
                        Button::new(("review-reply-access", thread))
                            .ghost()
                            .xsmall()
                            .label("Helm's GitHub Access")
                            .on_click(|_, _, cx| cx.open_url(&helm_app_settings_url())),
                    )
                })
                .child(div().flex_1())
                .child(
                    Button::new(("review-reply-cancel", thread))
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .disabled(draft.sending)
                        .on_click(move |_, _, cx| {
                            cancel
                                .update(cx, |tab, cx| {
                                    tab.drafts.remove(&thread);
                                    cx.notify();
                                })
                                .log_err();
                        }),
                )
                .child(
                    Button::new(("review-reply-send", thread))
                        .primary()
                        .xsmall()
                        .label(if draft.sending { "Sending…" } else { "Send" })
                        .disabled(draft.sending)
                        .on_click(move |_, _, cx| {
                            send.update(cx, |tab, cx| tab.send_reply(thread, cx))
                                .log_err();
                        }),
                ),
        )
}
