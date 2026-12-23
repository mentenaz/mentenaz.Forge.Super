//! The pane beside the graph: one job's steps, errors and log, or the run's
//! own facts, controls and artifacts.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use chrono::{DateTime, Utc};
use gpui::{
    ListHorizontalSizingBehavior, ScrollHandle, ScrollStrategy, UniformListScrollHandle,
    uniform_list,
};
use helm_backend::github::{
    Annotation, Artifact, WorkflowStep, gh_cancel_run, gh_download_artifact, gh_get_job_log,
    gh_list_annotations, gh_list_artifacts, gh_rerun_failed_jobs, gh_rerun_job, gh_rerun_run,
};

use super::*;

/// Past this, a log line is cut on screen. Copying keeps all of it.
const LINE_SHOWN: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pane {
    Run,
    Job(u64),
}

pub(super) struct LogLine {
    /// When it was written, in Unix seconds.
    at: i64,
    text: SharedString,
}

enum Log {
    Loading,
    Ready(Arc<Vec<LogLine>>),
    Failed(SharedString),
}

#[derive(Default)]
pub(super) struct Details {
    pub(super) open: Option<Pane>,
    /// The job selected in the graph, to tell a new selection from a redraw.
    pub(super) selected: Option<u64>,
    /// The step whose part of the log is showing.
    step: Option<u64>,
    logs: HashMap<u64, Log>,
    annotations: HashMap<u64, Vec<Annotation>>,
    artifacts: Option<Result<Vec<Artifact>, SharedString>>,
    downloading: HashSet<u64>,
    /// What the last control or download came to.
    notice: Option<SharedString>,
    /// The list of steps.
    scroll: ScrollHandle,
    log_scroll: UniformListScrollHandle,
    /// A job was just opened: show where it failed once its log is here.
    jump: bool,
}

