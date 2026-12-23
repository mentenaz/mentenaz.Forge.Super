//! The "Run workflow" dialog: pick a workflow that can be started by hand and
//! a branch or tag, fill in what it asks for, and start it.

use gpui_component::IndexPath;
use gpui_component::select::{Select, SelectEvent, SelectState};
use helm_backend::github::{
    WorkflowFile, gh_dispatch_workflow, gh_get_branches, gh_get_workflow_files, gh_list_tags,
};

use super::*;

/// One input a workflow asks for.
#[derive(Clone, Debug, PartialEq)]
struct Field {
    name: String,
    description: String,
    required: bool,
    default: String,
    kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Text,
    Toggle,
    Choice(Vec<String>),
}

/// What `text` asks for when started by hand, or `None` if it cannot be.
fn dispatch_fields(text: &str) -> Option<Vec<Field>> {
    use serde_yaml_ng::Value;
    let workflow: Value = serde_yaml_ng::from_str(text).ok()?;
    // `on:` is a name, a list of names, or a map of name to settings.
    let dispatch = match workflow.get("on")? {
        Value::String(event) if event == "workflow_dispatch" => return Some(Vec::new()),
        Value::Sequence(events) => {
            return events
                .iter()
                .any(|event| event.as_str() == Some("workflow_dispatch"))
                .then(Vec::new);
        }
        events => events.get("workflow_dispatch")?,
    };
    let Some(inputs) = dispatch.get("inputs").and_then(Value::as_mapping) else {
        return Some(Vec::new());
    };
    let scalar = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(on)) => on.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    };
    Some(
        inputs
            .iter()
            .filter_map(|(name, input)| {
                let kind = match input.get("type").and_then(Value::as_str) {
                    Some("boolean") => Kind::Toggle,
                    Some("choice") => Kind::Choice(
                        input
                            .get("options")
                            .and_then(Value::as_sequence)
                            .map(|options| options.iter().map(|one| scalar(Some(one))).collect())
                            .unwrap_or_default(),
                    ),
                    _ => Kind::Text,
                };
                Some(Field {
                    name: name.as_str()?.to_string(),
                    description: scalar(input.get("description")),
                    required: input.get("required").and_then(Value::as_bool) == Some(true),
                    default: scalar(input.get("default")),
                    kind,
                })
            })
            .collect(),
    )
}

/// A field's widget, and for a switch or a choice the value it holds.
enum Answer {
    Text(Entity<InputState>),
    Toggle(bool),
    Choice {
        select: Entity<SelectState<Vec<String>>>,
        value: String,
        _changed: Subscription,
    },
}

struct Startable {
    file: String,
    title: String,
    fields: Vec<Field>,
}

/// The files that can be started by hand, under the name each gives itself.
fn startable(files: Vec<WorkflowFile>) -> Vec<Startable> {
    let mut found: Vec<Startable> = files
        .into_iter()
        .filter_map(|file| {
            let fields = dispatch_fields(&file.text)?;
            let title = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&file.text)
                .ok()
                .and_then(|yaml| yaml.get("name")?.as_str().map(str::to_string))
                .unwrap_or_else(|| file.name.clone());
            Some(Startable {
                file: file.name,
                title,
                fields,
            })
        })
        .collect();
    found.sort_by_key(|one| one.title.to_lowercase());
    found
}

struct Choices {
    select: Entity<SelectState<Vec<String>>>,
    _changed: Subscription,
}

pub(super) struct RunDispatchModal {
    parent: Entity<HelmPanel>,
    gh_state: Arc<GhState>,
    owner: String,
    repo: String,
    focus_handle: FocusHandle,
    ref_name: String,
    refs: Option<Choices>,
    workflows: Vec<Startable>,
    workflow_select: Option<Choices>,
    chosen: Option<usize>,
    answers: Vec<Answer>,
    loading: bool,
    sending: bool,
    error: Option<SharedString>,
    /// Drops a slow answer for a ref that is no longer chosen.
    generation: usize,
}

