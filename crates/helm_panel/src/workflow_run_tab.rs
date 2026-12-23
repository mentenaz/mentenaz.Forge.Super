//! The workflow-run tab: one GitHub Actions run opened as its own workspace
//! tab, with its jobs drawn as a graph and polled until the run finishes.

mod details;
mod pipeline;

use super::*;
use details::{Details, duration};
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_flow::{FlowEdge, HandleDef, HandlePosition, Minimap};
use helm_backend::github::gh_get_file_text;

/// A job's box in the graph: its name over how it went. The graph's own
/// renderer draws near-black text, unreadable on a dark theme.
pub(super) fn render_workflow_job_node(
    node: &FlowNode,
    _window: &mut Window,
    cx: &mut App,
) -> gpui::AnyElement {
    let (name, state) = node.label.split_once('\n').unwrap_or((&node.label, ""));
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .px_2()
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(cx.theme().popover_foreground)
                .child(name.to_string()),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(state.to_string()),
        )
        .into_any_element()
}

/// Finds an already-open `WorkflowRunItem` tab for `run` in the active pane
/// and activates it, or opens a new one — same "find existing, else create"
/// dedup `database_panel`'s `open_schema_graph` uses for its own flow-graph
/// tabs.
pub(super) fn open_workflow_run_tab(
    run: WorkflowRun,
    owner: String,
    repo_name: String,
    gh_state: Arc<GhState>,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let run_id = run.id;
    let existing = workspace
        .active_pane()
        .read(cx)
        .items()
        .find_map(|item| item.downcast::<WorkflowRunItem>())
        .filter(|tab| tab.read(cx).run.id == run_id);

    if let Some(existing) = existing {
        workspace.activate_item(&existing, true, true, window, cx);
    } else {
        let handle = workspace.weak_handle();
        let tab = cx.new(|cx| WorkflowRunItem::new(run, owner, repo_name, gh_state, handle, cx));
        workspace.add_item_to_active_pane(Box::new(tab), None, true, window, cx);
    }
}

/// A single workflow run as its own workspace tab: its jobs as a graph, each
/// waiting on what its workflow file says it needs, and a pane for what the
/// selected job or the run has to say.
pub(super) struct WorkflowRunItem {
    pub(super) run: WorkflowRun,
    pub(super) jobs: Vec<WorkflowJob>,
    pub(super) flow_state: Entity<FlowState>,
    pub(super) graph: Entity<FlowGraph>,
    pub(super) controls: Entity<Controls>,
    minimap: Entity<Minimap>,
    pub(super) load_state: LoadState,
    pub(super) error_msg: String,
    /// Re-fetches `run`/`jobs` every few seconds for as long as the run's
    /// status isn't "completed". A `Task` cancels on drop, so this just
    /// stops on its own once the tab is closed (the entity, and this field
    /// with it, gets dropped) — nothing to clean up explicitly.
    pub(super) poll: Option<Task<()>>,
    pub(super) owner: String,
    pub(super) repo_name: String,
    pub(super) gh_state: Arc<GhState>,
    pub(super) focus_handle: FocusHandle,
    workspace: WeakEntity<Workspace>,
    details: Details,
    /// The workflow file's text, which says what waits for what.
    workflow: Option<String>,
    /// The jobs the graph was last laid out for.
    drawn: Vec<u64>,
    _selection: Subscription,
}