impl Details {
    /// Forgets what belonged to an earlier attempt of the run.
    pub(super) fn forget_attempt(&mut self) {
        self.logs.clear();
        self.annotations.clear();
        self.artifacts = None;
        self.step = None;
        if matches!(self.open, Some(Pane::Job(_))) {
            self.open = Some(Pane::Run);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Control {
    Cancel,
    RerunAll,
    RerunFailed,
    RerunJob(u64),
}

fn seconds(iso: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|time| time.timestamp())
}

/// "1h 02m", "3m 05s" or "12s" from `started` to `completed`, or to `now`
/// while it runs. Empty before it starts.
pub(super) fn duration(started: Option<&str>, completed: Option<&str>, now: i64) -> String {
    let Some(started) = started.and_then(seconds) else {
        return String::new();
    };
    let total = (completed.and_then(seconds).unwrap_or(now) - started).max(0);
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m {seconds:02}s"),
        _ => format!("{hours}h {minutes:02}m"),
    }
}

/// `text` without terminal colour codes.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

/// A job's log as lines. Each starts with the time it was written; one
/// without belongs to the line before.
fn parse_log(log: &str) -> Vec<LogLine> {
    let mut at = 0;
    log.trim_start_matches('\u{feff}')
        .lines()
        .map(|line| {
            let stamped = line
                .split_once(' ')
                .and_then(|(stamp, rest)| seconds(stamp).map(|time| (time, rest)));
            let text = match stamped {
                Some((time, rest)) => {
                    at = time;
                    rest
                }
                None => line,
            };
            let text = plain(text)
                .replace("##[group]", "▸ ")
                .replace("##[endgroup]", "");
            LogLine {
                at,
                text: text.into(),
            }
        })
        .collect()
}

/// How GitHub opens a step's part of the log, after "##[group]" is replaced.
const COMMAND: &str = "▸ Run ";
/// Marks a line GitHub wants noticed.
const ERROR: &str = "##[error]";
const POST: &str = "Post job cleanup.";
const COMPLETE: &str = "Cleaning up orphan processes";

/// The lines of step `number`. GitHub times steps only to the second, and a
/// job's short steps share one, so each step is cut at the line GitHub writes
/// when it starts one, and at its time only where there is no such line.
fn step_lines(lines: &[LogLine], steps: &[WorkflowStep], number: u64) -> Range<usize> {
    // Where each step that ran starts, in order.
    let mut starts: Vec<(u64, usize)> = Vec::new();
    let mut from = 0;
    for step in steps {
        if step.conclusion.as_deref() == Some("skipped") {
            continue;
        }
        let Some(began) = step.started_at.as_deref().and_then(seconds) else {
            continue;
        };
        let ended = step
            .completed_at
            .as_deref()
            .and_then(seconds)
            .unwrap_or(i64::MAX);
        let start = if starts.is_empty() {
            0
        } else {
            let during = |line: &LogLine| {
                line.at >= began.saturating_sub(1) && line.at <= ended.saturating_add(1)
            };
            let marker = |wanted: &dyn Fn(&str) -> bool| {
                (from..lines.len()).find(|&ix| during(&lines[ix]) && wanted(&lines[ix].text))
            };
            let found = if step.name.starts_with("Post ") {
                marker(&|text| text.starts_with(POST))
            } else if step.name == "Complete job" {
                marker(&|text| text.starts_with(COMPLETE))
            } else {
                // A step without a name of its own is called after its
                // command.
                let named = format!("▸ {}", step.name);
                marker(&|text| text == named).or_else(|| marker(&|text| text.starts_with(COMMAND)))
            };
            found.unwrap_or_else(|| lines.partition_point(|line| line.at < began).max(from))
        };
        starts.push((step.number, start));
        from = (start + 1).min(lines.len());
    }
    let Some(position) = starts.iter().position(|(one, _)| *one == number) else {
        return 0..0;
    };
    let start = starts[position].1;
    let end = starts.get(position + 1).map_or(lines.len(), |next| next.1);
    start..end.max(start)
}

/// The line of a failed step to show first. A tool's own error says why it
/// failed; GitHub's usually only says that it did, further down.
fn first_error(lines: &[LogLine]) -> usize {
    let text = |line: &LogLine| line.text.trim_start().to_lowercase();
    // A compiler or package manager's error, with a code or a file position.
    let diagnostic = |line: &LogLine| {
        let text = text(line);
        ["error[", "npm error", "npm err!"]
            .iter()
            .any(|start| text.starts_with(start))
            || text.contains(": error ")
            || text.contains(": error:")
    };
    let plain = |line: &LogLine| {
        let text = text(line);
        (text.starts_with("error:") && !text.starts_with("error: could not compile"))
            || text.starts_with("fatal:")
    };
    lines
        .iter()
        .position(diagnostic)
        // A script may print a plain error early and carry on, so of these the
        // last is the likeliest cause.
        .or_else(|| lines.iter().rposition(plain))
        .or_else(|| lines.iter().position(|line| line.text.contains(ERROR)))
        // Without any, what went wrong is usually at the end.
        .unwrap_or_else(|| lines.len().saturating_sub(1))
}

fn status_icon(status: &str, conclusion: &Option<String>) -> &'static str {
    match conclusion.as_deref() {
        Some("success") => "icons/check.svg",
        Some("failure" | "cancelled" | "timed_out") => "icons/x_circle.svg",
        Some(_) => "icons/circle.svg",
        None if status == "in_progress" => "icons/load_circle.svg",
        None => "icons/circle.svg",
    }
}

fn status_pill(status: &str, conclusion: &Option<String>, cx: &App) -> Pill {
    let color = workflow_status_color(cx, status, conclusion);
    let label = conclusion.clone().unwrap_or_else(|| status.to_string());
    Pill::custom(color.opacity(0.2), color, color.opacity(0.3))
        .xsmall()
        .rounded_full()
        .child(label.replace('_', " "))
}

