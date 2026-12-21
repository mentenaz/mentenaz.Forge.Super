//! A comment box with a dropdown of suggestions: emoji shortcodes after `:`,
//! and Markdown blocks after `/` at the start of a line. Up and Down choose,
//! Enter or Tab takes the choice, and Escape closes the list.

use gpui::{Anchor, anchored, deferred};
use gpui_component::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};

use super::shortcodes::github_names;
use super::*;

const MOST_SHOWN: usize = 8;
/// What `/` offers: the name, what it is, and the text it puts in, where `|`
/// marks where the cursor ends up.
const COMMANDS: &[(&str, &str, &str)] = &[
    ("code", "Code block", "```\n|\n```\n"),
    (
        "details",
        "Collapsed section",
        "<details>\n<summary>|</summary>\n\n</details>\n",
    ),
    ("quote", "Quote", "> |"),
    ("table", "Table", "| | Column |\n| --- | --- |\n| | |\n"),
    ("tasklist", "Task list", "- [ ] |"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Emoji,
    Command,
}

/// The word being typed that there may be suggestions for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Query {
    /// Where the `:` or `/` is.
    start: usize,
    kind: Kind,
    word: String,
}

struct Suggestion {
    label: String,
    detail: String,
    insert: String,
    /// Where in `insert` the cursor goes.
    caret: usize,
}

fn query_at(text: &str, cursor: usize) -> Option<Query> {
    let before = text.get(..cursor)?;
    let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
    let line = &before[line_start..];
    // Nothing is offered inside code.
    let fences = before[..line_start]
        .lines()
        .map(|line| line.trim_start())
        .filter(|line| line.starts_with("```") || line.starts_with("~~~"))
        .count();
    if fences % 2 == 1 || line.matches('`').count() % 2 == 1 {
        return None;
    }

    let trimmed = line.trim_start();
    if let Some(word) = trimmed.strip_prefix('/')
        && word.chars().all(|c| c.is_ascii_lowercase())
    {
        return Some(Query {
            start: line_start + line.len() - trimmed.len(),
            kind: Kind::Command,
            word: word.to_string(),
        });
    }

    let colon = line.rfind(':')?;
    let word = &line[colon + 1..];
    let opens_a_word = line[..colon]
        .chars()
        .next_back()
        .is_none_or(|c| c.is_whitespace() || c == '(');
    let is_name = word.len() >= 2
        && word
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_+-".contains(c));
    (opens_a_word && is_name).then(|| Query {
        start: line_start + colon,
        kind: Kind::Emoji,
        word: word.to_string(),
    })
}

fn suggestions_for(query: &Query) -> Vec<Suggestion> {
    let word = query.word.as_str();
    match query.kind {
        Kind::Command => COMMANDS
            .iter()
            .filter(|(name, ..)| name.starts_with(word))
            .map(|(name, detail, text)| Suggestion {
                label: format!("/{name}"),
                detail: detail.to_string(),
                insert: text.replacen('|', "", usize::from(*name != "table")),
                caret: if *name == "table" {
                    2
                } else {
                    text.find('|').unwrap_or(text.len())
                },
            })
            .collect(),
        Kind::Emoji => {
            let standard = emojis::iter().flat_map(|emoji| {
                emoji
                    .shortcodes()
                    .map(move |name| (name, emoji.as_str().to_string()))
            });
            // GitHub's own pictures have no character to show beside them.
            let github = github_names()
                .filter(|name| emojis::get_by_shortcode(name).is_none())
                .map(|name| (name, String::new()));
            let mut found: Vec<_> = standard
                .chain(github)
                .filter(|(name, _)| name.contains(word))
                .collect();
            found.sort_by_key(|(name, _)| (!name.starts_with(word), name.len(), *name));
            found
                .into_iter()
                .take(MOST_SHOWN)
                .map(|(name, emoji)| {
                    let insert = format!(":{name}: ");
                    Suggestion {
                        label: format!(":{name}:"),
                        detail: emoji,
                        caret: insert.len(),
                        insert,
                    }
                })
                .collect()
        }
    }
}

pub(super) struct Suggestions {
    input: Entity<TextareaState>,
    query: Option<Query>,
    selected: usize,
    /// Where the word is whose list was closed with Escape.
    dismissed: Option<usize>,
    disabled: bool,
    _subscription: Subscription,
}

