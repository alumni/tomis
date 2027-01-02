use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use futures::channel::{mpsc, oneshot};
use futures::future::OptionFuture;
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::{AsyncApp, Context, EventEmitter, SharedString, Task, WeakEntity};
use tomis_engine::client::Created;
use tomis_engine::compose::{Project, Tools};
use tomis_engine::machine::{self, Machine};
use tomis_engine::model::Container;
use tomis_engine::pods::Pod;
use tomis_engine::resources::{Image, Network, Volume};
use tomis_engine::{
    Advice, Change, ContainerAction, Engine, Environment, Error, Probe, ProbeFailure, PullProgress,
    Target, advice, discover,
};

use super::jobs::Job;
use crate::runtime;
use crate::state::{ImageGrouping, State, StateFile};

/// Starting one container causes a burst of events; refresh once per burst.
const SETTLE: Duration = Duration::from_millis(150);
/// Keeps wording such as "Up 3 minutes" true when nothing happens, and
/// catches changes the engine doesn't report.
const REFRESH: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(3);
const MACHINES_REFRESH: Duration = Duration::from_secs(15);

const EVERYTHING: [Change; 4] = [
    Change::Containers,
    Change::Images,
    Change::Volumes,
    Change::Networks,
];

pub enum Connection {
    Searching,
    Connected(Engine),
    /// It stopped answering. Tomis keeps trying until it's back or the user
    /// picks another.
    Lost(Engine),
    /// Nothing works; this is what might help.
    Unavailable(Vec<Advice>),
}

/// A part of what there is to see about a container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerTab {
    Overview,
    Logs,
    Terminal,
    Files,
    Stats,
    Inspect,
}

/// Something with a panel of its own.
#[derive(Clone, Debug)]
pub enum Place {
    Container {
        id: String,
        /// `None` for whatever is shown first, or was before.
        tab: Option<ContainerTab>,
    },
    Thing(Target),
}

/// How something the user asked for turned out.
#[derive(Clone)]
pub enum Notice {
    Done(SharedString),
    /// The user wants to see something.
    Show(Place),
    /// The user wants a terminal on this computer, in this folder.
    Terminal(PathBuf),
    /// It worked, but not entirely.
    Warning {
        title: SharedString,
        message: SharedString,
    },
    Failed {
        title: SharedString,
        message: SharedString,
    },
}

#[derive(Default)]
struct Lists {
    containers: Vec<Container>,
    images: Vec<Image>,
    volumes: Vec<Volume>,
    networks: Vec<Network>,
    pods: Vec<Pod>,
}

/// The lists that were asked for.
struct Loaded {
    containers: Option<tomis_engine::Result<Vec<Container>>>,
    images: Option<tomis_engine::Result<Vec<Image>>>,
    volumes: Option<tomis_engine::Result<Vec<Volume>>>,
    networks: Option<tomis_engine::Result<Vec<Network>>>,
    pods: Option<tomis_engine::Result<Vec<Pod>>>,
}

impl Loaded {
    async fn load(engine: Engine, wanted: HashSet<Change>) -> Self {
        let want = |change| wanted.contains(&change).then_some(());
        let (containers, images, volumes, networks, pods) = futures::join!(
            OptionFuture::from(want(Change::Containers).map(|()| engine.containers())),
            OptionFuture::from(want(Change::Images).map(|()| engine.images())),
            OptionFuture::from(want(Change::Volumes).map(|()| engine.volumes())),
            OptionFuture::from(want(Change::Networks).map(|()| engine.networks())),
            // Nothing happens to a pod without happening to its containers.
            OptionFuture::from(want(Change::Containers).map(|()| engine.pods())),
        );
        Self {
            containers,
            images,
            volumes,
            networks,
            pods,
        }
    }
}

/// An image being downloaded.
pub struct Pull {
    pub id: usize,
    pub reference: SharedString,
    pub progress: PullProgress,
    pub error: Option<SharedString>,
    /// Dropping it stops the download.
    _work: Task<()>,
}