/// A heading over part of the pane.
fn heading(text: impl Into<SharedString>, cx: &App) -> gpui::Div {
    div()
        .text_xs()
        .font_semibold()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

impl WorkflowRunItem {
    pub(super) fn show_job(&mut self, job: u64, cx: &mut Context<Self>) {
        if self.details.open != Some(Pane::Job(job)) {
            self.details.open = Some(Pane::Job(job));
            self.details.step = None;
            self.details.notice = None;
            self.details.log_scroll = UniformListScrollHandle::new();
            self.details.jump = true;
        }
        self.fetch_details(cx);
        self.jump_to_failure();
        cx.notify();
    }

    /// Picks the step the open job failed in and scrolls the log to its first
    /// error. Waits, doing nothing, while the log is still on its way.
    fn jump_to_failure(&mut self) {
        let Some(Pane::Job(id)) = self.details.open else {
            return;
        };
        let (true, Some(Log::Ready(lines))) = (self.details.jump, self.details.logs.get(&id))
        else {
            return;
        };
        self.details.jump = false;
        let Some(job) = self.jobs.iter().find(|one| one.id == id) else {
            return;
        };
        let Some((position, step)) =
            job.steps.iter().enumerate().find(|(_, step)| {
                matches!(step.conclusion.as_deref(), Some("failure" | "timed_out"))
            })
        else {
            return;
        };
        let shown = step_lines(lines, &job.steps, step.number);
        let target = first_error(&lines[shown.clone()]);
        self.details.step = Some(step.number);
        self.details.scroll.scroll_to_item(position);
        self.details
            .log_scroll
            .scroll_to_item(target, ScrollStrategy::Center);
    }

    pub(super) fn show_run(&mut self, cx: &mut Context<Self>) {
        self.details.open = Some(Pane::Run);
        self.details.notice = None;
        self.clear_selection(cx);
        self.fetch_details(cx);
        cx.notify();
    }

    fn close_pane(&mut self, cx: &mut Context<Self>) {
        self.details.open = None;
        self.clear_selection(cx);
        cx.notify();
    }

    /// Unselects the graph's node, so that clicking it again opens it again.
    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.details.selected = None;
        self.flow_state.update(cx, |state, cx| {
            for node in &mut state.nodes {
                node.selected = false;
            }
            cx.notify();
        });
    }

    /// Fetches what the open pane shows and does not have yet. A job's log
    /// and errors exist only once it has finished.
    pub(super) fn fetch_details(&mut self, cx: &mut Context<Self>) {
        match self.details.open {
            Some(Pane::Job(job)) => {
                let finished = self
                    .jobs
                    .iter()
                    .any(|one| one.id == job && one.status == "completed");
                if finished && !self.details.logs.contains_key(&job) {
                    self.fetch_log(job, cx);
                }
            }
            Some(Pane::Run) if self.details.artifacts.is_none() => self.fetch_artifacts(cx),
            _ => {}
        }
    }

    fn fetch_log(&mut self, job: u64, cx: &mut Context<Self>) {
        self.details.logs.insert(job, Log::Loading);
        let (owner, name, state) = (
            self.owner.clone(),
            self.repo_name.clone(),
            self.gh_state.clone(),
        );
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                let log = gh_get_job_log(&owner, &name, job, &state).await;
                // Errors are a help, not the point: without them the log
                // still shows.
                let annotations = gh_list_annotations(&owner, &name, job, &state).await;
                (log, annotations.unwrap_or_default())
            })
            .await;
            let (log, annotations) = result;
            let lines = match log {
                Ok(log) => Ok(cx
                    .background_spawn(async move { Arc::new(parse_log(&log)) })
                    .await),
                Err(error) => Err(SharedString::from(error.to_string())),
            };
            this.update(cx, |this, cx| {
                let log = match lines {
                    Ok(lines) => Log::Ready(lines),
                    Err(error) => Log::Failed(error),
                };
                this.details.logs.insert(job, log);
                this.details.annotations.insert(job, annotations);
                this.jump_to_failure();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fetch_artifacts(&mut self, cx: &mut Context<Self>) {
        let run = self.run.id;
        let (owner, name, state) = (
            self.owner.clone(),
            self.repo_name.clone(),
            self.gh_state.clone(),
        );
        cx.spawn(async move |this, cx| {
            let result =
                on_tokio(async move { gh_list_artifacts(&owner, &name, run, &state).await }).await;
            this.update(cx, |this, cx| {
                this.details.artifacts =
                    Some(result.map_err(|error| SharedString::from(error.to_string())));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn control(&mut self, control: Control, cx: &mut Context<Self>) {
        let run = self.run.id;
        let (owner, name, state) = (
            self.owner.clone(),
            self.repo_name.clone(),
            self.gh_state.clone(),
        );
        self.details.notice = Some("Asking GitHub…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                match control {
                    Control::Cancel => gh_cancel_run(&owner, &name, run, &state).await,
                    Control::RerunAll => gh_rerun_run(&owner, &name, run, &state).await,
                    Control::RerunFailed => gh_rerun_failed_jobs(&owner, &name, run, &state).await,
                    Control::RerunJob(job) => gh_rerun_job(&owner, &name, job, &state).await,
                }
            })
            .await;
            if result.is_ok() {
                // GitHub takes a moment to show the change.
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.details.notice = None;
                        this.poll_jobs(cx);
                    }
                    Err(error) => this.details.notice = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn confirm_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Cancel {} #{}?", self.run.name, self.run.run_number),
            None,
            &["Cancel the run", "Keep running"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() == Some(0) {
                this.update(cx, |this, cx| this.control(Control::Cancel, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Saves an artifact's zip file where the user says.
    fn download(&mut self, artifact: u64, name: String, cx: &mut Context<Self>) {
        let chosen =
            cx.prompt_for_new_path(&std::path::PathBuf::default(), Some(&format!("{name}.zip")));
        let (owner, repo, state) = (
            self.owner.clone(),
            self.repo_name.clone(),
            self.gh_state.clone(),
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.details.downloading.insert(artifact);
                this.details.notice = None;
                cx.notify();
            })
            .ok();
            let saved = match on_tokio(async move {
                gh_download_artifact(&owner, &repo, artifact, &state).await
            })
            .await
            {
                Ok(bytes) => {
                    let target = path.clone();
                    cx.background_spawn(async move { std::fs::write(target, bytes) })
                        .await
                        .map_err(|error| error.to_string())
                }
                Err(error) => Err(error.to_string()),
            };
            this.update(cx, |this, cx| {
                this.details.downloading.remove(&artifact);
                this.details.notice = Some(
                    match saved {
                        Ok(()) => format!("Saved {}", path.display()),
                        Err(error) => format!("Could not download {name}: {error}"),
                    }
                    .into(),
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens a file of this project at `line`, for an error that names one.
    fn open_in_editor(
        &mut self,
        path: String,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The path comes from the workflow's output: only one that stays
        // inside the project is followed.
        let inside = std::path::Path::new(&path)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
        let found = self
            .workspace
            .upgrade()
            .filter(|_| inside)
            .and_then(|workspace| {
                workspace
                    .read(cx)
                    .visible_worktrees(cx)
                    .map(|tree| tree.read(cx).abs_path().join(&path))
                    .find(|file| file.is_file())
                    .map(|file| (workspace, file))
            });
        let Some((workspace, file)) = found else {
            self.details.notice = Some(format!("{path} is not in the open project").into());
            cx.notify();
            return;
        };
        let opened = workspace.update(cx, |workspace, cx| {
            workspace.open_abs_path(file, Default::default(), window, cx)
        });
        cx.spawn_in(window, async move |_, cx| {
            let item = opened.await.log_err()?;
            let editor = item.downcast::<editor::Editor>()?;
            editor
                .update_in(cx, |editor, window, cx| {
                    let point = language::Point::new(line.saturating_sub(1), 0);
                    editor.go_to_singleton_buffer_point(point, window, cx);
                })
                .log_err()
        })
        .detach();
    }

    pub(super) fn render_pane(&self, pane: Pane, cx: &mut Context<Self>) -> gpui::AnyElement {
        let title = match pane {
            Pane::Run => "Run details".to_string(),
            Pane::Job(job) => self
                .jobs
                .iter()
                .find(|one| one.id == job)
                .map_or_else(|| "Job".to_string(), |one| one.name.clone()),
        };
        v_flex()
            .size_full()
            .min_w_0()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .items_center()
                            // A job's pane leads back to the run's.
                            .when(matches!(pane, Pane::Job(_)), |row| {
                                row.child(
                                    Button::new("helm-run-pane-back")
                                        .ghost()
                                        .xsmall()
                                        .flex_none()
                                        .icon(IconName::ArrowLeft)
                                        .tooltip("Back to run details")
                                        .on_click(cx.listener(|this, _, _, cx| this.show_run(cx))),
                                )
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_semibold()
                                    .child(title),
                            ),
                    )
                    .child(
                        Button::new("helm-run-pane-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Close")
                            .on_click(cx.listener(|this, _, _, cx| this.close_pane(cx))),
                    ),
            )
            .child(Separator::horizontal())
            .when_some(self.details.notice.clone(), |pane, notice| {
                pane.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(cx.theme().warning)
                        .child(notice),
                )
            })
            .child(match pane {
                Pane::Run => self.render_run_pane(cx),
                Pane::Job(job) => self.render_job_pane(job, cx),
            })
            .into_any_element()
    }

    fn render_run_pane(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let now = Utc::now().timestamp();
        let run = &self.run;
        let done = run.status == "completed";
        let failed = matches!(
            run.conclusion.as_deref(),
            Some("failure" | "cancelled" | "timed_out")
        );
        let started = run.run_started_at.as_deref().unwrap_or(&run.created_at);
        let fact = |label: &'static str, value: String| {
            h_flex()
                .gap_2()
                .child(div().w(px(80.)).flex_none().text_color(muted).child(label))
                .child(div().min_w_0().truncate().child(value))
        };

        let mut controls = h_flex().gap_2().flex_wrap();
        if done {
            controls = controls.child(
                Button::new("helm-run-rerun-all")
                    .outline()
                    .xsmall()
                    .label("Re-run all jobs")
                    .on_click(cx.listener(|this, _, _, cx| this.control(Control::RerunAll, cx))),
            );
            if failed {
                controls = controls.child(
                    Button::new("helm-run-rerun-failed")
                        .primary()
                        .xsmall()
                        .label("Re-run failed jobs")
                        .on_click(
                            cx.listener(|this, _, _, cx| this.control(Control::RerunFailed, cx)),
                        ),
                );
            }
        } else {
            controls = controls.child(
                Button::new("helm-run-cancel")
                    .outline()
                    .xsmall()
                    .label("Cancel run")
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_cancel(window, cx))),
            );
        }

        let jobs = self.jobs.iter().enumerate().map(|(ix, job)| {
            let id = job.id;
            h_flex()
                .id(("helm-run-job", ix))
                .gap_2()
                .items_center()
                .px_1()
                .rounded_md()
                .cursor_pointer()
                .hover(|row| row.bg(cx.theme().list_hover))
                .child(
                    Icon::empty()
                        .path(status_icon(&job.status, &job.conclusion))
                        .xsmall()
                        .flex_none()
                        .text_color(workflow_status_color(cx, &job.status, &job.conclusion)),
                )
                .child(div().flex_1().min_w_0().truncate().child(job.name.clone()))
                .child(div().flex_none().text_color(muted).child(duration(
                    job.started_at.as_deref(),
                    job.completed_at.as_deref(),
                    now,
                )))
                .on_click(cx.listener(move |this, _, _, cx| this.show_job(id, cx)))
        });

        let artifacts = match &self.details.artifacts {
            None => div().text_color(muted).child("Loading…").into_any_element(),
            Some(Err(error)) => div()
                .text_color(muted)
                .child(error.clone())
                .into_any_element(),
            Some(Ok(list)) if list.is_empty() => div()
                .text_color(muted)
                .child("This run kept no files")
                .into_any_element(),
            Some(Ok(list)) => v_flex()
                .gap_1()
                .children(list.iter().enumerate().map(|(ix, artifact)| {
                    let (id, name) = (artifact.id, artifact.name.clone());
                    let busy = self.details.downloading.contains(&id);
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                        .child(div().flex_none().text_color(muted).child(format!(
                            "{:.1} MB",
                            artifact.size_in_bytes as f64 / 1_048_576.
                        )))
                        .child(if artifact.expired {
                            div()
                                .flex_none()
                                .text_color(muted)
                                .child("expired")
                                .into_any_element()
                        } else {
                            Button::new(("helm-run-artifact", ix))
                                .ghost()
                                .xsmall()
                                .flex_none()
                                .label(if busy { "Downloading…" } else { "Download" })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.download(id, name.clone(), cx)
                                }))
                                .into_any_element()
                        })
                }))
                .into_any_element(),
        };

        div()
            .id("helm-run-pane")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .gap_3()
                    .p_3()
                    .text_xs()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .child(run.display_title.clone()),
                    )
                    .child(h_flex().child(status_pill(&run.status, &run.conclusion, cx)))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(fact(
                                "Workflow",
                                format!("{} #{}", run.name, run.run_number),
                            ))
                            .child(fact("File", run.path.clone()))
                            .child(fact("Attempt", run.run_attempt.to_string()))
                            .child(fact(
                                "Started by",
                                run.actor
                                    .as_ref()
                                    .map(|actor| actor.login.clone())
                                    .unwrap_or_default(),
                            ))
                            .child(fact("Event", run.event.replace('_', " ")))
                            .child(fact("Branch", run.head_branch.clone().unwrap_or_default()))
                            .child(fact("Commit", run.head_sha.chars().take(7).collect()))
                            .child(fact(
                                "Started",
                                started.replace('T', " ").replace('Z', " UTC"),
                            ))
                            .child(fact(
                                "Duration",
                                duration(
                                    Some(started),
                                    done.then_some(run.updated_at.as_str()),
                                    now,
                                ),
                            )),
                    )
                    .child(controls)
                    .child(heading("Jobs", cx))
                    .child(v_flex().children(jobs))
                    .child(heading("Artifacts", cx))
                    .child(artifacts),
            )
            .into_any_element()
    }

    fn render_job_pane(&self, job: u64, cx: &mut Context<Self>) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let now = Utc::now().timestamp();
        let Some(job) = self.jobs.iter().find(|one| one.id == job).cloned() else {
            return div()
                .p_3()
                .text_xs()
                .text_color(muted)
                .child("This job is no longer part of the run")
                .into_any_element();
        };
        let id = job.id;
        let url = job.html_url.clone();
        let log = self.details.logs.get(&id);

        let mut facts = vec![duration(
            job.started_at.as_deref(),
            job.completed_at.as_deref(),
            now,
        )];
        facts.extend(job.runner_name.clone());
        facts.extend((!job.labels.is_empty()).then(|| job.labels.join(", ")));
        facts.retain(|fact| !fact.is_empty());

        let summary = h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(status_pill(&job.status, &job.conclusion, cx))
            .child(div().text_color(muted).child(facts.join(" · ")))
            .child(div().flex_1())
            .when(self.run.status == "completed", |row| {
                row.child(
                    Button::new("helm-job-rerun")
                        .outline()
                        .xsmall()
                        .label("Re-run job")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.control(Control::RerunJob(id), cx)
                        })),
                )
            })
            .child(
                Button::new("helm-job-open")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ExternalLink)
                    .tooltip("Open in Browser")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );

        let problems: Vec<Annotation> = self
            .details
            .annotations
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|one| one.annotation_level != "notice")
            .cloned()
            .collect();
        let errors =
            (!problems.is_empty()).then(|| {
                v_flex()
                    .gap_1()
                    .child(heading("Errors and warnings", cx))
                    .child(
                        div()
                            .id("helm-job-errors")
                            .max_h(px(160.))
                            .overflow_y_scroll()
                            .child(v_flex().gap_1().children(
                                problems.into_iter().enumerate().map(|(ix, problem)| {
                                    let color = if problem.annotation_level == "failure" {
                                        cx.theme().danger
                                    } else {
                                        cx.theme().warning
                                    };
                                    // `.github` stands for the run itself, not a file.
                                    let file = (problem.path != ".github"
                                        && !problem.path.is_empty())
                                    .then(|| (problem.path.clone(), problem.start_line));
                                    v_flex()
                                        .id(("helm-job-error", ix))
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .border_l_2()
                                        .border_color(color)
                                        .child(
                                            problem.message.or(problem.title).unwrap_or_default(),
                                        )
                                        .when_some(file, |row, (path, line)| {
                                            row.child(
                                                div()
                                                    .text_color(muted)
                                                    .child(format!("{path}:{line}")),
                                            )
                                            .cursor_pointer()
                                            .hover(|row| row.bg(cx.theme().list_hover))
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.open_in_editor(
                                                        path.clone(),
                                                        line,
                                                        window,
                                                        cx,
                                                    )
                                                }),
                                            )
                                        })
                                }),
                            )),
                    )
            });

        let steps = v_flex().gap_1().child(heading("Steps", cx)).child(
            div()
                .id("helm-job-steps")
                .max_h(px(220.))
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .track_scroll(&self.details.scroll)
                .children(job.steps.iter().map(|step| {
                    let number = step.number;
                    let chosen = self.details.step == Some(number);
                    h_flex()
                        .id(("helm-job-step", number as usize))
                        .gap_2()
                        .items_center()
                        .px_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(chosen, |row| row.bg(cx.theme().list_active))
                        .hover(|row| row.bg(cx.theme().list_hover))
                        .child(
                            Icon::empty()
                                .path(status_icon(&step.status, &step.conclusion))
                                .xsmall()
                                .flex_none()
                                .text_color(workflow_status_color(
                                    cx,
                                    &step.status,
                                    &step.conclusion,
                                )),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(step.name.clone()))
                        .child(div().flex_none().text_color(muted).child(duration(
                            step.started_at.as_deref(),
                            step.completed_at.as_deref(),
                            now,
                        )))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // A second click goes back to the whole log.
                            this.details.step =
                                (this.details.step != Some(number)).then_some(number);
                            this.details.log_scroll = UniformListScrollHandle::new();
                            cx.notify();
                        }))
                })),
        );

        let step = self
            .details
            .step
            .and_then(|number| job.steps.iter().find(|step| step.number == number));
        let log_heading =
            step.map_or_else(|| "Log".to_string(), |step| format!("Log · {}", step.name));
        let note =
            |text: SharedString| div().p_2().text_color(muted).child(text).into_any_element();
        let mut copy = None;
        let body = match log {
            _ if job.status != "completed" => note(
                "GitHub hands over the log when the job finishes. The step running now is \
                 marked above."
                    .into(),
            ),
            None | Some(Log::Loading) => note("Loading the log…".into()),
            Some(Log::Failed(error)) => note(error.clone()),
            Some(Log::Ready(lines)) => {
                let shown = step.map_or(0..lines.len(), |step| {
                    step_lines(lines, &job.steps, step.number)
                });
                copy = Some((lines.clone(), shown.clone()));
                if shown.is_empty() {
                    note("Nothing was logged".into())
                } else {
                    let lines = lines.clone();
                    let danger = cx.theme().danger;
                    // The list is as wide as its longest line.
                    let longest = lines[shown.clone()]
                        .iter()
                        .enumerate()
                        .max_by_key(|(_, line)| line.text.len())
                        .map(|(ix, _)| ix);
                    uniform_list("helm-job-log", shown.len(), move |range, _, _| {
                        range
                            .map(|ix| {
                                let text = &lines[shown.start + ix].text;
                                let cut: String = text.chars().take(LINE_SHOWN).collect();
                                div()
                                    .px_2()
                                    .whitespace_nowrap()
                                    .when(text.contains(ERROR), |line| line.text_color(danger))
                                    .child(cut)
                            })
                            .collect()
                    })
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .with_width_from_item(longest)
                    .track_scroll(&self.details.log_scroll)
                    .size_full()
                    .font_family("Cascadia Mono")
                    .into_any_element()
                }
            }
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .p_3()
            .text_xs()
            .child(summary)
            .children(errors)
            .child(steps)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(heading(log_heading, cx))
                    .when_some(copy, |row, (lines, shown)| {
                        row.child(
                            Button::new("helm-job-log-copy")
                                .ghost()
                                .xsmall()
                                .label("Copy")
                                .on_click(move |_, _, cx| {
                                    let text: Vec<&str> = lines[shown.clone()]
                                        .iter()
                                        .map(|line| line.text.as_ref())
                                        .collect();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        text.join("\n"),
                                    ));
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(120.))
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .overflow_hidden()
                    .child(body),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_of_the_same_second_are_told_apart() {
        let at = "2026-01-01T10:00:05";
        let log = [
            "Current runner version",
            "##[group]Run test -f x",
            "\u{1b}[31mboom\u{1b}[0m",
            "##[group]Run echo done",
            "done",
            "Cleaning up orphan processes",
        ]
        .map(|line| format!("{at}.0000000Z {line}"))
        .join("\n");
        let lines = parse_log(&log);
        assert_eq!(lines[1].text.as_ref(), "▸ Run test -f x");
        assert_eq!(lines[2].text.as_ref(), "boom");
        let step = |number, name: &str| WorkflowStep {
            name: name.into(),
            status: "completed".into(),
            conclusion: None,
            number,
            started_at: Some(format!("{at}Z")),
            completed_at: Some(format!("{at}Z")),
        };
        let steps = [
            step(1, "Set up job"),
            step(2, "Check the tag"),
            step(3, "Run echo done"),
            step(4, "Complete job"),
        ];
        assert_eq!(step_lines(&lines, &steps, 1), 0..1);
        assert_eq!(step_lines(&lines, &steps, 2), 1..3);
        assert_eq!(step_lines(&lines, &steps, 3), 3..5);
        assert_eq!(step_lines(&lines, &steps, 4), 5..6);
    }

    #[test]
    fn a_failed_step_opens_at_the_cause() {
        let lines = |log: &[&str]| {
            parse_log(
                &log.iter()
                    .map(|line| format!("2026-01-01T10:00:05.0000000Z {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        let compiler = lines(&[
            "Compiling db",
            "error[E0432]: unresolved import",
            "error: could not compile",
            "##[error]Process completed with exit code 101.",
        ]);
        assert_eq!(first_error(&compiler), 1);
        // The script carried on past the first one.
        let carried_on = lines(&[
            "error: no such command: `about`",
            "Installing cargo-about",
            "error[E0599]: no method",
        ]);
        assert_eq!(first_error(&carried_on), 2);
        let plain = lines(&["error: no such command", "ok", "error: linker failed", "x"]);
        assert_eq!(first_error(&plain), 2);
        let tsc = lines(&["ok", "src/a.ts(1,2): error TS2304: no name", "done"]);
        assert_eq!(first_error(&tsc), 1);
        let only_github = lines(&["ok", "##[error]Process completed with exit code 1.", "x"]);
        assert_eq!(first_error(&only_github), 1);
        assert_eq!(first_error(&lines(&["ok", "no more"])), 1);
    }

    #[test]
    fn durations_read_short() {
        let from = Some("2026-01-01T10:00:00Z");
        assert_eq!(duration(from, Some("2026-01-01T10:00:12Z"), 0), "12s");
        assert_eq!(duration(from, Some("2026-01-01T10:03:05Z"), 0), "3m 05s");
        assert_eq!(duration(from, Some("2026-01-01T11:02:00Z"), 0), "1h 02m");
        assert_eq!(duration(None, None, 0), "");
    }
}
