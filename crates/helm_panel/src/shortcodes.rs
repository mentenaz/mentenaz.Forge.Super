//! What the Markdown view cannot show by itself, rewritten before it is shown:
//! GitHub's emoji shortcodes (`:rocket:`), and HTML lists inside table cells,
//! which review bots write. Quoting and sending use the text as written.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use gpui::Context;
use helm_backend::github::{GhState, gh_list_emojis};
use helm_backend::on_tokio;
use util::ResultExt as _;

/// GitHub's own list, by name, once it has been fetched. It is the same for
/// every account, so one copy serves the whole run.
static GITHUB_EMOJIS: OnceLock<HashMap<String, String>> = OnceLock::new();

/// The names in GitHub's list, none until it has been fetched.
pub(super) fn github_names() -> impl Iterator<Item = &'static str> {
    GITHUB_EMOJIS
        .get()
        .into_iter()
        .flat_map(|list| list.keys().map(String::as_str))
}

/// Fetches GitHub's list unless it is already here, then redraws the view that
/// asked. Until it arrives, and if it cannot be fetched, the names the editor's
/// own emoji library knows are still replaced.
pub(super) fn load_github_emojis<T: 'static>(gh_state: &Arc<GhState>, cx: &mut Context<T>) {
    if GITHUB_EMOJIS.get().is_some() {
        return;
    }
    let gh_state = gh_state.clone();
    cx.spawn(async move |this, cx| {
        let list = on_tokio(async move { gh_list_emojis(&gh_state).await }).await;
        if let Some(list) = list.log_err() {
            // Another view may have fetched it in the meantime.
            GITHUB_EMOJIS.get_or_init(|| list);
            this.update(cx, |_, cx| cx.notify()).log_err();
        }
    })
    .detach();
}

/// `markdown` with each shortcode outside code replaced by its emoji. GitHub's
/// own pictures, such as `:shipit:`, become small images. A name neither list
/// has is left alone.
pub(super) fn with_emojis(markdown: &str) -> String {
    replace_shortcodes(markdown, GITHUB_EMOJIS.get())
}