/// The engines on this machine, and what's on the one in use.
pub struct EngineStore {
    environment: Environment,
    state_file: StateFile,
    probes: Vec<Probe>,
    searching: bool,
    connection: Connection,
    lists: Lists,
    loaded: bool,
    /// Why a list may be out of date, though the engine answers.
    problem: Option<SharedString>,
    /// What's being changed right now, by key.
    busy: HashSet<String>,
    pulls: Vec<Pull>,
    pulls_started: usize,
    /// The Compose tools for the engine in use, once they're known.
    pub(super) tools: Option<Tools>,
    /// Projects that stay listed without containers.
    pub(super) opened: Vec<Project>,
    /// The latest on each thing, by key.
    pub(super) jobs: HashMap<String, Job>,
    pub(super) machines: Option<Vec<Machine>>,
    refresh: mpsc::UnboundedSender<()>,
    _search: Task<()>,
    _sync: Task<()>,
    _tools: Task<()>,
    _machines: Task<()>,
}

impl EventEmitter<Notice> for EngineStore {}

impl EngineStore {
    pub fn new(environment: Environment, state_file: StateFile, cx: &mut Context<Self>) -> Self {
        let mut store = Self {
            environment,
            state_file,
            probes: Vec::new(),
            searching: false,
            connection: Connection::Searching,
            lists: Lists::default(),
            loaded: false,
            problem: None,
            busy: HashSet::new(),
            pulls: Vec::new(),
            pulls_started: 0,
            tools: None,
            opened: Vec::new(),
            jobs: HashMap::new(),
            machines: None,
            refresh: mpsc::unbounded().0,
            _search: Task::ready(()),
            _sync: Task::ready(()),
            _tools: Task::ready(()),
            _machines: Task::ready(()),
        };
        store.search(cx);
        store.follow_machines(cx);
        store
    }

    /// Looks for engines, and uses the first that works unless there's one in
    /// use already. Doesn't give up until something works.
    pub fn search(&mut self, cx: &mut Context<Self>) {
        self.searching = true;
        cx.notify();
        self._search = cx.spawn(async move |this, cx| {
            loop {
                let Ok(mut found) = this.update(cx, |this, cx| {
                    runtime::stream(cx, 16, discover(this.environment.clone()))
                }) else {
                    return;
                };
                let mut probes = Vec::new();
                while let Some(probe) = found.next().await {
                    let engine = probe.result.as_ref().ok().cloned();
                    probes.push(probe);
                    let updated = this.update(cx, |this, cx| match engine {
                        // Usable right away, while others are still being asked.
                        Some(engine) if this.current().is_none() => this.connect(engine, cx),
                        _ => {}
                    });
                    if updated.is_err() {
                        return;
                    }
                }
                let done = this.update(cx, |this, cx| {
                    this.probes = probes;
                    if this.current().is_some() {
                        this.searching = false;
                    } else {
                        this.connection = Connection::Unavailable(advice(this.failures()));
                    }
                    cx.notify();
                    !this.searching
                });
                if !matches!(done, Ok(false)) {
                    return;
                }
                cx.background_executor().timer(RETRY).await;
            }
        });
    }

    fn failures(&self) -> impl Iterator<Item = (&tomis_engine::Endpoint, ProbeFailure)> {
        self.probes
            .iter()
            .filter_map(|probe| Some((&probe.endpoint, *probe.result.as_ref().err()?)))
    }

