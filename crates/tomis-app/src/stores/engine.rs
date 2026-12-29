use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use futures::future::{Either, select};
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::{AsyncApp, Context, EventEmitter, SharedString, Task, WeakEntity};
use tomis_engine::model::Container;
use tomis_engine::{
    Advice, ContainerAction, Engine, Environment, Probe, ProbeFailure, advice, discover,
};

use crate::runtime;

/// Starting one container causes a burst of events; refresh once per burst.
const SETTLE: Duration = Duration::from_millis(150);
/// Keeps wording such as "Up 3 minutes" true when nothing happens.
const REFRESH: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(3);

pub enum Connection {
    Searching,
    Connected(Engine),
    /// It stopped answering. Tomis keeps trying until it's back or the user
    /// picks another.
    Lost(Engine),
    /// Nothing works; this is what might help.
    Unavailable(Vec<Advice>),
}

/// Something the user asked for that didn't work.
pub struct Failure {
    pub title: SharedString,
    pub message: SharedString,
}

/// The engines on this machine, and what's on the one in use.
pub struct EngineStore {
    environment: Environment,
    probes: Vec<Probe>,
    searching: bool,
    connection: Connection,
    containers: Vec<Container>,
    loaded: bool,
    /// Containers with an action under way, by id.
    busy: HashSet<String>,
    _search: Task<()>,
    _sync: Task<()>,
}

impl EventEmitter<Failure> for EngineStore {}

impl EngineStore {
    pub fn new(environment: Environment, cx: &mut Context<Self>) -> Self {
        let mut store = Self {
            environment,
            probes: Vec::new(),
            searching: false,
            connection: Connection::Searching,
            containers: Vec::new(),
            loaded: false,
            busy: HashSet::new(),
            _search: Task::ready(()),
            _sync: Task::ready(()),
        };
        store.search(cx);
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
        self.containers.clear();
        self.loaded = false;
        self.busy.clear();
        cx.notify();
        self._sync = cx.spawn(async move |this, cx| {
            let endpoint = engine.endpoint().clone();
            let mut current = Some(engine);
            loop {
                if let Some(engine) = current.take() {
                    Self::follow(&this, &engine, cx).await;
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

    /// Keeps the list current until the connection is lost.
    async fn follow(this: &WeakEntity<Self>, engine: &Engine, cx: &mut AsyncApp) {
        // Subscribe before loading, so nothing that happens between is missed.
        let changes = engine.container_changes();
        let mut changes = cx.update(|cx| runtime::stream(cx, 64, changes));
        loop {
            let load = engine.clone();
            let load = cx.update(|cx| runtime::spawn(cx, async move { load.containers().await }));
            let Ok(containers) = load.await else {
                return;
            };
            let updated = this.update(cx, |this, cx| {
                if !this.loaded || this.containers != containers {
                    this.containers = containers;
                    this.loaded = true;
                    cx.notify();
                }
            });
            if updated.is_err() {
                return;
            }
            let pause = cx.background_executor().timer(REFRESH);
            match select(changes.next(), pause.boxed()).await {
                Either::Left((Some(Ok(())), _)) => {
                    cx.background_executor().timer(SETTLE).await;
                }
                Either::Left(_) => return,
                Either::Right(_) => {}
            }
            // Everything that arrived meanwhile is covered by the next load.
            while let Ok(change) = changes.try_recv() {
                if change.is_err() {
                    return;
                }
            }
        }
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
        self.work(container, title, cx, move |engine, id| async move {
            engine.run_action(&id, action).await
        });
    }

    pub fn remove(&mut self, container: &Container, with_volumes: bool, cx: &mut Context<Self>) {
        let title = format!("Couldn't remove {}", container.name);
        self.work(container, title, cx, move |engine, id| async move {
            engine.remove_container(&id, with_volumes).await
        });
    }

    /// Does something to a container that isn't busy, and reports a failure.
    /// The list then changes by itself, through the engine's events.
    fn work<F>(
        &mut self,
        container: &Container,
        title: String,
        cx: &mut Context<Self>,
        work: impl FnOnce(Engine, String) -> F,
    ) where
        F: Future<Output = tomis_engine::Result<()>> + Send + 'static,
    {
        let Some(engine) = self.engine().cloned() else {
            return;
        };
        let id = container.id.clone();
        if !self.busy.insert(id.clone()) {
            return;
        }
        cx.notify();
        let work = runtime::spawn(cx, work(engine, id.clone()));
        // Detached, so it goes on when the user switches to another engine.
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                this.busy.remove(&id);
                if let Err(error) = result {
                    cx.emit(Failure {
                        title: title.into(),
                        message: error.to_string().into(),
                    });
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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

    pub fn containers(&self) -> &[Container] {
        &self.containers
    }

    pub fn container(&self, id: &str) -> Option<&Container> {
        self.containers.iter().find(|container| container.id == id)
    }

    /// Whether the list has arrived, so an empty one means there are none.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Whether the container can take an action now.
    pub fn is_ready(&self, id: &str) -> bool {
        self.engine().is_some() && !self.busy.contains(id)
    }
}
