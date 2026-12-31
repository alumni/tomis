//! Command line tools at work, and what they print.

use std::collections::VecDeque;

use futures::{Stream, StreamExt as _};
use gpui_kit::{App, Context, SharedString, Task};
use tomis_engine::Result;
use tomis_engine::compose::{ComposeAction, Project, Source};
use tomis_engine::machine::{self, Machine, MachineAction};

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
            let is_listed = projects.iter().any(|project| {
                let files = |project: &Project| project.source.clone().map(|source| source.files);
                files(project) == files(opened)
            });
            if !is_listed {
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
        let files = |project: &Project| project.source.clone().map(|source| source.files);
        if let Some(listed) = self
            .projects()
            .into_iter()
            .find(|listed| files(listed) == files(&project))
        {
            project = listed;
        } else {
            self.opened.push(project.clone());
        }
        cx.notify();
        project_key(&project)
    }

    /// Takes a project without containers off the list.
    pub fn forget_project(&mut self, project: &Project, cx: &mut Context<Self>) {
        let key = project_key(project);
        self.opened.retain(|opened| project_key(opened) != key);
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

    /// Reads the services from a project's files. `None` while they can't be
    /// used, which `project_problem` explains.
    pub fn read_services(&self, project: &Project, cx: &App) -> Option<Task<Result<Vec<String>>>> {
        if self.project_problem(project).is_some() {
            return None;
        }
        let endpoint = self.engine()?.endpoint().clone();
        let (tools, source) = (self.tools.clone()?, project.source.clone()?);
        let name = known_name(project).map(str::to_owned);
        Some(runtime::spawn(cx, async move {
            tools.services(&source, name.as_deref(), &endpoint).await
        }))
    }

    pub fn run_compose(
        &mut self,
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
            ComposeAction::Up => format!("Up {}", project.name),
            ComposeAction::UpService(service) => format!("Up {service} of {}", project.name),
            ComposeAction::Down { .. } => format!("Down {}", project.name),
            ComposeAction::Pull => format!("Pull {}", project.name),
            ComposeAction::PullService(service) => format!("Pull {service} of {}", project.name),
        };
        let output = tools.run(source, known_name(project), action, engine.endpoint());
        let key = project_key(project);
        // Stays in the list when its last container goes, to be started again.
        if !self.opened.iter().any(|opened| project_key(opened) == key) {
            self.opened.push(Project {
                containers: Vec::new(),
                ..project.clone()
            });
        }
        self.start_job(key, title, output, cx, |_, _| {});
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
