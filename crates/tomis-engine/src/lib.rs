//! Talks to Docker and Podman. Knows nothing about the UI.

pub mod advice;
pub mod client;
pub mod compose;
pub mod create;
pub mod details;
pub mod discovery;
pub mod files;
pub mod layers;
pub mod libpod;
pub mod logs;
pub mod machine;
pub mod model;
pub mod pods;
mod process;
pub mod pull;
pub mod resources;
pub mod stats;
pub mod volumes;

pub use advice::{Advice, advice};
pub use client::{Change, ContainerAction, Engine, EngineInfo, EngineKind, ExecSession};
pub use details::ContainerDetails;
pub use discovery::{Candidate, Endpoint, Environment, Probe, ProbeFailure, discover};
pub use files::{FileChange, FileChangeKind, ImageFiles, StoredFile};
pub use layers::Layer;
pub use logs::LogLine;
pub use pull::PullProgress;
pub use resources::{Details, Target};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The engine answered with an error. The message is written for people.
    #[error("{message}")]
    Engine { status: u16, message: String },
    #[error("It's still used by {}", .0.join(", "))]
    InUse(Vec<String>),
    #[error("This container has no shell. Its image was made to run a single program.")]
    NoShell,
    #[error("{0}")]
    Connection(String),
    #[error("Couldn't read the files: {0}")]
    Archive(#[from] std::io::Error),
    /// A command line tool failed.
    #[error("{0}")]
    Tool(String),
}

impl From<bollard::errors::Error> for Error {
    fn from(error: bollard::errors::Error) -> Self {
        match error {
            bollard::errors::Error::DockerResponseServerError {
                status_code,
                message,
            } => Self::Engine {
                status: status_code,
                message,
            },
            other => Self::Connection(describe(&other)),
        }
    }
}

/// An error and its causes on one line. HTTP client errors hide the useful
/// part, such as "connection refused", in the cause.
fn describe(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}
