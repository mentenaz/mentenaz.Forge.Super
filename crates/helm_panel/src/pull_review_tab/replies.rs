//! A thread's card in the review tab, and the reply being written under it.

use super::super::review_threads::{lines_label, quote};
use super::line_comments::{Editor, render_editor};
use super::*;
use crate::reactions::{Choice, render_reactions};
use gpui::WeakEntity;

/// What the signed-in account may change on a card: its own comments.
pub(super) struct Own<'a> {
    pub(super) viewer: &'a str,
    pub(super) edits: &'a HashMap<u64, Editor>,
    pub(super) picking: Option<u64>,
}

/// Where a thread stands, for its card.
pub(super) struct Resolution {
    pub(super) state: ThreadState,
    /// Shown in full although resolved.
    pub(super) expanded: bool,
    /// Being resolved or unresolved.
    pub(super) busy: bool,
}

impl PullReviewItem {
    fn start_edit(&mut self, id: u64, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.edits.entry(id).or_insert_with(|| {
            let editor = Editor::new("Comment… Markdown works here.", window, cx);
            let body = body.to_string();
            editor
                .input
                .update(cx, |input, cx| input.set_value(body, window, cx));
            editor
        });
        editor.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn save_edit(&mut self, id: u64, cx: &mut Context<Self>) {
        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let gh_state = self.gh_state.clone();
        let Some(editor) = self.edits.get_mut(&id) else {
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
                gh_update_review_comment(&owner, &name, id, &body, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| {
                match saved {
                    Ok(saved) => {
                        this.edits.remove(&id);
                        if let Some(comment) = Arc::make_mut(&mut this.threads)
                            .iter_mut()
                            .flat_map(|thread| thread.comments.iter_mut())
                            .find(|comment| comment.id == id)
                        {
                            comment.body = saved.body;
                        }
                    }
                    Err(error) => {
                        if let Some(editor) = this.edits.get_mut(&id) {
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
        let answer = window.prompt(
            PromptLevel::Warning,
            "Delete this comment?",
            Some("It is removed from GitHub and cannot be brought back."),
            &["Delete", "Cancel"],
            cx,
        );
        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let gh_state = self.gh_state.clone();
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let deleted =
                on_tokio(
                    async move { gh_delete_review_comment(&owner, &name, id, &gh_state).await },
                )
                .await;
            this.update(cx, |this, cx| {
                match deleted {
                    Ok(()) => {
                        this.edits.remove(&id);
                        this.reload_comments(cx);
                    }
                    Err(error) => {
                        this.comment_notice =
                            Some(format!("Could not delete the comment: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn toggle_expanded(&mut self, thread: u64, cx: &mut Context<Self>) {
        if !self.expanded.remove(&thread) {
            self.expanded.insert(thread);
        }
        cx.notify();
    }

    fn set_resolved(&mut self, thread: u64, resolved: bool, cx: &mut Context<Self>) {
        let Some(id) = self.states.get(&thread).map(|state| state.id.clone()) else {
            return;
        };
        if !self.resolving.insert(thread) {
            return;
        }
        cx.notify();
        let gh_state = self.gh_state.clone();
        cx.spawn(async move |this, cx| {
            let done =
                on_tokio(async move { gh_set_thread_resolved(&id, resolved, &gh_state).await })
                    .await;
            this.update(cx, |this, cx| {
                this.resolving.remove(&thread);
                match done {
                    Ok(()) => {
                        // Folded away again, whichever it was before.
                        this.expanded.remove(&thread);
                        this.reload_comments(cx);
                    }
                    Err(error) => {
                        let doing = if resolved { "resolve" } else { "unresolve" };
                        this.comment_notice =
                            Some(format!("Could not {doing} the thread: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Opens the reply box of a thread, adding `quoted` as a quote below
    /// anything already written there.
    fn open_reply(
        &mut self,
        thread: u64,
        quoted: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self
            .drafts
            .entry(thread)
            .or_insert_with(|| Editor::new("Reply… Markdown works here.", window, cx));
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
        let body = draft.text(cx);
        if body.is_empty() || draft.sending {
            return;
        }
        draft.set_sending(true, cx);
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
                            draft.failed(&error, cx);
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
#[allow(clippy::too_many_arguments)]
/// The reactions under a comment on a line.
fn reaction_bar(
    comment: &ReviewComment,
    picking: Option<u64>,
    tab: &WeakEntity<PullReviewItem>,
) -> gpui::Div {
    let id = comment.id;
    let tab = tab.clone();
    render_reactions(
        id,
        &comment.reactions,
        picking == Some(id),
        move |choice, cx| {
            tab.update(cx, |tab, cx| match choice {
                Choice::Pick => {
                    tab.reaction_picking = (tab.reaction_picking != Some(id)).then_some(id);
                    cx.notify();
                }
                Choice::Toggle(content) => tab.toggle_reaction(id, content, cx),
            })
            .log_err();
        },
    )
}

pub(super) fn render_thread(
    thread: &ReviewThread,
    on_its_line: bool,
    draft: Option<&Editor>,
    resolution: Option<Resolution>,
    own: Own,
    tab: &WeakEntity<PullReviewItem>,
    cx: &mut App,
) -> gpui::AnyElement {
    let lines = |line: usize| lines_label(thread.start.unwrap_or(line), line);
    let place = match thread.anchor {
        Anchor::File => Some("On the whole file".to_string()),
        Anchor::Outdated { line } => Some(match line {
            Some(line) => format!("Outdated: was on {}", lines(line).to_lowercase()),
            None => "Outdated".to_string(),
        }),
        Anchor::Line { line, .. } if !on_its_line => {
            Some(format!("On {}", lines(line).to_lowercase()))
        }
        Anchor::Line { line, .. } => Some(lines(line)),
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
        let id = comment.id;
        let mine = !own.viewer.is_empty() && author.eq_ignore_ascii_case(own.viewer);
        let editing = own.edits.get(&id);
        let shown = match editing {
            Some(editor) => render_edit(id, editor, tab, cx).into_any_element(),
            None => div()
                .text_sm()
                .child(TextView::markdown(
                    ("review-comment", comment.id),
                    with_emojis(&body),
                ))
                .into_any_element(),
        };
        let written = body.clone();
        let (edit, delete) = (tab.clone(), tab.clone());
        let reacting = reaction_bar(comment, own.picking, tab);
        let tab = tab.clone();
        let theme = cx.theme();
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
                    .when(mine && editing.is_none(), |row| {
                        row.child(
                            Button::new(("review-comment-edit", id))
                                .ghost()
                                .xsmall()
                                .label("Edit")
                                .on_click(move |_, window, cx| {
                                    edit.update(cx, |tab, cx| {
                                        tab.start_edit(id, &written, window, cx)
                                    })
                                    .log_err();
                                }),
                        )
                        .child(
                            Button::new(("review-comment-delete", id))
                                .ghost()
                                .xsmall()
                                .label("Delete")
                                .on_click(move |_, window, cx| {
                                    delete
                                        .update(cx, |tab, cx| tab.delete_comment(id, window, cx))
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
            .child(shown)
            .child(reacting)
    });
    let comments: Vec<_> = comments.collect();
    let count = comments.len();
    // A resolved thread is one line until asked for.
    let folded = resolution
        .as_ref()
        .is_some_and(|resolution| resolution.state.resolved && !resolution.expanded);
    let resolved = match (first, &resolution) {
        (Some(first), Some(resolution)) if resolution.state.resolved => {
            Some(render_resolved(first, resolution, count, tab, cx))
        }
        _ => None,
    };
    let comments = (!folded).then_some(comments).unwrap_or_default();
    let reply = first.filter(|_| !folded).map(|first| {
        let url = thread
            .comments
            .first()
            .map(|comment| comment.html_url.clone())
            .unwrap_or_default();
        let resolve = resolution
            .as_ref()
            .filter(|resolution| !resolution.state.resolved && resolution.state.can_resolve)
            .map(|resolution| resolve_button(first, true, resolution.busy, tab));
        render_reply(first, url, draft, resolve, tab, cx)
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
                .children(resolved)
                .children(comments)
                .children(reply),
        )
        .into_any_element()
}

/// A posted comment being rewritten.
fn render_edit(
    id: u64,
    editor: &Editor,
    tab: &WeakEntity<PullReviewItem>,
    cx: &mut App,
) -> gpui::Div {
    let tabs = tab.clone();
    let body = render_editor(
        "review-edit-view",
        id,
        editor,
        move |preview, cx| {
            tabs.update(cx, |tab, cx| {
                if let Some(editor) = tab.edits.get_mut(&id) {
                    editor.preview = preview;
                    cx.notify();
                }
            })
            .log_err();
        },
        cx,
    );
    let (cancel, save) = (tab.clone(), tab.clone());
    v_flex().gap_2().child(body).child(
        h_flex()
            .justify_end()
            .gap_2()
            .child(
                Button::new(("review-edit-cancel", id))
                    .ghost()
                    .xsmall()
                    .label("Cancel")
                    .disabled(editor.sending)
                    .on_click(move |_, _, cx| {
                        cancel
                            .update(cx, |tab, cx| {
                                tab.edits.remove(&id);
                                cx.notify();
                            })
                            .log_err();
                    }),
            )
            .child(
                Button::new(("review-edit-save", id))
                    .primary()
                    .xsmall()
                    .label(if editor.sending { "Saving…" } else { "Save" })
                    .disabled(editor.sending)
                    .on_click(move |_, _, cx| {
                        save.update(cx, |tab, cx| tab.save_edit(id, cx)).log_err();
                    }),
            ),
    )
}

fn resolve_button(
    thread: u64,
    resolve: bool,
    busy: bool,
    tab: &WeakEntity<PullReviewItem>,
) -> Button {
    let tab = tab.clone();
    Button::new(("review-resolve", thread))
        .ghost()
        .xsmall()
        .label(match (resolve, busy) {
            (true, false) => "Resolve",
            (true, true) => "Resolving…",
            (false, false) => "Unresolve",
            (false, true) => "Unresolving…",
        })
        .disabled(busy)
        .on_click(move |_, _, cx| {
            tab.update(cx, |tab, cx| tab.set_resolved(thread, resolve, cx))
                .log_err();
        })
}

/// The line that stands for a resolved thread.
fn render_resolved(
    thread: u64,
    resolution: &Resolution,
    comments: usize,
    tab: &WeakEntity<PullReviewItem>,
    cx: &mut App,
) -> gpui::Div {
    let theme = cx.theme();
    let by = resolution.state.resolved_by.as_ref().map_or_else(
        || "Resolved".to_string(),
        |login| format!("Resolved by {login}"),
    );
    let count = match comments {
        1 => "1 comment".to_string(),
        count => format!("{count} comments"),
    };
    let show = tab.clone();
    h_flex()
        .gap_2()
        .px_2()
        .py_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(Icon::new(IconName::Check).xsmall())
        .child(format!("{by} · {count}"))
        .child(div().flex_1())
        .child(
            Button::new(("review-resolved-show", thread))
                .ghost()
                .xsmall()
                .label(if resolution.expanded { "Hide" } else { "Show" })
                .on_click(move |_, _, cx| {
                    show.update(cx, |tab, cx| tab.toggle_expanded(thread, cx))
                        .log_err();
                }),
        )
        .when(resolution.state.can_unresolve, |row| {
            row.child(resolve_button(thread, false, resolution.busy, tab))
        })
}

/// The foot of a thread: a Reply button, or the reply being written. `url` is
/// the thread on GitHub, where files can be attached.
fn render_reply(
    thread: u64,
    url: String,
    draft: Option<&Editor>,
    resolve: Option<Button>,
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
        let reply = Button::new(("review-reply", thread))
            .outline()
            .xsmall()
            .label("Reply")
            .on_click(move |_, window, cx| {
                tab.update(cx, |tab, cx| tab.open_reply(thread, None, window, cx))
                    .log_err();
            });
        return footer.child(h_flex().justify_between().child(reply).children(resolve));
    };

    let tabs = tab.clone();
    let body = render_editor(
        "review-reply-view",
        thread,
        draft,
        move |preview, cx| {
            tabs.update(cx, |tab, cx| {
                if let Some(draft) = tab.drafts.get_mut(&thread) {
                    draft.preview = preview;
                    cx.notify();
                }
            })
            .log_err();
        },
        cx,
    );
    let cancel = tab.clone();
    let send = tab.clone();
    footer.child(body).child(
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
