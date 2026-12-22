//! Keeps the comments that GitHub does not have yet, so that closing the tab
//! or the app does not lose them.

use db::kvp::KeyValueStore;
use gpui_component::diff::DiffLineRange;
use serde::{Deserialize, Serialize};

use super::line_comments::{Editor, LineNote};
use super::*;

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// The commit the lines were chosen on.
    head: String,
    notes: Vec<SavedNote>,
}

/// Each end of the range is a line and whether it is in the old file.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct SavedNote {
    path: String,
    start: (usize, bool),
    end: (usize, bool),
    body: String,
}

fn side(old: bool) -> DiffSide {
    if old {
        DiffSide::Original
    } else {
        DiffSide::Modified
    }
}

impl SavedNote {
    fn new(range: &DiffLineRange, body: String) -> Self {
        Self {
            path: range.path().to_string(),
            start: (range.start(), range.side() == DiffSide::Original),
            end: (range.end(), range.end_side() == DiffSide::Original),
            body,
        }
    }

    fn range(&self) -> DiffLineRange {
        DiffLineRange::new(
            self.path.clone(),
            side(self.start.1),
            self.start.0,
            self.end.0,
        )
        .with_end_side(side(self.end.1))
    }
}

impl PullReviewItem {
    fn pending_key(&self) -> String {
        format!(
            "helm-pending-review:{}/{}#{}",
            self.target.owner, self.target.repo_name, self.target.number
        )
    }

    /// Writes down the pending comments as they now are.
    pub(super) fn save_pending(&self, cx: &mut Context<Self>) {
        let saved = Saved {
            head: self.head_sha.clone(),
            notes: self
                .notes
                .iter()
                .map(|note| SavedNote::new(&note.range, note.editor.text(cx)))
                .filter(|note| !note.body.is_empty())
                .collect(),
        };
        let key = self.pending_key();
        let store = KeyValueStore::global(cx);
        cx.background_spawn(async move {
            if saved.notes.is_empty() {
                store.delete_kvp(key).await
            } else {
                store.write_kvp(key, serde_json::to_string(&saved)?).await
            }
        })
        .detach_and_log_err(cx);
    }

    /// Brings back what an earlier tab for this pull request was holding.
    pub(super) fn restore_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = KeyValueStore::global(cx)
            .read_kvp(&self.pending_key())
            .log_err()
            .flatten()
            .and_then(|text| serde_json::from_str::<Saved>(&text).log_err());
        let Some(saved) = saved else {
            return;
        };
        // So that newer commits are pointed out once the diff loads.
        self.head_sha = saved.head;
        for note in saved.notes {
            let editor = Editor::new("Comment… Markdown works here.", window, cx);
            let range = note.range();
            editor
                .input
                .update(cx, |input, cx| input.set_value(note.body, window, cx));
            self.next_note += 1;
            self.notes.push(LineNote {
                id: self.next_note,
                range,
                editor,
                held: true,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_across_both_sides_comes_back_as_it_was() {
        let range =
            DiffLineRange::new("a.rs", DiffSide::Original, 9, 4).with_end_side(DiffSide::Modified);
        let saved = SavedNote::new(&range, "x".into());
        assert!(saved.range() == range);
        assert_eq!((saved.start, saved.end), ((9, true), (4, false)));
    }
}
