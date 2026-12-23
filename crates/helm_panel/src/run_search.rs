//! The search box over the workflow runs. GitHub cannot search runs by text,
//! so the first search fetches them all and they are filtered here.

use helm_backend::github::{fetch_page_under, requests};

use super::*;

/// How often the list is fetched again while a run on it is unfinished.
const REFRESH_EVERY: Duration = Duration::from_secs(5);

/// Ten pages of a hundred: the newest thousand runs.
const MOST_PAGES: u32 = 10;

pub(super) struct RunSearch {
    pub(super) input: Entity<InputState>,
    /// Every run of the repository `of`, once a search has asked for them.
    pub(super) all: Vec<WorkflowRun>,
    of: Option<String>,
    state: LoadState,
    error: String,
    /// Whether there are older runs than were fetched.
    capped: bool,
    /// Positions in `all` of the rows on the page being shown.
    pub(super) shown: Vec<usize>,
    pub(super) page: u32,
    last_page: u32,
    found: usize,
    /// The box is emptied by the next render, which has the window.
    pub(super) clear_input: bool,
    /// Keeps unfinished runs up to date while the list is on screen.
    watch: Option<Task<()>>,
}

impl RunSearch {
    pub(super) fn new(input: Entity<InputState>) -> Self {
        Self {
            input,
            all: Vec::new(),
            of: None,
            state: LoadState::Idle,
            error: String::new(),
            capped: false,
            shown: Vec::new(),
            page: 1,
            last_page: 1,
            found: 0,
            clear_input: false,
            watch: None,
        }
    }

    /// Drops the fetched runs, which belong to one visit to one repository.
    pub(super) fn forget(&mut self) {
        self.all.clear();
        self.shown.clear();
        self.of = None;
        self.state = LoadState::Idle;
        self.page = 1;
        self.watch = None;
    }
}

fn unfinished(run: &WorkflowRun) -> bool {
    run.status != "completed"
}

