use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::{Context, SharedString, Task};
use tomis_engine::model::Container;
use tomis_engine::{Engine, Environment, discover};

use crate::runtime;

/// Starting one container causes a burst of events; refresh once per burst.
const SETTLE: Duration = Duration::from_millis(150);
const RETRY: Duration = Duration::from_secs(3);

pub enum Connection {
    Connecting,
    Connected(Engine),
    /// No engine works. One line per engine that was found but failed.
    Unavailable(Vec<SharedString>),
}

pub struct EngineStore {
    connection: Connection,
    containers: Vec<Container>,
    error: Option<SharedString>,
    _sync: Task<()>,
}

impl EngineStore {
    pub fn new(environment: Environment, cx: &mut Context<Self>) -> Self {
        Self {
            connection: Connection::Connecting,
            containers: Vec::new(),
            error: None,
            _sync: cx.spawn(async move |this, cx| {
                loop {
                    let search = environment.clone();
                    let Ok(search) = this.update(cx, |_, cx| {
                        runtime::spawn(cx, async move { discover(&search).await })
                    }) else {
                        return;
                    };
                    let mut failures = Vec::new();
                    let mut found = None;
                    for probe in search.await {
                        match probe.result {
                            Ok(engine) => {
                                found = Some(engine);
                                break;
                            }
                            Err(failure) => failures
                                .push(format!("{}: {}", probe.endpoint, failure.label()).into()),
                        }
                    }
                    let connection = match &found {
                        Some(engine) => Connection::Connected(engine.clone()),
                        None => Connection::Unavailable(failures),
                    };
                    let updated = this.update(cx, |this, cx| {
                        this.connection = connection;
                        cx.notify();
                    });
                    if updated.is_err() {
                        return;
                    }
                    if let Some(engine) = found {
                        Self::follow(&this, engine, cx).await;
                    }
                    cx.background_executor().timer(RETRY).await;
                }
            }),
        }
    }

    /// Keeps the list current until the connection is lost.
    async fn follow(
        this: &gpui_kit::WeakEntity<Self>,
        engine: Engine,
        cx: &mut gpui_kit::AsyncApp,
    ) {
        // Subscribe before loading, so nothing that happens between is missed.
        let changes = engine.container_changes();
        let Ok(mut changes) = this.update(cx, |_, cx| runtime::stream(cx, 64, changes)) else {
            return;
        };
        loop {
            let load = engine.clone();
            let Ok(load) = this.update(cx, |_, cx| {
                runtime::spawn(cx, async move { load.containers().await })
            }) else {
                return;
            };
            let loaded = load.await;
            let failed = loaded.is_err();
            let updated = this.update(cx, |this, cx| {
                match loaded {
                    Ok(containers) => {
                        this.containers = containers;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
            if updated.is_err() || failed {
                return;
            }
            if !matches!(changes.next().await, Some(Ok(()))) {
                return;
            }
            cx.background_executor().timer(SETTLE).await;
            // Everything that arrived meanwhile is covered by the next load.
            while let Ok(change) = changes.try_recv() {
                if change.is_err() {
                    return;
                }
            }
        }
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn engine(&self) -> Option<&Engine> {
        match &self.connection {
            Connection::Connected(engine) => Some(engine),
            _ => None,
        }
    }

    pub fn containers(&self) -> &[Container] {
        &self.containers
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }
}
