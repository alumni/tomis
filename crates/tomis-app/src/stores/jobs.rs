//! Command line tools at work, and what they print.

use std::collections::VecDeque;

use futures::{Stream, StreamExt as _, stream};
use gpui_kit::{App, Context, SharedString, Task};
use tomis_engine::compose::{ComposeAction, Configuration, Project, Source, UpOptions};
use tomis_engine::machine::{self, Machine, MachineAction};
use tomis_engine::model::Container;
use tomis_engine::{ContainerAction, Engine, Error, Result};

use super::EngineStore;
use super::engine::Notice;
use crate::runtime;

/// More than anyone reads, and little enough to draw at once.
const KEPT_LINES: usize = 1000;

pub struct Job {
    pub title: SharedString,
    pub lines: VecDeque<SharedString>,
    /// `None` while it's going on.
    pub outcome: Option<std::result::Result<(), SharedString>>,
    /// Whether the user wants to see what it prints.
    pub is_shown: bool,
    /// Dropping it stops the tool.
    _work: Task<()>,
}

impl Job {
    pub fn is_running(&self) -> bool {
        self.outcome.is_none()
    }
}

/// Files stand for a project better than its name, which can change.
pub fn project_key(project: &Project) -> String {
    match project
        .source
        .as_ref()
        .and_then(|source| source.files.first())
    {
        Some(file) => format!("project:{}:{}", project.name, file.display()),
        None => format!("project:{}", project.name),
    }
}

/// Until something was created, only the tool knows the real name.
fn known_name(project: &Project) -> Option<&str> {
    let source = project.source.as_ref()?;
    source.started_with.map(|_| project.name.as_str())
}

/// Whether two are the same, even if one doesn't have its real name yet.
pub fn has_same_files(a: &Project, b: &Project) -> bool {
    let files = |project: &Project| project.source.clone().map(|source| source.files);
    a.source.is_some() && files(a) == files(b)
}

/// Stops containers and removes them. Yields a line for each.
async fn remove_all(engine: Engine, containers: Vec<Container>) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    for container in containers {
        if container.state.is_running() {
            // Removing it ends it in any case, but not as gently.
            let _ = engine
                .run_action(&container.id, ContainerAction::Stop)
                .await;
        }
        let removed = engine.remove_container(&container.id, false).await;
        let name = container.name;
        removed.map_err(|error| Error::Tool(format!("Couldn't remove {name}: {error}")))?;
        lines.push(format!("Removed {name}"));
    }
    Ok(lines)
}

pub fn machine_key(name: &str) -> String {
    format!("machine:{name}")
}

impl EngineStore {
    /// The latest job on something, by its key.
    pub fn job(&self, key: &str) -> Option<&Job> {
        self.jobs.get(key)
    }

    /// Whether a tool is working on something.
    pub fn is_working(&self, key: &str) -> bool {
        self.job(key).is_some_and(Job::is_running)
    }

    /// Stops a job. What it did so far stays done.
    pub fn stop_job(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(job) = self.jobs.get_mut(key).filter(|job| job.is_running()) {
            job._work = Task::ready(());
            job.outcome = Some(Err("Stopped".into()));
            self.refresh();
            cx.notify();
        }
    }

    /// Hides what a job prints. The job goes on, and shows again if it fails.
    pub fn hide_job(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(job) = self.jobs.get_mut(key) {
            job.is_shown = false;
            cx.notify();
        }
    }

