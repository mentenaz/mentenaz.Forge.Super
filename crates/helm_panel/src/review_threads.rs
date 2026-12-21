//! Grouping a pull request's review comments into the threads shown in the
//! review tab.

use std::collections::HashMap;

use helm_backend::github::ReviewComment;

/// What a thread is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Anchor {
    /// A line of the diff, in the old version of the file or the new one.
    Line { line: usize, old_side: bool },
    /// The file as a whole.
    File,
    /// A line that later commits moved away. `line` is where it was.
    Outdated { line: Option<usize> },
}

#[derive(Clone, Debug)]
pub(super) struct ReviewThread {
    pub(super) path: String,
    pub(super) anchor: Anchor,
    /// The first comment and its replies, in the order given.
    pub(super) comments: Vec<ReviewComment>,
}

impl ReviewThread {
    /// The comment a reply is addressed to: the thread's first.
    pub(super) fn first_comment_id(&self) -> Option<u64> {
        let comment = self.comments.first()?;
        Some(comment.in_reply_to_id.unwrap_or(comment.id))
    }
}

/// `body` as a Markdown quote, as GitHub's "Quote reply" writes it.
pub(super) fn quote(body: &str) -> String {
    body.trim()
        .lines()
        .map(|line| {
            if line.is_empty() {
                ">".to_string()
            } else {
                format!("> {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn anchor(comment: &ReviewComment) -> Anchor {
    if comment.subject_type.as_deref() == Some("file") {
        return Anchor::File;
    }
    match comment.line {
        Some(line) => Anchor::Line {
            line: line as usize,
            old_side: comment.side.as_deref() == Some("LEFT"),
        },
        None => Anchor::Outdated {
            line: comment.original_line.map(|line| line as usize),
        },
    }
}

/// Threads in the order their first comments arrived. A reply whose thread is
/// not in the list, as when the list was cut off, starts one of its own.
pub(super) fn group_threads(comments: Vec<ReviewComment>) -> Vec<ReviewThread> {
    let mut threads: Vec<ReviewThread> = Vec::new();
    let mut by_first_comment: HashMap<u64, usize> = HashMap::new();
    for comment in comments {
        let existing = comment
            .in_reply_to_id
            .and_then(|id| by_first_comment.get(&id).copied());
        match existing {
            Some(index) => threads[index].comments.push(comment),
            None => {
                by_first_comment
                    .insert(comment.in_reply_to_id.unwrap_or(comment.id), threads.len());
                threads.push(ReviewThread {
                    path: comment.path.clone(),
                    anchor: anchor(&comment),
                    comments: vec![comment],
                });
            }
        }
    }
    threads
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn comment(id: u64, extra: Value) -> ReviewComment {
        let mut value = json!({ "id": id, "path": "src/lib.rs" });
        for (key, entry) in extra.as_object().expect("an object") {
            value[key] = entry.clone();
        }
        serde_json::from_value(value).expect("a comment the backend's type accepts")
    }

    fn ids(thread: &ReviewThread) -> Vec<u64> {
        thread.comments.iter().map(|comment| comment.id).collect()
    }

    #[test]
    fn replies_join_the_thread_of_the_comment_they_answer() {
        let threads = group_threads(vec![
            comment(1, json!({ "line": 3, "side": "RIGHT" })),
            comment(2, json!({ "line": 9, "side": "LEFT" })),
            comment(3, json!({ "line": 3, "in_reply_to_id": 1 })),
        ]);
        assert_eq!(threads.len(), 2);
        assert_eq!(ids(&threads[0]), [1, 3]);
        assert_eq!(
            threads[0].anchor,
            Anchor::Line {
                line: 3,
                old_side: false
            }
        );
        assert_eq!(
            threads[1].anchor,
            Anchor::Line {
                line: 9,
                old_side: true
            }
        );
    }

    #[test]
    fn a_comment_without_a_current_line_is_outdated() {
        let threads = group_threads(vec![comment(
            1,
            json!({ "line": null, "original_line": 12 }),
        )]);
        assert_eq!(threads[0].anchor, Anchor::Outdated { line: Some(12) });
    }

    #[test]
    fn a_comment_on_a_file_has_no_line() {
        let threads = group_threads(vec![comment(1, json!({ "subject_type": "file" }))]);
        assert_eq!(threads[0].anchor, Anchor::File);
    }

    #[test]
    fn a_quote_marks_every_line() {
        assert_eq!(quote("One\r\n\r\nTwo\n"), "> One\n>\n> Two");
        assert_eq!(quote("> Already quoted"), "> > Already quoted");
    }

    #[test]
    fn a_reply_goes_to_the_first_comment_of_its_thread() {
        let threads = group_threads(vec![
            comment(5, json!({ "line": 1, "in_reply_to_id": 4 })),
            comment(7, json!({ "line": 2 })),
        ]);
        assert_eq!(threads[0].first_comment_id(), Some(4));
        assert_eq!(threads[1].first_comment_id(), Some(7));
    }

    #[test]
    fn replies_whose_first_comment_is_missing_stay_together() {
        let threads = group_threads(vec![
            comment(5, json!({ "line": 1, "in_reply_to_id": 4 })),
            comment(6, json!({ "line": 1, "in_reply_to_id": 4 })),
        ]);
        assert_eq!(threads.len(), 1);
        assert_eq!(ids(&threads[0]), [5, 6]);
    }
}