impl RunDispatchModal {
    pub(super) fn new(
        parent: Entity<HelmPanel>,
        gh_state: Arc<GhState>,
        owner: String,
        repo: String,
        default_branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = Self {
            parent,
            gh_state,
            owner,
            repo,
            focus_handle: cx.focus_handle(),
            ref_name: default_branch,
            refs: None,
            workflows: Vec::new(),
            workflow_select: None,
            chosen: None,
            answers: Vec::new(),
            loading: false,
            sending: false,
            error: None,
            generation: 0,
        };
        // After the constructor: it runs while the panel is being updated.
        cx.defer_in(window, |this, window, cx| {
            this.load_refs(window, cx);
            this.load_workflows(window, cx);
        });
        this
    }

    fn load_refs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (owner, repo, state) = (self.owner.clone(), self.repo.clone(), self.gh_state.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = on_tokio(async move {
                let branches = gh_get_branches(owner.clone(), repo.clone(), &state).await?;
                // Without tags the branches can still be picked.
                let tags = gh_list_tags(owner, repo, &state).await.unwrap_or_default();
                Ok::<_, GhError>((branches, tags))
            })
            .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok((branches, tags)) => {
                    let mut names: Vec<String> =
                        branches.into_iter().map(|branch| branch.name).collect();
                    names.extend(tags.into_iter().map(|tag| tag.name));
                    let selected = names
                        .iter()
                        .position(|name| *name == this.ref_name)
                        .map(IndexPath::new);
                    let select =
                        cx.new(|cx| SelectState::new(names, selected, window, cx).searchable(true));
                    let changed = cx.subscribe_in(
                        &select,
                        window,
                        |this, _, event: &SelectEvent<Vec<String>>, window, cx| {
                            let SelectEvent::Confirm(choice) = event;
                            if let Some(name) = choice.clone() {
                                this.ref_name = name;
                                this.load_workflows(window, cx);
                            }
                        },
                    );
                    this.refs = Some(Choices {
                        select,
                        _changed: changed,
                    });
                    cx.notify();
                }
                Err(error) => {
                    this.error = Some(error.to_string().into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Reads the workflows as the chosen ref has them.
    fn load_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        self.error = None;
        cx.notify();
        let previous = self
            .chosen
            .and_then(|ix| self.workflows.get(ix))
            .map(|one| one.file.clone());
        let (owner, repo, state) = (self.owner.clone(), self.repo.clone(), self.gh_state.clone());
        let ref_name = self.ref_name.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result =
                on_tokio(
                    async move { gh_get_workflow_files(&owner, &repo, &ref_name, &state).await },
                )
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                this.chosen = None;
                this.answers.clear();
                this.workflow_select = None;
                match result {
                    Ok(files) => this.offer(startable(files), previous, window, cx),
                    Err(error) => {
                        this.workflows.clear();
                        this.error = Some(error.to_string().into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn offer(
        &mut self,
        workflows: Vec<Startable>,
        previous: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflows = workflows;
        if self.workflows.is_empty() {
            return;
        }
        let titles: Vec<String> = self.workflows.iter().map(|one| one.title.clone()).collect();
        let keep = previous.and_then(|file| self.workflows.iter().position(|one| one.file == file));
        let selected = keep.map(IndexPath::new);
        let select = cx.new(|cx| SelectState::new(titles, selected, window, cx).searchable(true));
        let changed = cx.subscribe_in(
            &select,
            window,
            |this, _, event: &SelectEvent<Vec<String>>, window, cx| {
                let SelectEvent::Confirm(choice) = event;
                let chosen = choice
                    .as_ref()
                    .and_then(|title| this.workflows.iter().position(|one| one.title == *title));
                this.choose(chosen, window, cx);
            },
        );
        self.workflow_select = Some(Choices {
            select,
            _changed: changed,
        });
        self.choose(keep, window, cx);
    }

    /// Builds the form for a workflow, filled in with its defaults.
    fn choose(&mut self, chosen: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen = chosen;
        self.error = None;
        let fields = chosen
            .and_then(|ix| self.workflows.get(ix))
            .map(|one| one.fields.clone())
            .unwrap_or_default();
        self.answers = fields
            .into_iter()
            .enumerate()
            .map(|(ix, field)| match field.kind {
                Kind::Text => Answer::Text(
                    cx.new(|cx| InputState::new(window, cx).default_value(field.default)),
                ),
                Kind::Toggle => Answer::Toggle(field.default == "true"),
                Kind::Choice(options) => {
                    let selected = options
                        .iter()
                        .position(|one| *one == field.default)
                        .unwrap_or(0);
                    let value = options.get(selected).cloned().unwrap_or_default();
                    let select = cx.new(|cx| {
                        SelectState::new(options, Some(IndexPath::new(selected)), window, cx)
                    });
                    let changed = cx.subscribe(
                        &select,
                        move |this: &mut Self, _, event: &SelectEvent<Vec<String>>, cx| {
                            let SelectEvent::Confirm(choice) = event;
                            if let (Some(choice), Some(Answer::Choice { value, .. })) =
                                (choice, this.answers.get_mut(ix))
                            {
                                *value = choice.clone();
                                cx.notify();
                            }
                        },
                    );
                    Answer::Choice {
                        select,
                        value,
                        _changed: changed,
                    }
                }
            })
            .collect();
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(workflow) = self.chosen.and_then(|ix| self.workflows.get(ix)) else {
            return;
        };
        if self.sending || self.loading {
            return;
        }
        let mut inputs = Vec::new();
        for (field, answer) in workflow.fields.iter().zip(&self.answers) {
            let value = match answer {
                Answer::Text(input) => input.read(cx).value().trim().to_string(),
                Answer::Toggle(on) => on.to_string(),
                Answer::Choice { value, .. } => value.clone(),
            };
            if value.is_empty() {
                if field.required {
                    self.error = Some(format!("\"{}\" is required.", field.name).into());
                    cx.notify();
                    return;
                }
                // Left out, the workflow's own default applies.
                continue;
            }
            inputs.push((field.name.clone(), value));
        }
        self.sending = true;
        self.error = None;
        cx.notify();
        let (file, title) = (workflow.file.clone(), workflow.title.clone());
        let (owner, repo, state) = (self.owner.clone(), self.repo.clone(), self.gh_state.clone());
        let ref_name = self.ref_name.clone();
        cx.spawn(async move |this, cx| {
            let ref_sent = ref_name.clone();
            let result = on_tokio(async move {
                gh_dispatch_workflow(&owner, &repo, &file, &ref_sent, inputs, &state).await
            })
            .await;
            this.update(cx, |this, cx| {
                this.sending = false;
                match result {
                    Ok(()) => {
                        this.parent.update(cx, |panel, cx| {
                            panel.workflow_started(format!("Started {title} on {ref_name}."), cx)
                        });
                        cx.emit(DismissEvent);
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_field(&self, ix: usize, field: &Field, cx: &mut Context<Self>) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let widget = match self.answers.get(ix) {
            Some(Answer::Text(input)) => Input::new(input).into_any_element(),
            Some(Answer::Toggle(on)) => Switch::new(("helm-dispatch-toggle", ix))
                .checked(*on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    if let Some(Answer::Toggle(on)) = this.answers.get_mut(ix) {
                        *on = *checked;
                        cx.notify();
                    }
                }))
                .into_any_element(),
            Some(Answer::Choice { select, .. }) => Select::new(select).into_any_element(),
            None => div().into_any_element(),
        };
        let label = if field.required {
            format!("{} *", field.name)
        } else {
            field.name.clone()
        };
        v_flex()
            .gap_1()
            .child(div().text_sm().font_semibold().child(label))
            .when(!field.description.is_empty(), |column| {
                column.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(field.description.clone()),
                )
            })
            .child(widget)
            .into_any_element()
    }
}

impl Focusable for RunDispatchModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for RunDispatchModal {}

impl ModalView for RunDispatchModal {}

impl Render for RunDispatchModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let labelled = |label: &str| {
            v_flex()
                .gap_1()
                .child(div().text_sm().font_semibold().child(label.to_string()))
        };
        let fields = self
            .chosen
            .and_then(|ix| self.workflows.get(ix))
            .map(|one| one.fields.clone())
            .unwrap_or_default();
        let rows: Vec<gpui::AnyElement> = fields
            .iter()
            .enumerate()
            .map(|(ix, field)| self.render_field(ix, field, cx))
            .collect();

        v_flex()
            .track_focus(&self.focus_handle)
            .w(px(520.))
            .max_h(px(720.))
            .gap_3()
            .p_4()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .rounded_lg()
            .text_color(cx.theme().foreground)
            .child(div().font_semibold().child("Run workflow"))
            .child(
                labelled("Branch or tag").child(match &self.refs {
                    Some(refs) => Select::new(&refs.select)
                        .search_placeholder("Search…")
                        .into_any_element(),
                    None => div()
                        .text_sm()
                        .text_color(muted)
                        .child(self.ref_name.clone())
                        .into_any_element(),
                }),
            )
            .child(
                labelled("Workflow").child(match &self.workflow_select {
                    _ if self.loading => h_flex()
                        .gap_2()
                        .items_center()
                        .text_sm()
                        .text_color(muted)
                        .child(Spinner::new().xsmall())
                        .child("Reading the workflows…")
                        .into_any_element(),
                    Some(workflows) => Select::new(&workflows.select)
                        .placeholder("Choose a workflow")
                        .search_placeholder("Search…")
                        .into_any_element(),
                    None => div()
                        .text_sm()
                        .text_color(muted)
                        .child("No workflow here can be started by hand (workflow_dispatch).")
                        .into_any_element(),
                }),
            )
            .child(
                v_flex()
                    .id("helm-dispatch-fields")
                    .gap_3()
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_sm().text_color(cx.theme().danger).child(error)),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("helm-dispatch-cancel")
                            .outline()
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        Button::new("helm-dispatch-run")
                            .primary()
                            .label(if self.sending {
                                "Starting…"
                            } else {
                                "Run workflow"
                            })
                            .disabled(self.chosen.is_none() || self.loading || self.sending)
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    ),
            )
    }
}

impl HelmPanel {
    pub(super) fn open_run_dispatch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(repo), Some(workspace)) = (self.selected_repo.clone(), self.workspace.upgrade())
        else {
            return;
        };
        let parent = cx.entity();
        let gh_state = self.gh_state.clone();
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, move |window, cx| {
                RunDispatchModal::new(
                    parent,
                    gh_state,
                    repo.owner.login,
                    repo.name,
                    repo.default_branch,
                    window,
                    cx,
                )
            });
        });
    }

