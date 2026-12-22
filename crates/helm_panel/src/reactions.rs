//! The reactions under a comment: the counts, and adding or taking off one's
//! own.

use std::rc::Rc;

use super::*;

/// What was clicked.
#[derive(Clone, Copy)]
pub(super) enum Choice {
    /// Show or hide the choices.
    Pick,
    /// Add this reaction, or take it off.
    Toggle(&'static str),
}

/// GitHub's eight, with the name its API knows each by.
const KINDS: [(&str, &str); 8] = [
    ("+1", "👍"),
    ("-1", "👎"),
    ("laugh", "😄"),
    ("hooray", "🎉"),
    ("confused", "😕"),
    ("heart", "❤️"),
    ("rocket", "🚀"),
    ("eyes", "👀"),
];

fn count(reactions: &Reactions, content: &str) -> u64 {
    match content {
        "+1" => reactions.plus_one,
        "-1" => reactions.minus_one,
        "laugh" => reactions.laugh,
        "hooray" => reactions.hooray,
        "confused" => reactions.confused,
        "heart" => reactions.heart,
        "rocket" => reactions.rocket,
        "eyes" => reactions.eyes,
        _ => 0,
    }
}

pub(super) fn render_reactions(
    comment: u64,
    reactions: &Reactions,
    picking: bool,
    on_choice: impl Fn(Choice, &mut App) + 'static,
) -> gpui::Div {
    let on_choice = Rc::new(on_choice);
    let button = |name: &'static str, index: usize, label: String, choice: Choice| {
        let on_choice = on_choice.clone();
        Button::new((name, comment * 16 + index as u64))
            .ghost()
            .xsmall()
            .label(label)
            .on_click(move |_, _, cx| on_choice(choice, cx))
    };
    h_flex()
        .flex_wrap()
        .gap_1()
        .children(
            KINDS
                .iter()
                .enumerate()
                .filter(|(_, (content, _))| count(reactions, content) > 0)
                .map(|(index, (content, emoji))| {
                    button(
                        "helm-reaction",
                        index,
                        format!("{emoji} {}", count(reactions, content)),
                        Choice::Toggle(content),
                    )
                    .outline()
                }),
        )
        .child(button(
            "helm-reaction-add",
            0,
            if picking { "Close" } else { "React" }.to_string(),
            Choice::Pick,
        ))
        .when(picking, |row| {
            row.children(KINDS.iter().enumerate().map(|(index, (content, emoji))| {
                button(
                    "helm-reaction-pick",
                    index,
                    emoji.to_string(),
                    Choice::Toggle(content),
                )
            }))
        })
}

impl HelmPanel {
    /// The reactions under a comment of the conversation.
    pub(super) fn render_comment_reactions(
        &self,
        comment: &Comment,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let id = comment.id;
        let panel = cx.weak_entity();
        render_reactions(
            id,
            &comment.reactions,
            self.reaction_picking == Some(id),
            move |choice, cx| {
                panel
                    .update(cx, |this, cx| match choice {
                        Choice::Pick => {
                            this.reaction_picking =
                                (this.reaction_picking != Some(id)).then_some(id);
                            cx.notify();
                        }
                        Choice::Toggle(content) => this.toggle_comment_reaction(id, content, cx),
                    })
                    .log_err();
            },
        )
    }

    fn toggle_comment_reaction(
        &mut self,
        comment: u64,
        content: &'static str,
        cx: &mut Context<Self>,
    ) {
        let (Some(repo), false) = (self.selected_repo.clone(), self.account.is_empty()) else {
            return;
        };
        let Some(number) = self
            .selected_pr
            .as_ref()
            .filter(|_| self.screen == HelmScreen::PrDetail)
            .map(|pr| pr.number)
            .or_else(|| self.selected_issue.as_ref().map(|issue| issue.number))
        else {
            return;
        };
        self.reaction_picking = None;
        cx.notify();
        let login = self.account.clone();
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let done = on_tokio(async move {
                gh_toggle_reaction(
                    &repo.owner.login,
                    &repo.name,
                    false,
                    comment,
                    content,
                    &login,
                    &gh_state,
                )
                .await
            })
            .await;
            this.update(cx, |this, cx| {
                if !this.is_current_state(&started) {
                    return;
                }
                match done {
                    Ok(()) => this.fetch_detail_comments(number, true, cx),
                    Err(error) => this.notify(format!("Could not react: {error}"), cx),
                }
            })
            .log_err();
        })
        .detach();
    }
}
