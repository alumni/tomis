//! Follows the download of an image.

use bollard::models::CreateImageInfo;

use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub id: String,
    /// The engine's wording, such as "Downloading".
    pub status: String,
    /// Bytes done and in total, while the engine reports them.
    pub progress: Option<(u64, u64)>,
}

impl Layer {
    pub fn is_done(&self) -> bool {
        matches!(self.status.as_str(), "Pull complete" | "Already exists")
    }

    /// How much is done, from 0 to 1.
    pub fn fraction(&self) -> f32 {
        // Unpacking comes after the download and reports bytes of its own.
        let (from, to) = match self.status.as_str() {
            "Downloading" => (0., 0.8),
            "Verifying Checksum" | "Download complete" => return 0.8,
            "Extracting" => (0.8, 1.),
            _ if self.is_done() => return 1.,
            _ => return 0.,
        };
        let part = match self.progress {
            Some((done, total)) if total > 0 => (done as f32 / total as f32).min(1.),
            _ => 0.,
        };
        from + (to - from) * part
    }
}

/// Everything known so far about one pull.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PullProgress {
    pub layers: Vec<Layer>,
    /// The latest message about the image as a whole.
    pub message: String,
}

impl PullProgress {
    /// Takes in the next message from the engine.
    pub(crate) fn update(&mut self, info: CreateImageInfo) -> Result<()> {
        if let Some(message) = info.error_detail.and_then(|error| error.message) {
            return Err(Error::Engine {
                status: 500,
                message,
            });
        }
        let status = info.status.unwrap_or_default();
        // The first message carries the tag where others carry a layer.
        let about_image = status.starts_with("Pulling from") || status.starts_with("Digest:");
        let Some(id) = info.id.filter(|id| !id.is_empty() && !about_image) else {
            if !status.is_empty() {
                self.message = status;
            }
            return Ok(());
        };
        let progress = info.progress_detail.and_then(|detail| {
            let done = u64::try_from(detail.current?).ok()?;
            let total = u64::try_from(detail.total?).ok()?;
            Some((done, total))
        });
        match self.layers.iter_mut().find(|layer| layer.id == id) {
            Some(layer) => {
                layer.status = status;
                layer.progress = progress;
            }
            None => self.layers.push(Layer {
                id,
                status,
                progress,
            }),
        }
        Ok(())
    }

    pub fn layers_done(&self) -> usize {
        self.layers.iter().filter(|layer| layer.is_done()).count()
    }

    /// How much is done, from 0 to 1. Every layer counts the same, because
    /// their sizes become known only one by one.
    pub fn fraction(&self) -> f32 {
        if self.layers.is_empty() {
            return 0.;
        }
        let sum: f32 = self.layers.iter().map(Layer::fraction).sum();
        sum / self.layers.len() as f32
    }
}

/// Adds the tag that's meant when there is none. Without it, Docker would
/// download every version there is.
pub fn with_tag(reference: &str) -> String {
    let name = reference.rsplit('/').next().unwrap_or(reference);
    if name.contains(':') || name.contains('@') {
        reference.to_owned()
    } else {
        format!("{reference}:latest")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(messages: &[&str]) -> Result<PullProgress> {
        let mut progress = PullProgress::default();
        for message in messages {
            progress.update(serde_json::from_str(message).expect("valid message"))?;
        }
        Ok(progress)
    }

    #[test]
    fn layers_are_followed_one_by_one() {
        let progress = after(&[
            r#"{"status":"Pulling from library/alpine","id":"3"}"#,
            r#"{"status":"Already exists","id":"aaa"}"#,
            r#"{"status":"Downloading","id":"bbb","progressDetail":{"current":50,"total":100}}"#,
        ])
        .expect("no errors");
        assert_eq!(progress.message, "Pulling from library/alpine");
        assert_eq!(progress.layers.len(), 2);
        assert_eq!(progress.layers_done(), 1);
        assert_eq!(progress.layers[1].progress, Some((50, 100)));
        assert!((progress.fraction() - 0.7).abs() < 0.001);
    }

    #[test]
    fn an_error_in_the_stream_ends_the_pull() {
        let result = after(&[
            r#"{"status":"Pulling from library/alpine","id":"3"}"#,
            r#"{"errorDetail":{"message":"manifest unknown"}}"#,
        ]);
        assert!(
            matches!(result, Err(Error::Engine { message, .. }) if message == "manifest unknown")
        );
    }

    #[test]
    fn the_latest_version_is_meant_without_a_tag() {
        assert_eq!(with_tag("alpine"), "alpine:latest");
        assert_eq!(with_tag("alpine:3"), "alpine:3");
        assert_eq!(with_tag("localhost:5000/app"), "localhost:5000/app:latest");
        assert_eq!(with_tag("app@sha256:ff"), "app@sha256:ff");
    }
}
