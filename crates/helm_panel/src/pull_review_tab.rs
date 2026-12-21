//! The pull request review tab: the files a pull request changes, shown as one
//! scrolling diff beside a file list. It only reads from GitHub.

use std::collections::HashMap;
use std::path::Path;

use gpui_component::{
    diff::{Diff, DiffFile, DiffMode, DiffParseOptions, DiffState},
    resizable::{h_resizable, resizable_panel},
};
use language::{Language, LanguageRegistry, Rope};

use super::*;

/// What the tab needs to know about the pull request it shows.
#[derive(Clone)]
pub(super) struct PullReviewTarget {
    pub(super) owner: String,
    pub(super) repo_name: String,
    pub(super) number: u64,
    pub(super) title: String,
    pub(super) head: String,
    pub(super) base: String,
    pub(super) url: String,
}

/// A row of the file list.
#[derive(Clone)]
struct ChangedFile {
    path: SharedString,
    additions: usize,
    deletions: usize,
}

/// Activates the tab already open for this pull request, or opens one.
pub(super) fn open_pull_review_tab(
    target: PullReviewTarget,
    gh_state: Arc<GhState>,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let existing = workspace.items_of_type::<PullReviewItem>(cx).find(|item| {
        let shown = &item.read(cx).target;
        shown.number == target.number
            && shown.owner == target.owner
            && shown.repo_name == target.repo_name
    });
    if let Some(existing) = existing {
        workspace.activate_item(&existing, true, true, window, cx);
        existing.update(cx, |item, cx| item.load(cx));
        return;
    }
    let languages = workspace.project().read(cx).languages().clone();
    let tab = cx.new(|cx| PullReviewItem::new(target, gh_state, languages, window, cx));
    workspace.add_item_to_active_pane(Box::new(tab), None, true, window, cx);
}

