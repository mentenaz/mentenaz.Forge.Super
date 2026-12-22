//! The pull request review tab: the files a pull request changes, shown as one
//! scrolling diff beside a file list, with the review comments under their
//! lines. From it you can reply, comment on lines and submit a review.

pub(crate) mod line_comments;
mod pending;
mod reacting;
mod replies;
mod viewed;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use gpui_component::{
    diff::{
        Diff, DiffAnnotation, DiffFile, DiffLinePosition, DiffMode, DiffParseOptions, DiffSide,
        DiffState,
    },
    resizable::{h_resizable, resizable_panel},
    text::TextView,
};
use language::{Language, LanguageRegistry, Rope};

use self::line_comments::{FinishReview, LineNote, NoteCard, render_note};
use self::replies::{Own, Resolution, render_thread};
use super::review_threads::{Anchor, ReviewThread, group_threads};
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
    comments: usize,
}

/// Activates the tab already open for this pull request, or opens one.
pub(super) fn open_pull_review_tab(
    target: PullReviewTarget,
    gh_state: Arc<GhState>,
    login: String,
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
        existing.update(cx, |item, cx| {
            // Opened again from the panel, so with the panel's account.
            item.offered = None;
            item.gh_state = gh_state;
            item.viewer = login;
            item.load(cx);
        });
        dismiss_account_offer(workspace, cx);
        return;
    }
    let languages = workspace.project().read(cx).languages().clone();
    let tab = cx.new(|cx| PullReviewItem::new(target, gh_state, login, languages, window, cx));
    workspace.add_item_to_active_pane(Box::new(tab), None, true, window, cx);
}

fn dismiss_account_offer(workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    workspace.dismiss_toast(&NotificationId::unique::<PullReviewItem>(), cx);
}

/// Tells the open review tabs that the panel now uses `login`. A tab keeps
/// the account it was opened with, so its comments do not change author
/// unnoticed; this offers to switch them.
pub(super) fn offer_review_account_switch(
    gh_state: Arc<GhState>,
    login: String,
    workspace: &mut Workspace,
    cx: &mut Context<Workspace>,
) {
    let tabs: Vec<_> = workspace.items_of_type::<PullReviewItem>(cx).collect();
    let mut previous = None;
    for tab in &tabs {
        tab.update(cx, |tab, cx| {
            if tab.viewer.eq_ignore_ascii_case(&login) {
                // The same account signed in afresh: nothing to ask.
                tab.offered = None;
                tab.gh_state = gh_state.clone();
            } else {
                tab.offered = Some((gh_state.clone(), login.clone()));
                previous = Some(tab.viewer.clone());
            }
            cx.notify();
        });
    }
    let Some(previous) = previous else {
        dismiss_account_offer(workspace, cx);
        return;
    };
    let tabs: Vec<_> = tabs.iter().map(|tab| tab.downgrade()).collect();
    workspace.show_toast(
        Toast::new(
            NotificationId::unique::<PullReviewItem>(),
            format!("Open reviews still use {previous}."),
        )
        .on_click(format!("Switch to {login}"), move |_, cx| {
            for tab in &tabs {
                tab.update(cx, |tab, cx| tab.use_offered_account(cx)).ok();
            }
        }),
        cx,
    );
}