    /// Says the run was started and fetches the list once GitHub has had a
    /// moment to add it.
    fn workflow_started(&mut self, message: String, cx: &mut Context<Self>) {
        self.notify(message, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            this.update(cx, |this, cx| {
                if this.screen == HelmScreen::WorkflowRuns {
                    this.run_search.forget();
                    this.load_workflow_runs(cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workflow_asks_for_its_inputs() {
        let fields = dispatch_fields(
            "name: x\non:\n  push:\n  workflow_dispatch:\n    inputs:\n      tag:\n        description: Which\n        required: true\n      dry:\n        type: boolean\n        default: true\n      arch:\n        type: choice\n        options: [x86_64, aarch64]\n",
        )
        .unwrap();
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].name, "tag");
        assert!(fields[0].required && fields[0].kind == Kind::Text);
        assert_eq!(
            (fields[1].default.as_str(), &fields[1].kind),
            ("true", &Kind::Toggle)
        );
        assert_eq!(
            fields[2].kind,
            Kind::Choice(vec!["x86_64".into(), "aarch64".into()])
        );
    }

    #[test]
    fn only_dispatch_workflows_can_be_started() {
        assert_eq!(dispatch_fields("on: workflow_dispatch"), Some(Vec::new()));
        assert_eq!(
            dispatch_fields("on: [push, workflow_dispatch]"),
            Some(Vec::new())
        );
        assert_eq!(
            dispatch_fields("on:\n  workflow_dispatch:\n"),
            Some(Vec::new())
        );
        assert_eq!(dispatch_fields("on: push"), None);
        assert_eq!(dispatch_fields("on:\n  push:\n"), None);
    }
}
