//! Looks into volumes. Engines only do that through a container, so this makes
//! one that never starts, from an image with nothing in it. That way it doesn't
//! need any of the user's images, and the volume stays as it is.

use std::sync::atomic::AtomicU64;

use bollard::Docker;
use bollard::models::{ContainerCreateBody, HostConfig};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, CreateImageOptionsBuilder, DownloadFromContainerOptionsBuilder,
    RemoveContainerOptionsBuilder, RemoveImageOptions,
};
use futures::TryStreamExt as _;
use tokio::runtime::Handle;

use crate::client::{EXPORT_TIMEOUT, Engine, unpack};
use crate::files::{self, StoredFile};
use crate::{Error, Result};

/// Where the container has the volume.
const FOLDER: &str = "/tomis-volume";
/// The end of an archive, with nothing before it.
const EMPTY_ARCHIVE: [u8; 1024] = [0; 1024];

impl Engine {
    /// The files in a volume. The engine has to send all their contents for
    /// this. `read` counts the bytes so far. Dropping the future stops it.
    pub async fn volume_files(&self, volume: &str, read: &AtomicU64) -> Result<Vec<StoredFile>> {
        let docker = self.docker().clone().with_timeout(EXPORT_TIMEOUT);
        // A task of its own always finishes, so nothing it makes is forgotten.
        let reader = tokio::spawn(Reader::new(docker.clone(), volume.to_owned()));
        let reader = reader.await.map_err(std::io::Error::other)??;
        let options = DownloadFromContainerOptionsBuilder::default()
            .path(FOLDER)
            .build();
        let archive = docker.download_from_container(&reader.name, Some(options));
        unpack(archive, read, files::read_folder).await
    }
}

/// A container with the volume, which goes away with this.
struct Reader {
    docker: Docker,
    runtime: Handle,
    image: String,
    name: String,
}

impl Reader {
    async fn new(docker: Docker, volume: String) -> Result<Self> {
        // The container would bring back a volume that's gone.
        docker.inspect_volume(&volume).await?;
        let options = CreateImageOptionsBuilder::default().from_src("-").build();
        let content = bollard::body_full(EMPTY_ARCHIVE.to_vec().into());
        let answers: Vec<_> = docker
            .create_image(Some(options), Some(content), None)
            .try_collect()
            .await?;
        let image = answers.into_iter().rev().find_map(|answer| answer.status);
        let image = image
            .ok_or_else(|| Error::Connection("The engine didn't make an empty image.".into()))?;
        let id = image.trim_start_matches("sha256:");
        let reader = Self {
            name: format!("tomis-reader-{}", id.get(..12).unwrap_or(id)),
            image,
            docker,
            runtime: Handle::current(),
        };
        let options = CreateContainerOptionsBuilder::default()
            .name(&reader.name)
            .build();
        let container = ContainerCreateBody {
            image: Some(reader.image.clone()),
            // It has to have one, even if it never runs.
            cmd: Some(vec!["none".to_owned()]),
            host_config: Some(HostConfig {
                binds: Some(vec![format!("{volume}:{FOLDER}:ro")]),
                network_mode: Some("none".to_owned()),
                ..Default::default()
            }),
            ..Default::default()
        };
        reader
            .docker
            .create_container(Some(options), container)
            .await?;
        Ok(reader)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let docker = self.docker.clone();
        let (name, image) = (self.name.clone(), self.image.clone());
        self.runtime.spawn(async move {
            // Without `v`, which could take the volume along. There's nobody
            // left to tell if it fails.
            let options = RemoveContainerOptionsBuilder::default().force(true).build();
            docker.remove_container(&name, Some(options)).await.ok();
            docker
                .remove_image(&image, None::<RemoveImageOptions>, None)
                .await
                .ok();
        });
    }
}