    fn start_job(
        &mut self,
        key: String,
        title: String,
        output: impl Stream<Item = Result<String>> + Send + 'static,
        cx: &mut Context<Self>,
        finished: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        if self.is_working(&key) {
            return;
        }
        let mut output = runtime::stream(cx, 256, output);
        let id = key.clone();
        let work = cx.spawn(async move |this, cx| {
            let mut problem = None;
            while let Some(first) = output.next().await {
                // Tools print in bursts; draw once for each.
                let mut lines = vec![first];
                while let Ok(line) = output.try_recv() {
                    lines.push(line);
                }
                let updated = this.update(cx, |this, cx| {
                    let Some(job) = this.jobs.get_mut(&id) else {
                        return;
                    };
                    for line in lines {
                        match line {
                            Ok(line) => job.lines.push_back(line.into()),
                            Err(error) => problem = Some(SharedString::from(error.to_string())),
                        }
                    }
                    let excess = job.lines.len().saturating_sub(KEPT_LINES);
                    job.lines.drain(..excess);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                if let Some(job) = this.jobs.get_mut(&id) {
                    if let Some(message) = &problem {
                        job.is_shown = true;
                        cx.emit(Notice::Failed {
                            title: format!("{} failed", job.title).into(),
                            message: message.clone(),
                        });
                    }
                    job.outcome = Some(problem.map_or(Ok(()), Err));
                }
                finished(this, cx);
                this.refresh();
                cx.notify();
            })
            .ok();
        });
        self.jobs.insert(
            key,
            Job {
                title: title.into(),
                lines: VecDeque::new(),
                outcome: None,
                is_shown: true,
                _work: work,
            },
        );
        cx.notify();
    }

    /// The projects that have containers, and those the user opened.
    pub fn projects(&self) -> Vec<Project> {
        let mut projects = Project::list(self.containers());
        for opened in &self.opened {
            let mut listed = projects.iter();
            if !listed.any(|project| has_same_files(project, opened)) {
                projects.push(opened.clone());
            }
        }
        projects
    }

    /// Adds a project that may not have containers yet. Returns its key.
    pub fn open_project(&mut self, source: Source, cx: &mut Context<Self>) -> String {
        let mut project = Project {
            name: source.likely_name(),
            source: Some(source),
            containers: Vec::new(),
        };
        let mut listed = self.projects().into_iter();
        if let Some(listed) = listed.find(|listed| has_same_files(listed, &project)) {
            project = listed;
        }
        self.keep_project(&project);
        cx.notify();
        project_key(&project)
    }

    /// Lets a project stay in the list when its last container goes, to be
    /// started again.
    fn keep_project(&mut self, project: &Project) {
        let mut opened = self.opened.iter();
        if !opened.any(|opened| has_same_files(opened, project)) {
            self.opened.push(Project {
                containers: Vec::new(),
                ..project.clone()
            });
            self.save_projects();
        }
    }

    /// Takes a project without containers off the list.
    pub fn forget_project(&mut self, project: &Project, cx: &mut Context<Self>) {
        let key = project_key(project);
        self.opened.retain(|opened| project_key(opened) != key);
        self.save_projects();
        self.jobs.remove(&key);
        cx.notify();
    }

    /// Why a project's files can't be used now, if so.
    pub fn project_problem(&self, project: &Project) -> Option<String> {
        match &self.tools {
            Some(tools) => tools.problem(project.source.as_ref()),
            None => Some("Looking for Docker Compose or podman-compose…".to_owned()),
        }
    }

    /// Reads a project's files. `None` while they can't be used, which
    /// `project_problem` explains.
    pub fn read_configuration(
        &self,
        project: &Project,
        cx: &App,
    ) -> Option<Task<Result<Configuration>>> {
        if self.project_problem(project).is_some() {
            return None;
        }
        let endpoint = self.engine()?.endpoint().clone();
        let (tools, source) = (self.tools.clone()?, project.source.clone()?);
        let name = known_name(project).map(str::to_owned);
        Some(runtime::spawn(cx, async move {
            tools
                .configuration(&source, name.as_deref(), &endpoint)
                .await
        }))
    }

    pub fn run_compose(
        &mut self,
        project: &Project,
        action: ComposeAction,
        cx: &mut Context<Self>,
    ) {
        self.run_compose_after(Vec::new(), project, action, cx);
    }

    /// Removes containers that the project's files don't describe any more,
    /// then brings it up. The tools have an option for that, but podman-compose
    /// either ignores it or removes containers that are still wanted.
    pub fn up_without(
        &mut self,
        leftovers: Vec<Container>,
        project: &Project,
        options: UpOptions,
        cx: &mut Context<Self>,
    ) {
        self.run_compose_after(leftovers, project, ComposeAction::Up(options), cx);
    }

    fn run_compose_after(
        &mut self,
        leftovers: Vec<Container>,
        project: &Project,
        action: ComposeAction,
        cx: &mut Context<Self>,
    ) {
        let (Some(engine), Some(tools), Some(source)) =
            (self.engine(), &self.tools, &project.source)
        else {
            return;
        };
        let title = match &action {
            ComposeAction::Up(_) => format!("Up {}", project.name),
            ComposeAction::UpService(service) => format!("Up {service} of {}", project.name),
            ComposeAction::Down { .. } => format!("Down {}", project.name),
            ComposeAction::Pull => format!("Pull {}", project.name),
            ComposeAction::PullService(service) => format!("Pull {service} of {}", project.name),
        };
        let output = tools.run(source, known_name(project), action, engine.endpoint());
        // The tool only starts once the containers are gone.
        let mut output = Some(output);
        let removing = stream::once(remove_all(engine.clone(), leftovers));
        let output = removing.flat_map(move |removed| match removed {
            Ok(lines) => stream::iter(lines.into_iter().map(Ok))
                .chain(stream::iter(output.take()).flatten())
                .left_stream(),
            Err(error) => stream::iter([Err(error)]).right_stream(),
        });
        self.keep_project(project);
        self.start_job(project_key(project), title, output, cx, |_, _| {});
    }

    /// `None` without Podman, or before it has answered.
    pub fn machines(&self) -> Option<&[Machine]> {
        self.machines.as_deref()
    }

    pub fn run_machine_action(&mut self, action: MachineAction, cx: &mut Context<Self>) {
        let name = action.machine().to_owned();
        let verb = match &action {
            MachineAction::Create(_) => "Create",
            MachineAction::Start(_) => "Start",
            MachineAction::Stop(_) => "Stop",
            MachineAction::Remove(_) => "Remove",
        };
        let title = format!("{verb} {name}");
        let output = machine::run(&action);
        self.start_job(machine_key(&name), title, output, cx, |this, cx| {
            this.follow_machines(cx);
            // One that just started brings an engine along.
            if this.current().is_none() {
                this.search(cx);
            }
        });
    }
}