impl WorkflowRunItem {
    pub(super) fn new(
        run: WorkflowRun,
        owner: String,
        repo_name: String,
        gh_state: Arc<GhState>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|_| {
            let mut state = FlowState::new(Vec::new(), Vec::new());
            // Far enough out to see a wide pipeline.
            state.min_zoom = 0.3;
            state.fit_max_zoom = 1.0;
            // The side pane takes room from the graph as it opens.
            state.fit_on_resize = Some(60.0);
            state
        });
        // Clicking a job selects its node: that opens its pane.
        let selection = cx.observe(&state, |this, state, cx| {
            let selected = state
                .read(cx)
                .nodes
                .iter()
                .find(|node| node.selected)
                .and_then(|node| node.id.parse::<u64>().ok());
            if selected != this.details.selected {
                this.details.selected = selected;
                if let Some(job) = selected {
                    this.show_job(job, cx);
                }
            }
        });
        let graph = cx.new(|cx| {
            FlowGraph::new(state.clone(), cx)
                .bg_color(hex(cx.theme().sidebar))
                .grid_color(hex(cx.theme().sidebar_border))
                .node_bg_color(hex(cx.theme().popover))
                .node_border_color(hex(cx.theme().border))
                .default_renderer(render_workflow_job_node)
        });
        let controls = cx.new(|_| Controls::new(state.clone()));
        let minimap = cx.new(|cx| {
            let mut minimap = Minimap::new(state.clone());
            minimap.theme_colors(cx.theme().popover.opacity(0.85), cx.theme().border);
            minimap
        });
        let mut this = Self {
            run,
            jobs: Vec::new(),
            flow_state: state,
            graph,
            controls,
            minimap,
            load_state: LoadState::Idle,
            error_msg: String::new(),
            poll: None,
            owner,
            repo_name,
            gh_state,
            focus_handle: cx.focus_handle(),
            workspace,
            details: Details::default(),
            workflow: None,
            drawn: Vec::new(),
            _selection: selection,
        };
        this.poll_jobs(cx);
        this.fetch_workflow(cx);
        this
    }

    /// Fetches the workflow file as it was for this run. Without it the jobs
    /// still show, only with no lines between them.
    fn fetch_workflow(&mut self, cx: &mut Context<Self>) {
        // A reusable workflow's path ends in "@ref".
        let path = self
            .run
            .path
            .split('@')
            .next()
            .unwrap_or_default()
            .to_string();
        if path.is_empty() {
            return;
        }
        let sha = self.run.head_sha.clone();
        let (owner, name, state) = (
            self.owner.clone(),
            self.repo_name.clone(),
            self.gh_state.clone(),
        );
        cx.spawn(async move |this, cx| {
            let text =
                on_tokio(async move { gh_get_file_text(&owner, &name, &path, &sha, &state).await })
                    .await;
            this.update(cx, |this, cx| {
                if let Some(text) = text.log_err() {
                    this.workflow = Some(text);
                    this.drawn.clear();
                    this.sync_flow_nodes(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Fetches this run's own status plus its jobs/steps, applies them to
    /// the flow canvas, then — as long as the run hasn't finished — waits
    /// 8s and does it again. 8s matches the grain the GitHub Actions web UI
    /// itself polls at — fast enough to feel live, far short of the REST
    /// rate limit even for an hour-long build.
    pub(super) fn poll_jobs(&mut self, cx: &mut Context<Self>) {
        let run_id = self.run.id;
        let owner = self.owner.clone();
        let name = self.repo_name.clone();
        let gh_state = self.gh_state.clone();

        self.load_state = LoadState::Loading;
        cx.notify();

        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                // Below 2% of the allowance, refreshing pauses until the
                // reset, so what is left goes to what the user asks for.
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs());
                if let Some(rate) = gh_state.rate_limit()
                    && rate.is_critical()
                    && now < rate.reset_at
                {
                    let wait = (rate.reset_at - now).clamp(1, 60);
                    cx.background_executor()
                        .timer(Duration::from_secs(wait))
                        .await;
                    continue;
                }
                let (owner, name, gh_state) = (owner.clone(), name.clone(), gh_state.clone());
                let (run_result, jobs_result) = on_tokio(async move {
                    let run =
                        gh_get_workflow_run(owner.clone(), name.clone(), run_id, &gh_state).await;
                    let jobs = gh_get_workflow_run_jobs(owner, name, run_id, &gh_state).await;
                    (run, jobs)
                })
                .await;

                let mut is_completed = false;
                let alive = this
                    .update(cx, |this, cx| {
                        match run_result {
                            Ok(updated_run) => {
                                if updated_run.run_attempt != this.run.run_attempt {
                                    this.details.forget_attempt();
                                }
                                is_completed = updated_run.status == "completed";
                                this.run = updated_run;
                                this.load_state = LoadState::Idle;
                                this.error_msg.clear();
                            }
                            Err(e) => {
                                this.load_state = LoadState::Error;
                                this.error_msg = e.to_string();
                            }
                        }
                        if let Ok(jobs) = jobs_result {
                            this.jobs = jobs;
                            this.sync_flow_nodes(cx);
                            this.fetch_details(cx);
                        }
                        cx.notify();
                    })
                    .is_ok();

                if !alive || is_completed {
                    break;
                }

                cx.background_executor().timer(Duration::from_secs(8)).await;
            }
        }));
    }

    /// Pushes the jobs onto the graph. It is laid out again only when the
    /// jobs change, so that the 8 second refresh does not undo the user's
    /// panning and zooming.
    pub(super) fn sync_flow_nodes(&mut self, cx: &mut Context<Self>) {
        let now = chrono::Utc::now().timestamp();
        let looks: Vec<(u32, SharedString)> = self
            .jobs
            .iter()
            .map(|job| {
                let color = hex(workflow_status_color(cx, &job.status, &job.conclusion));
                let outcome = job.conclusion.as_deref().unwrap_or(&job.status);
                let took = duration(job.started_at.as_deref(), job.completed_at.as_deref(), now);
                let gap = if took.is_empty() { "" } else { " · " };
                let label = format!("{}\n{}{gap}{took}", job.name, outcome.replace('_', " "));
                (color, label.into())
            })
            .collect();
        let ids: Vec<u64> = self.jobs.iter().map(|job| job.id).collect();
        let names: Vec<&str> = self.jobs.iter().map(|job| job.name.as_str()).collect();
        let placed = (ids != self.drawn).then(|| pipeline::place(&names, self.workflow.as_deref()));

        self.flow_state.update(cx, |state, cx| {
            if let Some(placed) = &placed {
                state.nodes = ids
                    .iter()
                    .zip(&placed.positions)
                    .map(|(id, (x, y))| {
                        let mut node = FlowNode::new(id.to_string(), *x, *y)
                            .size(210.0, 70.0)
                            .handles(vec![
                                HandleDef::target(HandlePosition::Left).connectable(false),
                                HandleDef::source(HandlePosition::Right).connectable(false),
                            ]);
                        // The graph shows a run: nothing in it is the user's
                        // to delete or join up.
                        node.deletable = false;
                        node.connectable = false;
                        node
                    })
                    .collect();
                state.edges = placed
                    .edges
                    .iter()
                    .map(|(from, to)| {
                        let (from, to) = (ids[*from].to_string(), ids[*to].to_string());
                        let mut edge = FlowEdge::new(format!("{from}-{to}"), from, to);
                        edge.deletable = false;
                        edge.selectable = false;
                        edge
                    })
                    .collect();
            }
            for (node, (color, label)) in state.nodes.iter_mut().zip(looks) {
                node.accent_border = Some(color);
                node.label = label;
            }
            state.rebuild_lookup();
            if placed.is_some() && !state.nodes.is_empty() {
                state.request_fit(60.0);
            }
            cx.notify();
        });
        self.drawn = ids;
    }
}

impl EventEmitter<()> for WorkflowRunItem {}

impl Focusable for WorkflowRunItem {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WorkflowRunItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted_foreground = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;

        let run_status_label = self
            .run
            .conclusion
            .clone()
            .unwrap_or_else(|| self.run.status.clone());
        let run_color = workflow_status_color(cx, &self.run.status, &self.run.conclusion);
        let open_url = self.run.html_url.clone();
        let run_name = if self.run.display_title.is_empty() {
            self.run.name.clone()
        } else {
            format!("{} · {}", self.run.name, self.run.display_title)
        };
        let run_number = self.run.run_number;
        let head_branch = self.run.head_branch.clone().unwrap_or_default();

        let header = v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_semibold()
                            .text_color(foreground)
                            .child(run_name),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("workflow-run-details")
                            .outline()
                            .xsmall()
                            .label("Run details")
                            .on_click(cx.listener(|this, _, _, cx| this.show_run(cx))),
                    )
                    .child(
                        Button::new("workflow-run-refresh")
                            .ghost()
                            .xsmall()
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.poll_jobs(cx))),
                    )
                    .child(
                        Button::new("workflow-run-open-browser")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .label("Open in browser")
                            .on_click(move |_, _, cx| cx.open_url(&open_url)),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Pill::custom(run_color.opacity(0.2), run_color, run_color.opacity(0.3))
                            .xsmall()
                            .child(run_status_label),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_foreground)
                            .child(format!("#{} · {}", run_number, head_branch)),
                    ),
            );

        let divider = || Separator::horizontal();

        if self.jobs.is_empty() && self.load_state == LoadState::Loading {
            return v_flex()
                .size_full()
                .child(header)
                .child(divider())
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(Spinner::new().small())
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted_foreground)
                                        .child("Loading jobs…"),
                                ),
                        ),
                )
                .into_any_element();
        }
        if self.jobs.is_empty() && self.load_state == LoadState::Error {
            return v_flex()
                .size_full()
                .child(header)
                .child(divider())
                .child(
                    v_flex()
                        .gap_3()
                        .p_4()
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted_foreground)
                                .child(self.error_msg.clone()),
                        )
                        .child(
                            Button::new("workflow-run-graph-retry")
                                .outline()
                                .label("Retry")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.poll_jobs(cx);
                                })),
                        ),
                )
                .into_any_element();
        }
        if self.jobs.is_empty() {
            return v_flex()
                .size_full()
                .child(header)
                .child(divider())
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted_foreground)
                                .child("No jobs reported for this run yet"),
                        ),
                )
                .into_any_element();
        }

        let graph = div()
            .relative()
            .size_full()
            .child(self.graph.clone())
            .child(
                div()
                    .absolute()
                    .bottom(gpui::px(12.))
                    .left(gpui::px(12.))
                    .child(self.controls.clone()),
            )
            .child(
                div()
                    .absolute()
                    .bottom(gpui::px(12.))
                    .right(gpui::px(12.))
                    .child(self.minimap.clone()),
            );
        let body = match self.details.open {
            Some(pane) => h_resizable("workflow-run-body")
                .child(resizable_panel().child(graph))
                .child(
                    resizable_panel()
                        .size(px(460.))
                        .size_range(px(320.)..px(900.))
                        .flex_none()
                        .child(self.render_pane(pane, cx)),
                )
                .into_any_element(),
            None => graph.into_any_element(),
        };

        v_flex()
            .size_full()
            .child(header)
            .child(divider())
            .child(div().flex_1().min_h_0().w_full().child(body))
            .into_any_element()
    }
}

impl Item for WorkflowRunItem {
    type Event = ();

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        format!("{} #{}", self.run.name, self.run.run_number).into()
    }

    fn tab_tooltip_text(&self, _cx: &App) -> Option<SharedString> {
        Some(format!("{} #{}", self.run.name, self.run.run_number).into())
    }
}
