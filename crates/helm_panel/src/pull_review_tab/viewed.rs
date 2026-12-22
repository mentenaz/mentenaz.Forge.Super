//! The "Viewed" mark on each file of the diff. GitHub keeps them for each
//! account, so they are the same here and on github.com.

use gpui::{ElementId, MouseButton, WeakEntity};
use gpui_component::{checkbox::Checkbox, diff::DiffFile};

use super::*;

impl PullReviewItem {
    fn is_viewed(&self, path: &str) -> bool {
        self.viewed.viewed.iter().any(|viewed| viewed == path)
    }

    /// Takes the marks just read, and folds the files that carry one.
    pub(super) fn set_viewed(
        &mut self,
        viewed: Result<ViewedFiles, GhError>,
        cx: &mut Context<Self>,
    ) {
        match viewed {
            Ok(viewed) => self.viewed = viewed,
            // The diff still shows, only without the marks.
            Err(error) => {
                self.viewed = ViewedFiles::default();
                self.comment_notice = Some(format!("Viewed marks did not load: {error}").into());
            }
        }
        let folded: Vec<SharedString> = self
            .viewed
            .viewed
            .iter()
            .map(|path| path.clone().into())
            .collect();
        self.diff
            .update(cx, |diff, cx| diff.set_files_collapsed(folded, true, cx));
    }

    /// ", 2 viewed", once any file is.
    pub(super) fn viewed_count(&self) -> String {
        let count = self
            .files
            .iter()
            .filter(|file| self.is_viewed(&file.path))
            .count();
        match count {
            0 => String::new(),
            count => format!(", {count} viewed"),
        }
    }

    /// Ticks or unticks a file at once, and puts it back if GitHub refuses.
    fn set_file_viewed(&mut self, path: SharedString, viewed: bool, cx: &mut Context<Self>) {
        self.mark(&path, viewed, cx);
        let pull = self.viewed.pull_id.clone();
        let gh_state = self.gh_state.clone();
        cx.spawn(async move |this, cx| {
            let file = path.clone();
            let done =
                on_tokio(async move { gh_set_file_viewed(&pull, &file, viewed, &gh_state).await })
                    .await;
            if let Err(error) = done {
                this.update(cx, |this, cx| {
                    this.mark(&path, !viewed, cx);
                    this.comment_notice = Some(format!("Could not mark the file: {error}").into());
                    cx.notify();
                })
                .log_err();
            }
        })
        .detach();
    }

    fn mark(&mut self, path: &SharedString, viewed: bool, cx: &mut Context<Self>) {
        self.viewed.viewed.retain(|known| known != path.as_ref());
        self.viewed
            .changed_since
            .retain(|known| known != path.as_ref());
        if viewed {
            self.viewed.viewed.push(path.to_string());
        }
        // A file that has been read is folded away, as on GitHub.
        self.diff
            .update(cx, |diff, cx| diff.set_file_collapsed(path, viewed, cx));
        cx.notify();
    }

    /// The tick of a file in the list. `None` until the marks have loaded.
    pub(super) fn viewed_checkbox(
        &self,
        id: impl Into<ElementId>,
        path: &SharedString,
        label: Option<&'static str>,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        (!self.viewed.pull_id.is_empty()).then(|| {
            checkbox(
                id.into(),
                self.is_viewed(path),
                path.clone(),
                label,
                cx.weak_entity(),
            )
        })
    }

    /// The same tick, at the end of each file's header in the diff.
    pub(super) fn viewed_checkbox_in_header(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(&DiffFile, &mut Window, &mut App) -> gpui::Div + use<> + 'static {
        let tab = cx.weak_entity();
        let marks = (!self.viewed.pull_id.is_empty()).then(|| self.viewed.viewed.clone());
        move |file, _, _| {
            let Some(marks) = &marks else {
                return div();
            };
            let path = file.path().clone();
            checkbox(
                ElementId::Name(format!("pr-review-viewed-{path}").into()),
                marks.iter().any(|viewed| viewed.as_str() == path.as_ref()),
                path,
                Some("Viewed"),
                tab.clone(),
            )
        }
    }
}

fn checkbox(
    id: ElementId,
    checked: bool,
    path: SharedString,
    label: Option<&'static str>,
    tab: WeakEntity<PullReviewItem>,
) -> gpui::Div {
    div()
        .flex_none()
        // The row or header under it must not take the click too.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Checkbox::new(id)
                .small()
                .checked(checked)
                .when_some(label, |checkbox, label| checkbox.label(label))
                .on_click(move |checked: &bool, _, cx| {
                    let (path, checked) = (path.clone(), *checked);
                    tab.update(cx, |tab, cx| tab.set_file_viewed(path, checked, cx))
                        .log_err();
                }),
        )
}
