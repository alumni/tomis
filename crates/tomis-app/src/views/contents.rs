//! The files of an image, a container or a volume. An image has two tabs that
//! show them in different ways.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, ElementId, Entity, SharedString, Task, div};
use tomis_engine::{Engine, ImageFiles};

use super::file_tree::FileTree;
use crate::{format, runtime};

/// How often it says how much was read.
const PROGRESS: Duration = Duration::from_millis(250);

/// The engine only tells which files there are by handing over all of them, so
/// that waits until someone wants to know.
enum State {
    Unread,
    Reading {
        read: Arc<AtomicU64>,
        /// Dropping them stops it.
        _tasks: [Task<()>; 2],
    },
    Failed(SharedString),
    Read(Files),
}

pub struct Files {
    /// What each step of an image changed, and `None` for those that can't.
    pub steps: Vec<Option<FileTree>>,
    /// What's there now.
    pub all: FileTree,
}

/// What has files.
#[derive(Clone, Debug)]
pub enum Owner {
    Image(String),
    /// By id.
    Container(String),
    Volume(String),
}

impl Owner {
    fn word(&self) -> &'static str {
        match self {
            Self::Image(_) => "image",
            Self::Container(_) => "container",
            Self::Volume(_) => "volume",
        }
    }

    async fn files(&self, engine: &Engine, read: &AtomicU64) -> tomis_engine::Result<Files> {
        let (steps, all) = match self {
            Self::Image(name) => {
                let ImageFiles { steps, all } = engine.image_files(name, read).await?;
                (steps, all)
            }
            Self::Container(id) => (Vec::new(), engine.container_files(id, read).await?),
            Self::Volume(name) => (Vec::new(), engine.volume_files(name, read).await?),
        };
        let steps = steps.into_iter().map(|step| step.map(FileTree::of_changes));
        Ok(Files {
            steps: steps.collect(),
            all: FileTree::of_files(all),
        })
    }
}

pub struct Contents {
    engine: Option<Engine>,
    owner: Owner,
    state: State,
}

impl Contents {
    pub fn new(engine: Option<Engine>, owner: Owner) -> Self {
        Self {
            engine,
            owner,
            state: State::Unread,
        }
    }

    pub fn owner(&self) -> &Owner {
        &self.owner
    }

    pub fn files(&self) -> Option<&Files> {
        match &self.state {
            State::Read(files) => Some(files),
            _ => None,
        }
    }

    pub fn read(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let owner = self.owner.clone();
        let read = Arc::new(AtomicU64::new(0));
        let counter = read.clone();
        let reading = runtime::spawn(cx, async move { owner.files(&engine, &counter).await });
        let finish = cx.spawn(async move |this, cx| {
            let result = reading.await;
            this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(files) => State::Read(files),
                    Err(error) => State::Failed(error.to_string().into()),
                };
                cx.notify();
            })
            .ok();
        });
        let progress = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        self.state = State::Reading {
            read,
            _tasks: [finish, progress],
        };
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.state = State::Unread;
        cx.notify();
    }
}

/// Offers to read the files, and says how that's going.
pub fn offer(contents: &Entity<Contents>, id: impl Into<ElementId>, cx: &App) -> Div {
    let row = h_flex().px_4().py_1().gap_3();
    let muted = cx.theme().muted_foreground;
    let button = |label: &'static str, act: fn(&mut Contents, &mut Context<Contents>)| {
        let contents = contents.clone();
        Button::new(id)
            .label(label)
            .small()
            .on_click(move |_, _, cx| contents.update(cx, act))
    };
    let word = contents.read(cx).owner.word();
    let limit = match contents.read(cx).owner {
        Owner::Container(_) => " without its volumes",
        _ => "",
    };
    match &contents.read(cx).state {
        State::Unread => {
            row.child(button("Show files", Contents::read))
                .child(div().text_color(muted).child(format!(
                    "This reads the whole {word}{limit}, which can take a while."
                )))
        }
        State::Reading { read, .. } => {
            let read = format::size(read.load(Ordering::Relaxed));
            row.child(button("Stop", Contents::stop))
                .child(Spinner::new().small())
                .child(
                    div()
                        .text_color(muted)
                        .child(format!("Reading the {word}, {read} so far…")),
                )
        }
        State::Failed(problem) => row.child(button("Try again", Contents::read)).child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(cx.theme().danger)
                .child(problem.clone()),
        ),
        State::Read(_) => row,
    }
}
