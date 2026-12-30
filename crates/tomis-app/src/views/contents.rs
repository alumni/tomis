//! The files of an image, which two tabs show in different ways.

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

/// How often it says how much of the image was read.
const PROGRESS: Duration = Duration::from_millis(250);

/// The engine only tells which files there are by handing over the whole
/// image, so that waits until someone wants to know.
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
    /// What each step changed, and `None` for those that can't.
    pub steps: Vec<Option<FileTree>>,
    /// What a container finds.
    pub all: FileTree,
}

pub struct Contents {
    engine: Option<Engine>,
    image: String,
    state: State,
}

impl Contents {
    pub fn new(engine: Option<Engine>, image: String) -> Self {
        Self {
            engine,
            image,
            state: State::Unread,
        }
    }

    pub fn files(&self) -> Option<&Files> {
        match &self.state {
            State::Read(files) => Some(files),
            _ => None,
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let image = self.image.clone();
        let read = Arc::new(AtomicU64::new(0));
        let counter = read.clone();
        let reading = runtime::spawn(cx, async move {
            let ImageFiles { steps, all } = engine.image_files(&image, &counter).await?;
            let steps = steps.into_iter().map(|step| step.map(FileTree::of_changes));
            Ok::<_, tomis_engine::Error>(Files {
                steps: steps.collect(),
                all: FileTree::of_files(all),
            })
        });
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
    match &contents.read(cx).state {
        State::Unread => row.child(button("Show files", Contents::read)).child(
            div()
                .text_color(muted)
                .child("This reads the whole image, which can take a while."),
        ),
        State::Reading { read, .. } => {
            let read = format::size(read.load(Ordering::Relaxed));
            row.child(button("Stop", Contents::stop))
                .child(Spinner::new().small())
                .child(
                    div()
                        .text_color(muted)
                        .child(format!("Reading the image, {read} so far…")),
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