/// Whether every word of `query` is somewhere in the run.
fn matches(run: &WorkflowRun, query: &str) -> bool {
    let text = format!(
        "{} {} {} {} {} {} #{}",
        run.name,
        run.display_title,
        run.head_branch.as_deref().unwrap_or_default(),
        run.event,
        run.actor.as_ref().map_or("", |actor| actor.login.as_str()),
        run.conclusion.as_deref().unwrap_or(&run.status),
        run.run_number,
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

impl HelmPanel {
    pub(super) fn searching_runs(&self, cx: &App) -> bool {
        !self.run_search.input.read(cx).value().trim().is_empty()
    }

    /// Whether a row on screen is for a run that has not finished.
    fn shows_unfinished_runs(&self) -> bool {
        if self.run_search.shown.is_empty() {
            self.workflow_runs.items.iter().any(unfinished)
        } else {
            self.run_search
                .shown
                .iter()
                .filter_map(|&ix| self.run_search.all.get(ix))
                .any(unfinished)
        }
    }

    /// Fetches the runs again while one on screen is still going, so that its
    /// status does not stay as it was when the list was loaded.
    pub(super) fn watch_runs(&mut self, cx: &mut Context<Self>) {
        if self.run_search.watch.is_some() || !self.shows_unfinished_runs() {
            return;
        }
        self.run_search.watch = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_EVERY).await;
                let Ok(Some((repo, gh_state, page, searching))) = this.update(cx, |this, cx| {
                    if this.screen != HelmScreen::WorkflowRuns || !this.shows_unfinished_runs() {
                        return None;
                    }
                    let searching = this.searching_runs(cx);
                    Some((
                        this.selected_repo.clone()?,
                        this.gh_state.clone(),
                        this.workflow_runs.page,
                        searching,
                    ))
                }) else {
                    break;
                };
                let started = gh_state.clone();
                // The newest runs, which the unfinished ones are among.
                let (number, size) = if searching {
                    (1, 100)
                } else {
                    (page, PAGE_SIZE)
                };
                let request = requests::workflow_runs(&repo.owner.login, &repo.name);
                let result = on_tokio(async move {
                    fetch_page_under::<WorkflowRun>(
                        &gh_state,
                        request,
                        "workflow_runs",
                        number,
                        size,
                    )
                    .await
                })
                .await;
                // A failed refresh leaves the list as it is, and tries again.
                let Ok(fetched) = result else {
                    continue;
                };
                let applied = this.update(cx, |this, cx| {
                    let same_repo = this
                        .selected_repo
                        .as_ref()
                        .is_some_and(|open| open.id == repo.id);
                    if !this.is_current_state(&started)
                        || !same_repo
                        || this.screen != HelmScreen::WorkflowRuns
                        || this.workflow_runs.page != page
                    {
                        return;
                    }
                    for run in &mut this.run_search.all {
                        if let Some(newer) = fetched.items.iter().find(|one| one.id == run.id) {
                            *run = newer.clone();
                        }
                    }
                    if !searching && this.workflow_runs.state == LoadState::Idle {
                        this.workflow_runs.items = fetched.items;
                    }
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
            this.update(cx, |this, _| this.run_search.watch = None).ok();
        }));
    }

    /// Works out which rows the search leaves, at the top of a render.
    pub(super) fn filter_runs(&mut self, cx: &App) {
        let query = self.run_search.input.read(cx).value().to_string();
        if query.trim().is_empty() {
            self.run_search.shown.clear();
            return;
        }
        let matching: Vec<usize> = self
            .run_search
            .all
            .iter()
            .enumerate()
            .filter(|(_, run)| matches(run, &query))
            .map(|(position, _)| position)
            .collect();
        let (page, last_page, rows) = page_slice(matching.len(), self.run_search.page, PAGE_SIZE);
        self.run_search.page = page;
        self.run_search.last_page = last_page;
        self.run_search.found = matching.len();
        self.run_search.shown = matching[rows].to_vec();
    }

    /// The run on row `ix`: of the search's page, or of GitHub's.
    pub(super) fn listed_run(&self, ix: usize) -> Option<&WorkflowRun> {
        if self.run_search.shown.is_empty() {
            self.workflow_runs.items.get(ix)
        } else {
            self.run_search.all.get(*self.run_search.shown.get(ix)?)
        }
    }

    /// Fetches every run, unless this repository's are here or on their way.
    pub(super) fn load_all_runs(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.selected_repo.clone() else {
            return;
        };
        let full_name = format!("{}/{}", repo.owner.login, repo.name);
        if self.run_search.of.as_ref() == Some(&full_name)
            && self.run_search.state != LoadState::Error
        {
            return;
        }
        self.run_search.of = Some(full_name.clone());
        self.run_search.state = LoadState::Loading;
        self.run_search.all.clear();
        cx.notify();
        let gh_state = self.gh_state.clone();
        let started = gh_state.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                let request = requests::workflow_runs(&repo.owner.login, &repo.name);
                let mut runs = Vec::new();
                for page in 1..=MOST_PAGES {
                    let fetched: Page<WorkflowRun> =
                        fetch_page_under(&gh_state, request.clone(), "workflow_runs", page, 100)
                            .await?;
                    let more = fetched.has_next();
                    runs.extend(fetched.items);
                    if !more {
                        return Ok::<_, GhError>((runs, false));
                    }
                }
                Ok((runs, true))
            })
            .await;
            this.update(cx, |this, cx| {
                // Another repository or account was opened meanwhile.
                if !this.is_current_state(&started)
                    || this.run_search.of.as_ref() != Some(&full_name)
                {
                    return;
                }
                match result {
                    Ok((runs, capped)) => {
                        this.run_search.all = runs;
                        this.run_search.capped = capped;
                        this.run_search.state = LoadState::Idle;
                    }
                    Err(error) => {
                        this.run_search.error = error.to_string();
                        this.run_search.state = LoadState::Error;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_workflow_runs(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let searching = self.searching_runs(cx);
        let search = &self.run_search;
        let header = v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(Input::new(&search.input)))
                    .child(
                        Button::new("helm-run-workflow")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Play)
                            .label("Run workflow")
                            .disabled(self.denied(permissions::Need::Push).is_some())
                            .when_some(self.denied(permissions::Need::Push), |button, reason| {
                                button.tooltip(reason)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_run_dispatch(window, cx)
                            })),
                    ),
            )
            .when(searching && search.state == LoadState::Idle, |header| {
                let among = if search.capped {
                    format!("the newest {}", search.all.len())
                } else {
                    search.all.len().to_string()
                };
                header.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{} of {among} runs", search.found)),
                )
            })
            .into_any_element();
        let status: ListStatus<HelmPanel> = if searching {
            ListStatus {
                state: search.state,
                error: search.error.clone(),
                error_link: None,
                is_empty: search.shown.is_empty(),
                refreshing: false,
                pager: Some(Pager {
                    page: search.page,
                    last_page: search.last_page,
                    go: |this: &mut HelmPanel, page, cx: &mut Context<HelmPanel>| {
                        this.run_search.page = page;
                        cx.notify();
                    },
                }),
            }
        } else {
            self.workflow_runs
                .paged_status(|this, page, cx| this.load_workflow_runs_page(page, cx))
        };
        self.list_screen(
            status,
            &self.workflow_runs_list,
            Some(header),
            ListLabels {
                loading: if searching {
                    "Fetching every run…"
                } else {
                    "Loading workflow runs…"
                },
                error: "Failed to load workflow runs",
                empty: if searching {
                    "No runs match your search"
                } else {
                    "No workflow runs found"
                },
            },
            |this, cx| {
                if this.searching_runs(cx) {
                    this.load_all_runs(cx);
                } else {
                    this.load_workflow_runs_page(this.workflow_runs.page, cx);
                }
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_must_be_somewhere_in_the_run() {
        let run: WorkflowRun = serde_json::from_value(json!({
            "id": 1, "name": "build_installers", "head_branch": "dev-v80",
            "head_sha": "abc", "run_number": 93, "event": "push",
            "status": "completed", "conclusion": "success", "html_url": "",
            "created_at": "", "updated_at": "", "display_title": "Merge the inbox"
        }))
        .unwrap();
        assert!(matches(&run, "INSTALLERS dev-v80"));
        assert!(matches(&run, "#93 inbox success"));
        assert!(!matches(&run, "installers failure"));
    }
}