pub(super) struct PullReviewItem {
    target: PullReviewTarget,
    gh_state: Arc<GhState>,
    languages: Arc<LanguageRegistry>,
    diff: Entity<DiffState>,
    files: Vec<ChangedFile>,
    /// The grammar of each changed file that has one, by path.
    grammars: Arc<HashMap<SharedString, Arc<Language>>>,
    load_state: LoadState,
    error: SharedString,
    filter: Entity<InputState>,
    loading: Option<Task<()>>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl PullReviewItem {
    fn new(
        target: PullReviewTarget,
        gh_state: Arc<GhState>,
        languages: Arc<LanguageRegistry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff = cx.new(|cx| DiffState::new(Vec::new(), cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Find a file…"));
        let subscriptions = vec![
            cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            // Highlight styles are fixed when made, so a new theme needs new ones.
            cx.observe_global::<theme::GlobalTheme>(|this, cx| this.apply_highlighter(cx)),
        ];
        let mut this = Self {
            target,
            gh_state,
            languages,
            diff,
            files: Vec::new(),
            grammars: Arc::default(),
            load_state: LoadState::Idle,
            error: SharedString::default(),
            filter,
            loading: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let number = self.target.number;
        let gh_state = self.gh_state.clone();
        let languages = self.languages.clone();

        self.load_state = LoadState::Loading;
        cx.notify();

        // Replacing the task drops an earlier load that is still running.
        self.loading = Some(cx.spawn(async move |this, cx| {
            let patch =
                on_tokio(async move { gh_get_pull_diff(&owner, &name, number, &gh_state).await })
                    .await;
            let parsed = match patch {
                Err(error) => Err(error.to_string()),
                Ok(patch) => {
                    cx.background_spawn(async move {
                        let files = DiffFile::parse_with(
                            &patch,
                            DiffParseOptions::new().truncated_hunks(true),
                        )
                        .map_err(|error| format!("Could not read the diff: {error}"))?;
                        let mut grammars = HashMap::new();
                        for file in &files {
                            let path = file.path().clone();
                            // A file in a language the editor lacks stays plain.
                            if let Ok(language) = languages
                                .load_language_for_file_path(Path::new(path.as_ref()))
                                .await
                            {
                                grammars.insert(path, language);
                            }
                        }
                        Ok((files, grammars))
                    })
                    .await
                }
            };
            this.update(cx, |this, cx| {
                match parsed {
                    Ok((files, grammars)) => this.show(files, grammars, cx),
                    Err(error) => {
                        this.load_state = LoadState::Error;
                        this.error = error.into();
                    }
                }
                cx.notify();
            })
            .log_err();
        }));
    }

    fn show(
        &mut self,
        files: Vec<DiffFile>,
        grammars: HashMap<SharedString, Arc<Language>>,
        cx: &mut Context<Self>,
    ) {
        self.files = files
            .iter()
            .map(|file| ChangedFile {
                path: file.path().clone(),
                additions: file.additions(),
                deletions: file.deletions(),
            })
            .collect();
        self.grammars = Arc::new(grammars);
        self.apply_highlighter(cx);
        // The highlighter is only told a file's "language", so give it the path.
        let files: Vec<DiffFile> = files
            .into_iter()
            .map(|file| {
                let path = file.path().clone();
                file.with_language(path)
            })
            .collect();
        self.diff.update(cx, |diff, cx| diff.set_files(files, cx));
        self.load_state = LoadState::Idle;
    }

    /// Colours the diff with the editor's grammars and the current theme.
    fn apply_highlighter(&mut self, cx: &mut Context<Self>) {
        let grammars = self.grammars.clone();
        let syntax = theme::ActiveTheme::theme(&**cx).syntax().clone();
        self.diff.update(cx, |diff, cx| {
            diff.set_syntax_highlighter(
                move |path, text| {
                    let Some(language) = grammars.get(path) else {
                        return Vec::new();
                    };
                    language
                        .highlight_text(&Rope::from(text), 0..text.len())
                        .filter_map(|(range, id)| Some((range, *syntax.get(id)?)))
                        .collect()
                },
                cx,
            );
        });
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let split = self.diff.read(cx).mode() == DiffMode::Split;
        let additions: usize = self.files.iter().map(|file| file.additions).sum();
        let deletions: usize = self.files.iter().map(|file| file.deletions).sum();
        let url = self.target.url.clone();

        h_flex()
            .w_full()
            .flex_none()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .font_semibold()
                            .child(format!("#{} {}", self.target.number, self.target.title)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} → {}", self.target.head, self.target.base)),
                    ),
            )
            // Nothing to total while loading, or when GitHub refused the diff.
            .when(!self.files.is_empty(), |header| {
                header.child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .child(
                            div()
                                .text_color(theme.success)
                                .child(format!("+{additions}")),
                        )
                        .child(
                            div()
                                .text_color(theme.danger)
                                .child(format!("−{deletions}")),
                        ),
                )
            })
            .child(
                ButtonGroup::new("pr-review-mode")
                    .outline()
                    .xsmall()
                    .child(Button::new("unified").label("Unified").selected(!split))
                    .child(Button::new("split").label("Split").selected(split))
                    .on_click(cx.listener(|this, selected: &Vec<usize>, _, cx| {
                        let mode = if selected.contains(&1) {
                            DiffMode::Split
                        } else {
                            DiffMode::Unified
                        };
                        this.diff.update(cx, |diff, cx| diff.set_mode(mode, cx));
                        cx.notify();
                    })),
            )
            .child(
                Button::new("pr-review-previous")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowUp)
                    .tooltip("Previous change")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.diff.update(cx, |diff, cx| diff.previous_change(cx));
                    })),
            )
            .child(
                Button::new("pr-review-next")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowDown)
                    .tooltip("Next change")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.diff.update(cx, |diff, cx| diff.next_change(cx));
                    })),
            )
            .child(
                Button::new("pr-review-refresh")
                    .ghost()
                    .xsmall()
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
            )
            .child(
                Button::new("pr-review-browser")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ExternalLink)
                    .tooltip("Open in Browser")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
    }

    fn render_file_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let query = self.filter.read(cx).value().to_lowercase();
        let rows: Vec<_> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| file.path.to_lowercase().contains(&query))
            .map(|(index, file)| {
                let path = file.path.clone();
                let (directory, name) = match path.rsplit_once('/') {
                    Some((directory, name)) => (directory.to_string(), name.to_string()),
                    None => (String::new(), path.to_string()),
                };
                h_flex()
                    .id(("pr-review-file", index))
                    .w_full()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .cursor_pointer()
                    .hover(|row| row.bg(theme.list_hover))
                    .child(div().flex_none().child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(directory),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.success)
                            .child(format!("+{}", file.additions)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.danger)
                            .child(format!("−{}", file.deletions)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.diff
                            .update(cx, |diff, cx| diff.scroll_to_file(&path, cx));
                    }))
            })
            .collect();

        v_flex()
            .size_full()
            .child(div().p_2().child(Input::new(&self.filter).small()))
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(match self.files.len() {
                        1 => "1 file changed".to_string(),
                        count => format!("{count} files changed"),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(v_flex().size_full().overflow_y_scrollbar().children(rows)),
            )
    }

    fn render_body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let message = |text: SharedString| {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(div().child(text))
        };
        match self.load_state {
            LoadState::Loading if self.files.is_empty() => message("Loading changes…".into())
                .child(Spinner::new())
                .into_any_element(),
            LoadState::Error => {
                let url = self.target.url.clone();
                message(self.error.clone())
                    .child(
                        Button::new("pr-review-error-browser")
                            .outline()
                            .small()
                            .label("Open in Browser")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                    .into_any_element()
            }
            _ if self.files.is_empty() => {
                message("This pull request changes no files.".into()).into_any_element()
            }
            _ => h_resizable("pr-review-body")
                .child(
                    resizable_panel()
                        .size(px(280.))
                        .size_range(px(180.)..px(520.))
                        .flex_none()
                        .child(self.render_file_list(cx)),
                )
                .child(resizable_panel().child(Diff::new(&self.diff).size_full()))
                .into_any_element(),
        }
    }
}

impl Render for PullReviewItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .track_focus(&self.focus_handle)
            .bg(cx.theme().background)
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().child(self.render_body(cx)))
    }
}

impl Focusable for PullReviewItem {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<()> for PullReviewItem {}

impl Item for PullReviewItem {
    type Event = ();

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        format!("Review #{}", self.target.number).into()
    }

    fn tab_tooltip_text(&self, _cx: &App) -> Option<SharedString> {
        Some(
            format!(
                "{}/{} #{} {}",
                self.target.owner, self.target.repo_name, self.target.number, self.target.title
            )
            .into(),
        )
    }
}