/// What `name` stands for, as Markdown.
fn lookup(name: &str, github: Option<&HashMap<String, String>>) -> Option<String> {
    if let Some(emoji) = emojis::get_by_shortcode(name) {
        return Some(emoji.as_str().to_string());
    }
    let url = github?.get(name)?;
    // A standard emoji's picture is named after its code points, as in
    // `.../emoji/unicode/1f1ff-1f1e6.png?v8`: show the character instead.
    if let Some((_, file)) = url.split_once("/emoji/unicode/") {
        return file
            .split('.')
            .next()?
            .split('-')
            .map(|code| u32::from_str_radix(code, 16).ok().and_then(char::from_u32))
            .collect();
    }
    // Only GitHub's own host, so that a name cannot pull in anything else.
    (url.starts_with("https://github.githubassets.com/") && !url.contains(['"', '<', '>']))
        .then(|| format!(r#"<img src="{url}" alt=":{name}:" width="20" height="20">"#))
}

fn replace_shortcodes(markdown: &str, github: Option<&HashMap<String, String>>) -> String {
    let mut shown = String::with_capacity(markdown.len());
    // The mark and length of the fence of the code block we are in.
    let mut fence: Option<(char, usize)> = None;
    let mut after_blank = true;
    let mut in_indented = false;
    for line in markdown.split_inclusive('\n') {
        let content = line.trim_start_matches([' ', '\t', '>']);
        let mark = content.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = mark.map_or(0, |mark| content.chars().take_while(|c| *c == mark).count());
        if let Some((open_mark, open_run)) = fence {
            if mark == Some(open_mark) && run >= open_run && content[run..].trim().is_empty() {
                fence = None;
            }
            shown.push_str(line);
            continue;
        }
        if let Some(mark) = mark
            && run >= 3
        {
            fence = Some((mark, run));
            shown.push_str(line);
            continue;
        }
        let blank = line.trim().is_empty();
        let indented = line.starts_with("    ") || line.starts_with('\t');
        in_indented = indented && (after_blank || in_indented);
        after_blank = blank;
        if in_indented {
            shown.push_str(line);
        } else {
            // A table cell cannot hold a Markdown list, so bots put HTML ones
            // there.
            let table_row = content.starts_with('|');
            replace_outside_code_spans(line, github, table_row, &mut shown);
        }
    }
    shown
}

fn replace_outside_code_spans(
    line: &str,
    github: Option<&HashMap<String, String>>,
    table_row: bool,
    shown: &mut String,
) {
    let plain = |text: &str, shown: &mut String| {
        if table_row {
            replace(&flatten_lists(text), github, shown);
        } else {
            replace(text, github, shown);
        }
    };
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let run = rest[start..].chars().take_while(|c| *c == '`').count();
        let after = start + run;
        // A span ends at the next run of exactly as many backticks.
        let end = rest[after..]
            .match_indices('`')
            .map(|(index, _)| after + index)
            .find(|&index| {
                rest.as_bytes()[index - 1] != b'`'
                    && rest[index..].chars().take_while(|c| *c == '`').count() == run
            });
        match end {
            Some(end) => {
                plain(&rest[..start], shown);
                shown.push_str(&rest[start..end + run]);
                rest = &rest[end + run..];
            }
            // Backticks that are never closed are ordinary text.
            None => {
                plain(&rest[..after], shown);
                rest = &rest[after..];
            }
        }
    }
    plain(rest, shown);
}

/// HTML list tags as bullets, one item to a line.
fn flatten_lists(text: &str) -> String {
    text.replace("</li><li>", "<br>• ")
        .replace("<li>", "• ")
        .replace("</li>", "")
        .replace("<ul>", "")
        .replace("</ul>", "")
}

fn replace(text: &str, github: Option<&HashMap<String, String>>, shown: &mut String) {
    let mut rest = text;
    while let Some(start) = rest.find(':') {
        shown.push_str(&rest[..start]);
        let name = &rest[start + 1..];
        let found = name
            .find(':')
            .and_then(|end| lookup(&name[..end], github).map(|emoji| (emoji, end)));
        match found {
            Some((emoji, end)) => {
                shown.push_str(&emoji);
                rest = &name[end + 1..];
            }
            // This colon may still be followed by one that closes a name.
            None => {
                shown.push(':');
                rest = name;
            }
        }
    }
    shown.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_shortcodes_become_emojis() {
        assert_eq!(with_emojis("Ship it :rocket::+1:"), "Ship it 🚀👍");
        assert_eq!(with_emojis("at 10:30: :tada:"), "at 10:30: 🎉");
        assert_eq!(with_emojis("> quoted :smile:\n"), "> quoted 😄\n");
    }

    #[test]
    fn unknown_names_are_left_as_written() {
        let text = "see std::io::Error and :shipit:";
        assert_eq!(with_emojis(text), text);
    }

    #[test]
    fn code_is_left_as_written() {
        assert_eq!(
            with_emojis("`:rocket:` and ``a ` :tada:`` but :tada:"),
            "`:rocket:` and ``a ` :tada:`` but 🎉"
        );
        let block = "```yaml\nkey: :rocket:\n```\n";
        assert_eq!(with_emojis(block), block);
        assert_eq!(
            with_emojis("> ~~~\n> :rocket:\n> ~~~\n:rocket:"),
            "> ~~~\n> :rocket:\n> ~~~\n🚀"
        );
        let indented = "text\n\n    :rocket:\n";
        assert_eq!(with_emojis(indented), indented);
    }

    #[test]
    fn names_only_github_has_come_from_its_list() {
        let github = HashMap::from(
            [
                (
                    "shipit",
                    "https://github.githubassets.com/images/icons/emoji/shipit.png?v8",
                ),
                (
                    "flag_new",
                    "https://github.githubassets.com/images/icons/emoji/unicode/1f1ff-1f1e6.png?v8",
                ),
                ("elsewhere", "https://example.com/x.png"),
            ]
            .map(|(name, url)| (name.to_string(), url.to_string())),
        );
        assert_eq!(
            replace_shortcodes(":shipit:", Some(&github)),
            "<img src=\"https://github.githubassets.com/images/icons/emoji/shipit.png?v8\" \
             alt=\":shipit:\" width=\"20\" height=\"20\">"
        );
        assert_eq!(replace_shortcodes(":flag_new:", Some(&github)), "🇿🇦");
        assert_eq!(
            replace_shortcodes(":elsewhere:", Some(&github)),
            ":elsewhere:"
        );
        assert_eq!(
            replace_shortcodes("`:shipit:`", Some(&github)),
            "`:shipit:`"
        );
    }

    #[test]
    fn a_list_in_a_table_cell_becomes_bullets() {
        assert_eq!(
            with_emojis("| Fix | <ul><li>Wrap `<li>` in a block.</li><li>Format.</li></ul> |\n"),
            "| Fix | • Wrap `<li>` in a block.<br>• Format. |\n"
        );
        // Outside a table the view reads the list itself.
        let list = "<ul><li>One</li></ul>";
        assert_eq!(with_emojis(list), list);
    }

    #[test]
    fn a_lone_backtick_does_not_hide_the_rest() {
        assert_eq!(with_emojis("a ` then :rocket:"), "a ` then 🚀");
    }
}