impl Suggestions {
    pub(super) fn new(input: Entity<TextareaState>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&input, |this, input, cx| {
            let input = input.read(cx);
            let range = input.selected_range();
            let query = range
                .is_empty()
                .then(|| query_at(&input.value(), range.end))
                .flatten();
            if query != this.query {
                if query.as_ref().map(|query| query.start) != this.dismissed {
                    this.dismissed = None;
                }
                this.query = query;
                this.selected = 0;
                cx.notify();
            }
        });
        Self {
            input,
            query: None,
            selected: 0,
            dismissed: None,
            disabled: false,
            _subscription: subscription,
        }
    }

    pub(super) fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        cx.notify();
    }

    fn offered(&self) -> Vec<Suggestion> {
        match &self.query {
            Some(query) if !self.disabled && self.dismissed != Some(query.start) => {
                suggestions_for(query)
            }
            _ => Vec::new(),
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.offered().len();
        // With nothing offered the key is the text box's.
        if count == 0 {
            return;
        }
        cx.stop_propagation();
        self.selected = (self.selected as isize + by).rem_euclid(count as isize) as usize;
        cx.notify();
    }

    fn take(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let offered = self.offered();
        let Some(chosen) = offered.get(index) else {
            return;
        };
        let Some(start) = self.query.as_ref().map(|query| query.start) else {
            return;
        };
        cx.stop_propagation();
        self.input.update(cx, |input, cx| {
            let end = input.cursor();
            input.set_selected_range(start..end, cx);
            input.replace(chosen.insert.clone(), window, cx);
            let caret = start + chosen.caret;
            input.set_selected_range(caret..caret, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }
}

impl Render for Suggestions {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let offered = self.offered();
        let theme = cx.theme();
        let list = (!offered.is_empty()).then(|| {
            let rows = offered.into_iter().enumerate().map(|(index, suggestion)| {
                h_flex()
                    .id(("suggestion", index))
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(index == self.selected, |row| row.bg(theme.list_active))
                    .hover(|row| row.bg(theme.list_hover))
                    .child(div().flex_1().child(suggestion.label))
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(suggestion.detail),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            // Keeps the focus in the text box.
                            window.prevent_default();
                            this.take(index, window, cx);
                        }),
                    )
            });
            // Floats above the box, so nothing moves when it opens.
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        v_flex()
                            .occlude()
                            .w_64()
                            .p_1()
                            .text_xs()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.popover)
                            .text_color(theme.popover_foreground)
                            .shadow_md()
                            .children(rows),
                    ),
            )
        });

        v_flex()
            .w_full()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
            .capture_action(
                cx.listener(|this, _: &Enter, window, cx| this.take(this.selected, window, cx)),
            )
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                this.take(this.selected, window, cx)
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if !this.offered().is_empty() {
                    cx.stop_propagation();
                    this.dismissed = this.query.as_ref().map(|query| query.start);
                    cx.notify();
                }
            }))
            .children(list)
            .child(Textarea::new(&self.input).disabled(self.disabled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Option<(Kind, String)> {
        query_at(text, text.len()).map(|query| (query.kind, query.word))
    }

    #[test]
    fn a_colon_starts_an_emoji_after_two_letters() {
        assert_eq!(typed("go :ro"), Some((Kind::Emoji, "ro".into())));
        assert_eq!(typed("(:+1"), Some((Kind::Emoji, "+1".into())));
        for text in [":r", "at 10:30", "std::io", ":rocket:", "`:ro", "```\n:ro"] {
            assert_eq!(typed(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_slash_is_a_command_only_at_the_start_of_a_line() {
        assert_eq!(typed("hi\n/co"), Some((Kind::Command, "co".into())));
        assert_eq!(typed("/"), Some((Kind::Command, String::new())));
        assert_eq!(typed("and/or"), None);
        assert_eq!(typed("see /usr/lib"), None);
    }

    #[test]
    fn a_command_leaves_the_cursor_where_the_text_goes() {
        let query = query_at("/code", 5).expect("a command");
        let code = &suggestions_for(&query)[0];
        assert_eq!(code.insert, "```\n\n```\n");
        assert_eq!(code.caret, 4);
        let query = query_at("/table", 6).expect("a command");
        let table = &suggestions_for(&query)[0];
        assert!(table.insert.starts_with("| | Column |"));
        assert_eq!(table.caret, 2);
    }

    #[test]
    fn names_that_start_with_the_word_come_first() {
        let query = query_at(":rock", 5).expect("an emoji");
        let found = suggestions_for(&query);
        assert_eq!(found[0].label, ":rock:");
        assert!(found.iter().any(|item| item.detail == "🚀"));
    }
}