    /// Switches to an engine.
    pub fn connect(&mut self, engine: Engine, cx: &mut Context<Self>) {
        self.connection = Connection::Connected(engine.clone());
        self.lists = Lists::default();
        self.loaded = false;
        self.problem = None;
        self.busy.clear();
        // Projects belong to the engine they were used with.
        let address = engine.endpoint().to_string();
        self.opened = self.state_file.load().projects_of(&address);
        // Work goes on; dropping it would leave things half done.
        self.jobs
            .retain(|key, job| key.starts_with("machine:") || job.is_running());
        self.tools = None;
        let kind = engine.info().kind;
        let looking = runtime::spawn(cx, async move { Tools::find(kind).await });
        self._tools = cx.spawn(async move |this, cx| {
            let tools = looking.await;
            this.update(cx, |this, cx| {
                this.tools = Some(tools);
                cx.notify();
            })
            .ok();
        });
        let (refresh, mut refreshes) = mpsc::unbounded();
        self.refresh = refresh;
        cx.notify();
        self._sync = cx.spawn(async move |this, cx| {
            let endpoint = engine.endpoint().clone();
            let mut current = Some(engine);
            loop {
                if let Some(engine) = current.take() {
                    Self::follow(&this, &engine, &mut refreshes, cx).await;
                    let updated = this.update(cx, |this, cx| {
                        this.connection = Connection::Lost(engine);
                        cx.notify();
                    });
                    if updated.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(RETRY).await;
                let endpoint = endpoint.clone();
                let connecting = cx.update(|cx| runtime::spawn(cx, Engine::connect(endpoint)));
                if let Ok(engine) = connecting.await {
                    let updated = this.update(cx, |this, cx| {
                        this.connection = Connection::Connected(engine.clone());
                        cx.notify();
                    });
                    if updated.is_err() {
                        return;
                    }
                    current = Some(engine);
                }
            }
        });
    }

    /// Keeps the list of machines current, wherever there can be any.
    pub(super) fn follow_machines(&mut self, cx: &mut Context<Self>) {
        self._machines = cx.spawn(async move |this, cx| {
            loop {
                let listed = cx.update(|cx| runtime::spawn(cx, machine::list())).await;
                let goes_on = this.update(cx, |this, cx| {
                    // A failure keeps what was known. It's often brief.
                    if let Ok(machines) = listed
                        && this.machines != machines
                    {
                        this.machines = machines;
                        cx.notify();
                    }
                    let has_some = this.machines.as_ref().is_some_and(|all| !all.is_empty());
                    machine::NEEDED || has_some
                });
                if !matches!(goes_on, Ok(true)) {
                    return;
                }
                cx.background_executor().timer(MACHINES_REFRESH).await;
            }
        });
    }

    /// Keeps the lists current until the connection is lost.
    async fn follow(
        this: &WeakEntity<Self>,
        engine: &Engine,
        refreshes: &mut mpsc::UnboundedReceiver<()>,
        cx: &mut AsyncApp,
    ) {
        // Subscribe before loading, so nothing that happens between is missed.
        let changes = engine.changes();
        let mut changes = cx.update(|cx| runtime::stream(cx, 64, changes));
        let mut outdated = HashSet::from(EVERYTHING);
        loop {
            let load = Loaded::load(engine.clone(), std::mem::take(&mut outdated));
            let loaded = cx.update(|cx| runtime::spawn(cx, load)).await;
            let connected = this.update(cx, |this, cx| this.apply(loaded, cx));
            if !matches!(connected, Ok(true)) {
                return;
            }
            let mut pause = cx.background_executor().timer(REFRESH).fuse();
            futures::select! {
                change = changes.next() => {
                    let Some(Ok(change)) = change else {
                        return;
                    };
                    outdated.insert(change);
                    cx.background_executor().timer(SETTLE).await;
                }
                _ = refreshes.next() => outdated.extend(EVERYTHING),
                () = pause => outdated.extend(EVERYTHING),
            }
            // Everything that arrived meanwhile is covered by the next load.
            while let Ok(change) = changes.try_recv() {
                let Ok(change) = change else {
                    return;
                };
                outdated.insert(change);
            }
            while refreshes.try_recv().is_ok() {
                outdated.extend(EVERYTHING);
            }
            // Unnamed volumes come and go with containers, and not every
            // engine says so.
            if outdated.contains(&Change::Containers) {
                outdated.insert(Change::Volumes);
            }
        }
    }

    /// Takes in what was loaded. Returns whether the engine still answers.
    fn apply(&mut self, loaded: Loaded, cx: &mut Context<Self>) -> bool {
        let mut changed = !self.loaded;
        let mut problem = None;
        let mut connected = true;
        // Whatever failed keeps its last state.
        let mut check = |error: Error| {
            connected &= !matches!(error, Error::Connection(_));
            problem = Some(SharedString::from(error.to_string()));
        };
        let lists = &mut self.lists;
        replace(
            &mut lists.containers,
            loaded.containers,
            &mut changed,
            &mut check,
        );
        replace(&mut lists.images, loaded.images, &mut changed, &mut check);
        replace(&mut lists.volumes, loaded.volumes, &mut changed, &mut check);
        replace(
            &mut lists.networks,
            loaded.networks,
            &mut changed,
            &mut check,
        );
        replace(&mut lists.pods, loaded.pods, &mut changed, &mut check);
        if !connected {
            return false;
        }
        self.loaded = true;
        if changed || self.problem != problem {
            self.problem = problem;
            cx.notify();
        }
        true
    }

    /// Loads everything again soon, without waiting for the engine's word.
    pub(super) fn refresh(&self) {
        // Fails only without an engine, when there's nothing to load.
        let _ = self.refresh.unbounded_send(());
    }

    pub fn run_action(
        &mut self,
        container: &Container,
        action: ContainerAction,
        cx: &mut Context<Self>,
    ) {
        let title = format!(
            "Couldn't {} {}",
            action.label().to_lowercase(),
            container.name
        );
        let id = container.id.clone();
        self.work(vec![container.id.clone()], cx, move |engine| async move {
            let result = engine.run_action(&id, action).await;
            result.map_err(|error| (title, error.to_string()))
        });
    }

    /// Does the same to several containers at once.
    pub fn run_on_all(
        &mut self,
        containers: &[Container],
        action: ContainerAction,
        cx: &mut Context<Self>,
    ) {
        let containers: Vec<_> = containers
            .iter()
            .filter(|container| action.applies_to(container.state))
            .map(|container| (container.id.clone(), container.name.clone()))
            .collect();
        let keys = containers.iter().map(|(id, _)| id.clone()).collect();
        self.work(keys, cx, move |engine| async move {
            let results = containers.iter().map(|(id, name)| {
                let engine = &engine;
                async move {
                    let result = engine.run_action(id, action).await;
                    result.map_err(|error| format!("{name}: {error}"))
                }
            });
            let results = futures::future::join_all(results).await;
            let failures: Vec<_> = results.into_iter().filter_map(Result::err).collect();
            if failures.is_empty() {
                return Ok(());
            }
            let verb = action.label().to_lowercase();
            Err((format!("Couldn't {verb} everything"), failures.join("\n")))
        });
    }

    pub fn run_pod_action(&mut self, pod: &Pod, action: ContainerAction, cx: &mut Context<Self>) {
        let title = format!("Couldn't {} {}", action.label().to_lowercase(), pod.name);
        let id = pod.id.clone();
        self.work(vec![id.clone()], cx, move |engine| async move {
            let result = engine.run_pod_action(&id, action).await;
            result.map_err(|error| (title, error.to_string()))
        });
    }

    pub fn remove_pod(&mut self, pod: &Pod, cx: &mut Context<Self>) {
        let title = format!("Couldn't remove {}", pod.name);
        let id = pod.id.clone();
        self.work(vec![id.clone()], cx, move |engine| async move {
            let result = engine.remove_pod(&id).await;
            result.map_err(|error| (title, error.to_string()))
        });
    }

    pub fn show(&mut self, place: Place, cx: &mut Context<Self>) {
        cx.emit(Notice::Show(place));
        cx.notify();
    }

    pub fn open_terminal(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        cx.emit(Notice::Terminal(folder));
    }

    /// Whether the list of containers was last grouped.
    pub fn groups_containers(&self) -> bool {
        self.state_file.load().containers.is_grouped
    }

    pub fn set_groups_containers(&self, is_grouped: bool) {
        let change = |state: &mut State| state.containers.is_grouped = is_grouped;
        // It's only lost for the next run.
        let _ = self.state_file.change(change);
    }

    /// What the list of images was last grouped by.
    pub fn image_grouping(&self) -> Option<ImageGrouping> {
        self.state_file.load().images.grouping
    }

    pub fn set_image_grouping(&self, grouping: Option<ImageGrouping>) {
        let _ = self
            .state_file
            .change(|state| state.images.grouping = grouping);
    }

    /// Keeps the projects that stay listed for the next time.
    pub(super) fn save_projects(&self) {
        let Some(engine) = self.current() else {
            return;
        };
        let address = engine.endpoint().to_string();
        // At worst they have to be opened again.
        let _ = self
            .state_file
            .change(|state| state.set_projects_of(&address, &self.opened));
    }

    /// Tells everyone about a container that was just created. Shows it only
    /// if the user is still waiting for it.
    pub fn report_created(&mut self, created: Created, is_awaited: bool, cx: &mut Context<Self>) {
        if !created.warnings.is_empty() {
            cx.emit(Notice::Warning {
                title: "Created, but not quite as asked".into(),
                message: created.warnings.join("\n").into(),
            });
        }
        cx.emit(if is_awaited {
            Notice::Show(Place::Container {
                id: created.id,
                tab: None,
            })
        } else {
            Notice::Done("Created the container".into())
        });
        self.refresh();
    }

    pub fn remove_container(
        &mut self,
        container: &Container,
        with_volumes: bool,
        cx: &mut Context<Self>,
    ) {
        let title = format!("Couldn't remove {}", container.name);
        let id = container.id.clone();
        self.work(vec![container.id.clone()], cx, move |engine| async move {
            let result = engine.remove_container(&id, with_volumes).await;
            result.map_err(|error| (title, error.to_string()))
        });
    }

    /// Removes things by their names, one after the other. One that fails
    /// doesn't hold up the rest.
    pub fn remove(&mut self, things: Vec<(String, Target)>, cx: &mut Context<Self>) {
        let keys = things.iter().map(|(_, target)| key(target)).collect();
        self.work(keys, cx, move |engine| async move {
            let count = things.len();
            let mut failures = Vec::new();
            for (name, target) in things {
                if let Err(error) = engine.remove(&target).await {
                    failures.push((name, error.to_string()));
                }
            }
            match failures.as_slice() {
                [] => Ok(()),
                [(name, message)] => Err((format!("Couldn't remove {name}"), message.clone())),
                _ => Err((
                    format!("Couldn't remove {} of {count}", failures.len()),
                    failures
                        .iter()
                        .map(|(name, message)| format!("{name}: {message}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                )),
            }
        });
    }

    /// Changes things that aren't being changed already, and reports a
    /// failure, given as a title and a message.
    fn work<F>(&mut self, keys: Vec<String>, cx: &mut Context<Self>, work: impl FnOnce(Engine) -> F)
    where
        F: Future<Output = Result<(), (String, String)>> + Send + 'static,
    {
        let Some(engine) = self.engine().cloned() else {
            return;
        };
        if keys.iter().any(|key| self.busy.contains(key)) {
            return;
        }
        self.busy.extend(keys.iter().cloned());
        cx.notify();
        let work = runtime::spawn(cx, work(engine));
        // Detached, so it goes on when the user switches to another engine.
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                for key in keys {
                    this.busy.remove(&key);
                }
                if let Err((title, message)) = result {
                    cx.emit(Notice::Failed {
                        title: title.into(),
                        message: message.into(),
                    });
                }
                this.refresh();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Downloads an image.
    pub fn pull(&mut self, reference: &str, cx: &mut Context<Self>) {
        if let Some(engine) = self.engine().cloned() {
            self.start_pull(&engine, reference, None, cx);
        }
    }

    /// Downloads an image that's needed for something else, which then tells
    /// the user how it went. It's listed as any other. Returns its ID, and the
    /// result, which never comes if the download is stopped.
    pub fn pull_for(
        &mut self,
        engine: &Engine,
        reference: &str,
        cx: &mut Context<Self>,
    ) -> (usize, oneshot::Receiver<tomis_engine::Result<()>>) {
        let (sender, pulled) = oneshot::channel();
        let id = self.start_pull(engine, reference, Some(sender), cx);
        (id, pulled)
    }

    fn start_pull(
        &mut self,
        engine: &Engine,
        reference: &str,
        waiting: Option<oneshot::Sender<tomis_engine::Result<()>>>,
        cx: &mut Context<Self>,
    ) -> usize {
        let mut progress = runtime::stream(cx, 64, engine.pull(reference));
        self.pulls_started += 1;
        let id = self.pulls_started;
        let work = cx.spawn(async move |this, cx| {
            let mut result = Ok(());
            while let Some(mut step) = progress.next().await {
                // Only the latest state matters.
                while step.is_ok()
                    && let Ok(newer) = progress.try_recv()
                {
                    step = newer;
                }
                match step {
                    Ok(step) => {
                        let updated = this.update(cx, |this, cx| {
                            if let Some(pull) = this.pulls.iter_mut().find(|pull| pull.id == id) {
                                pull.progress = step;
                                cx.notify();
                            }
                        });
                        if updated.is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
            this.update(cx, |this, cx| {
                let Some(index) = this.pulls.iter().position(|pull| pull.id == id) else {
                    return;
                };
                match (waiting, result) {
                    (Some(waiting), result) => {
                        this.pulls.remove(index);
                        // Fails if it isn't needed any more.
                        let _ = waiting.send(result);
                    }
                    (None, Ok(())) => {
                        let pull = this.pulls.remove(index);
                        cx.emit(Notice::Done(format!("Pulled {}", pull.reference).into()));
                    }
                    // Stays, so the user can read it and try again.
                    (None, Err(error)) => {
                        this.pulls[index].error = Some(error.to_string().into());
                    }
                }
                this.refresh();
                cx.notify();
            })
            .ok();
        });
        self.pulls.push(Pull {
            id,
            reference: reference.to_owned().into(),
            progress: PullProgress::default(),
            error: None,
            _work: work,
        });
        cx.notify();
        id
    }

    /// Stops a download, or clears one that failed.
    pub fn end_pull(&mut self, id: usize, cx: &mut Context<Self>) {
        self.pulls.retain(|pull| pull.id != id);
        cx.notify();
    }

    pub fn pulls(&self) -> &[Pull] {
        &self.pulls
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// The engine in use, if it can take requests.
    pub fn engine(&self) -> Option<&Engine> {
        match &self.connection {
            Connection::Connected(engine) => Some(engine),
            _ => None,
        }
    }

    /// The engine in use, even while it doesn't answer.
    pub fn current(&self) -> Option<&Engine> {
        match &self.connection {
            Connection::Connected(engine) | Connection::Lost(engine) => Some(engine),
            Connection::Searching | Connection::Unavailable(_) => None,
        }
    }

    /// What the last search found, in order of preference.
    pub fn probes(&self) -> &[Probe] {
        &self.probes
    }

    pub fn is_searching(&self) -> bool {
        self.searching
    }

    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    pub fn containers(&self) -> &[Container] {
        &self.lists.containers
    }

    pub fn images(&self) -> &[Image] {
        &self.lists.images
    }

    pub fn volumes(&self) -> &[Volume] {
        &self.lists.volumes
    }

    pub fn networks(&self) -> &[Network] {
        &self.lists.networks
    }

    pub fn pods(&self) -> &[Pod] {
        &self.lists.pods
    }

    pub fn container(&self, id: &str) -> Option<&Container> {
        self.containers()
            .iter()
            .find(|container| container.id == id)
    }

    /// Whether the lists have arrived, so an empty one means there are none.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Whether something can be changed now.
    pub fn is_ready(&self, key: &str) -> bool {
        self.engine().is_some() && !self.is_busy(key)
    }

    /// Whether something is being changed right now.
    pub fn is_busy(&self, key: &str) -> bool {
        self.busy.contains(key)
    }
}

/// Tells apart things of different kinds with the same name.
pub fn key(target: &Target) -> String {
    format!("{target:?}")
}

fn replace<T: PartialEq>(
    list: &mut Vec<T>,
    loaded: Option<tomis_engine::Result<Vec<T>>>,
    changed: &mut bool,
    failed: &mut impl FnMut(Error),
) {
    match loaded {
        Some(Ok(new)) if *list != new => {
            *list = new;
            *changed = true;
        }
        Some(Err(error)) => failed(error),
        _ => {}
    }
}
