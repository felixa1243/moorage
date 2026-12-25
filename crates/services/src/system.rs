use std::sync::Arc;

use domain::{DiskUsage, DockerRepository, ImageSummary, PruneKind, Result, VolumeSummary};

/// `volumes` and `disk_usage` make Docker measure the disk, which is slow: never poll them.
#[derive(Clone)]
pub struct SystemService {
    repo: Arc<dyn DockerRepository>,
}

impl SystemService {
    pub fn new(repo: Arc<dyn DockerRepository>) -> Self {
        Self { repo }
    }

    pub async fn images(&self) -> Result<Vec<ImageSummary>> {
        self.repo.list_images().await
    }

    pub async fn volumes(&self) -> Result<Vec<VolumeSummary>> {
        self.repo.list_volumes().await
    }

    pub async fn disk_usage(&self) -> Result<DiskUsage> {
        self.repo.disk_usage().await
    }

    /// Returns bytes reclaimed.
    pub async fn prune(&self, kind: PruneKind) -> Result<u64> {
        self.repo.prune(kind).await
    }
}