pub(super) struct PullReviewItem {
    target: PullReviewTarget,
    gh_state: Arc<GhState>,
    /// The panel's account, when it is no longer the one this tab uses.
    offered: Option<(Arc<GhState>, String)>,
    languages: Arc<LanguageRegistry>,
    diff: Entity<DiffState>,
    files: Vec<ChangedFile>,
    /// The grammar of each changed file that has one, by path.
    grammars: Arc<HashMap<SharedString, Arc<Language>>>,
    threads: Arc<Vec<ReviewThread>>,
    /// Whether each thread is resolved, by its first comment.
    states: HashMap<u64, ThreadState>,
    /// Resolved threads shown in full all the same, and threads being
    /// resolved or unresolved, by their first comments.
    expanded: HashSet<u64>,
    resolving: HashSet<u64>,
    /// Why the comments could not be read, or that some were left out. The
    /// diff is shown either way.
    comment_notice: Option<SharedString>,
    /// Replies being written, by the thread's first comment.
    drafts: HashMap<u64, Editor>,
    /// Posted comments being rewritten, by their ids.
    edits: HashMap<u64, Editor>,
    /// New comments on lines, being written or held for the review.
    notes: Vec<LineNote>,
    next_note: u64,
    finish: Option<FinishReview>,
    /// The comment whose reaction choices are showing.
    reaction_picking: Option<u64>,
    viewed: ViewedFiles,
    /// Wraps long lines instead of scrolling sideways.
    wrap: bool,
    /// The commit the diff was read at, which new comments are pinned to.
    head_sha: String,
    /// Who opened the pull request, and whose account this tab uses.
    author: String,
    viewer: String,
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
        login: String,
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
            offered: None,
            languages,
            diff,
            files: Vec::new(),
            grammars: Arc::default(),
            threads: Arc::default(),
            states: HashMap::new(),
            expanded: HashSet::new(),
            resolving: HashSet::new(),
            comment_notice: None,
            drafts: HashMap::new(),
            edits: HashMap::new(),
            notes: Vec::new(),
            next_note: 0,
            finish: None,
            reaction_picking: None,
            viewed: ViewedFiles::default(),
            wrap: false,
            head_sha: String::new(),
            author: String::new(),
            viewer: login,
            load_state: LoadState::Idle,
            error: SharedString::default(),
            filter,
            loading: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.restore_pending(window, cx);
        this.load(cx);
        this
    }

    /// Moves the tab to the panel's account and reads the pull request as it.
    /// Comments not sent yet stay, and are sent as the new account.
    fn use_offered_account(&mut self, cx: &mut Context<Self>) {
        if let Some((gh_state, login)) = self.offered.take() {
            self.gh_state = gh_state;
            self.viewer = login;
            self.load(cx);
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let number = self.target.number;
        let gh_state = self.gh_state.clone();
        let languages = self.languages.clone();

        self.load_state = LoadState::Loading;
        load_github_emojis(&self.gh_state, cx);
        cx.notify();

        // Replacing the task drops an earlier load that is still running.
        self.loading = Some(cx.spawn(async move |this, cx| {
            let (patch, comments, pull, viewer, states, viewed) = on_tokio(async move {
                tokio::join!(
                    gh_get_pull_diff(&owner, &name, number, &gh_state),
                    gh_list_review_comments(&owner, &name, number, &gh_state),
                    gh_get_pull(owner.clone(), name.clone(), number, &gh_state),
                    gh_get_current_user(&gh_state),
                    gh_list_review_threads(&owner, &name, number, &gh_state),
                    gh_list_viewed_files(&owner, &name, number, &gh_state),
                )
            })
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
                    Ok((files, grammars)) => {
                        this.set_comments(comments);
                        this.set_thread_states(states);
                        this.set_pull(pull);
                        if let Ok(viewer) = viewer {
                            this.viewer = viewer.login;
                        }
                        this.show(files, grammars, cx);
                        this.set_viewed(viewed, cx);
                    }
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

    fn set_comments(&mut self, comments: Result<(Vec<ReviewComment>, bool), GhError>) {
        match comments {
            Ok((comments, truncated)) => {
                self.comment_notice = truncated.then(|| "Not every comment is shown".into());
                self.threads = Arc::new(group_threads(comments));
            }
            Err(error) => {
                self.comment_notice = Some(format!("Comments did not load: {error}").into());
                self.threads = Arc::default();
            }
        }
    }

    fn set_thread_states(&mut self, states: Result<Vec<ThreadState>, GhError>) {
        match states {
            Ok(states) => {
                self.states = states
                    .into_iter()
                    .filter_map(|state| {
                        let first = state.first_comment?;
                        let thread = self.threads.iter().find(|thread| {
                            thread.comments.iter().any(|comment| comment.id == first)
                        })?;
                        Some((thread.first_comment_id()?, state))
                    })
                    .collect();
            }
            // The comments still show, only without Resolve.
            Err(error) => {
                self.states.clear();
                self.comment_notice = Some(format!("Cannot resolve threads: {error}").into());
            }
        }
    }

    fn set_pull(&mut self, pull: Result<Pull, GhError>) {
        match pull {
            Ok(pull) => {
                if self.held_count() > 0 && self.head_sha != pull.head.sha {
                    self.comment_notice =
                        Some("New commits: check the lines of your pending comments".into());
                }
                self.head_sha = pull.head.sha;
                self.author = pull.user.map(|user| user.login).unwrap_or_default();
            }
            Err(error) => {
                self.head_sha = String::new();
                self.comment_notice = Some(format!("Cannot comment: {error}").into());
            }
        }
    }

    fn count_comments(&mut self) {
        for file in &mut self.files {
            file.comments = self
                .threads
                .iter()
                .filter(|thread| thread.path == file.path.as_ref())
                .map(|thread| thread.comments.len())
                .sum();
        }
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
                comments: 0,
            })
            .collect();
        self.count_comments();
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

    /// One annotation for each thread on a file of the diff. A thread whose
    /// line is not in the diff goes under the file's header instead.
    fn annotations(&self, cx: &App) -> Vec<DiffAnnotation> {
        let diff = self.diff.read(cx);
        self.threads
            .iter()
            .enumerate()
            .filter(|(_, thread)| {
                self.files
                    .iter()
                    .any(|file| file.path.as_ref() == thread.path)
            })
            .map(|(index, thread)| {
                let id = ("review-thread", index);
                let position = match thread.anchor {
                    Anchor::Line { line, old_side } => {
                        let side = if old_side {
                            DiffSide::Original
                        } else {
                            DiffSide::Modified
                        };
                        Some(DiffLinePosition::new(thread.path.clone(), side, line))
                    }
                    Anchor::File | Anchor::Outdated { .. } => None,
                };
                match position {
                    Some(position) if diff.has_line(&position) => {
                        DiffAnnotation::line(id, position)
                    }
                    _ => DiffAnnotation::file(id, thread.path.clone()),
                }
            })
            .chain(self.notes.iter().map(|note| {
                let id = ("review-note", note.id);
                let range = &note.range;
                let position =
                    DiffLinePosition::new(range.path().clone(), range.end_side(), range.end());
                if diff.has_line(&position) {
                    DiffAnnotation::line(id, position)
                } else {
                    DiffAnnotation::file(id, range.path().clone())
                }
            }))
            .collect()
    }

    fn render_diff(&self, cx: &mut Context<Self>) -> Diff {
        let threads = self.threads.clone();
        let drafts = self.drafts.clone();
        let states = self.states.clone();
        let expanded = self.expanded.clone();
        let resolving = self.resolving.clone();
        let edits = self.edits.clone();
        let viewer = self.viewer.clone();
        let this = cx.weak_entity();
        let annotations = self.annotations(cx);
        let notes: Vec<NoteCard> = self.notes.iter().map(NoteCard::new).collect();
        let reviewing = self.held_count() > 0;
        let adds_to = this.clone();
        let can_comment = !self.head_sha.is_empty();
        let picking = self.reaction_picking;
        Diff::new(&self.diff)
            .soft_wrap(self.wrap)
            .render_header_suffix(self.viewed_checkbox_in_header(cx))
            .annotations(annotations)
            .when(can_comment, |diff| {
                diff.on_add_annotation(move |range, window, cx| {
                    let range = range.clone();
                    adds_to
                        .update(cx, |tab, cx| tab.add_note(range, window, cx))
                        .log_err();
                })
            })
            .render_annotation(move |annotation, _, cx| {
                // The number is the one `annotations` gave the thread or note.
                let thread = match annotation.id() {
                    gpui::ElementId::NamedInteger(name, number) if name == "review-note" => {
                        return match notes.iter().find(|note| note.id == *number) {
                            Some(note) => render_note(note, reviewing, &this, cx),
                            None => div().into_any_element(),
                        };
                    }
                    gpui::ElementId::NamedInteger(_, index) => threads.get(*index as usize),
                    _ => None,
                };
                match thread {
                    Some(thread) => {
                        let first = thread.first_comment_id();
                        render_thread(
                            thread,
                            annotation.position().is_some(),
                            first.and_then(|id| drafts.get(&id)),
                            first
                                .and_then(|id| states.get(&id))
                                .map(|state| Resolution {
                                    state: state.clone(),
                                    expanded: first.is_some_and(|id| expanded.contains(&id)),
                                    busy: first.is_some_and(|id| resolving.contains(&id)),
                                }),
                            Own {
                                viewer: &viewer,
                                picking,
                                edits: &edits,
                            },
                            &this,
                            cx,
                        )
                    }
                    None => div().into_any_element(),
                }
            })
            .size_full()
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
            .when_some(self.comment_notice.clone(), |header, notice| {
                header.child(
                    div()
                        .max_w_80()
                        .truncate()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(notice),
                )
            })
            .when(!self.files.is_empty(), |header| {
                let comments: usize = self
                    .threads
                    .iter()
                    .map(|thread| thread.comments.len())
                    .sum();
                header.child(div().text_xs().text_color(theme.muted_foreground).child(
                    match comments {
                        0 => "No review comments".to_string(),
                        1 => "1 review comment".to_string(),
                        count => format!("{count} review comments"),
                    },
                ))
            })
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
                Button::new("pr-review-wrap")
                    .ghost()
                    .xsmall()
                    .label("Wrap")
                    .selected(self.wrap)
                    .tooltip("Wrap long lines")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.wrap = !this.wrap;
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
            .child(match &self.offered {
                Some((_, login)) => Button::new("pr-review-account")
                    .outline()
                    .xsmall()
                    .label(format!("As {} · Switch to {login}", self.viewer))
                    .on_click(cx.listener(|this, _, _, cx| this.use_offered_account(cx)))
                    .into_any_element(),
                None => div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("As {}", self.viewer))
                    .into_any_element(),
            })
            .when(!self.head_sha.is_empty(), |header| {
                let held = self.held_count();
                header.child(
                    Button::new("pr-review-finish")
                        .primary()
                        .xsmall()
                        .label(match held {
                            0 => "Finish review".to_string(),
                            count => format!("Finish review ({count})"),
                        })
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_finish(window, cx)),
                        ),
                )
            })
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
                let tick = self.viewed_checkbox(("pr-review-file-viewed", index), &path, None, cx);
                let changed = self
                    .viewed
                    .changed_since
                    .iter()
                    .any(|changed| changed.as_str() == path.as_ref());
                h_flex()
                    .id(("pr-review-file", index))
                    .w_full()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .cursor_pointer()
                    .hover(|row| row.bg(theme.list_hover))
                    .children(tick)
                    .child(div().flex_none().child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(directory),
                    )
                    .when(changed, |row| {
                        row.child(div().flex_none().text_color(theme.warning).child("Changed"))
                    })
                    .when(file.comments > 0, |row| {
                        row.child(
                            h_flex()
                                .flex_none()
                                .gap_0p5()
                                .text_color(theme.info)
                                .child(Icon::new(IconName::Inbox).xsmall())
                                .child(file.comments.to_string()),
                        )
                    })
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
                    .child(
                        match self.files.len() {
                            1 => "1 file changed".to_string(),
                            count => format!("{count} files changed"),
                        } + &self.viewed_count(),
                    ),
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
                .child(resizable_panel().child(self.render_diff(cx)))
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
            .children(self.render_finish(cx))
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
