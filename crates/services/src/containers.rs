use std::sync::Arc;

use domain::{
    ContainerAction, ContainerDetail, ContainerSummary, DockerRepository, LogStream, Result,
};

#[derive(Clone)]
pub struct ContainerService {
    repo: Arc<dyn DockerRepository>,
}

impl ContainerService {
    pub fn new(repo: Arc<dyn DockerRepository>) -> Self {
        Self { repo }
    }

    /// Sorted by name.
    pub async fn list(&self) -> Result<Vec<ContainerSummary>> {
        let mut containers = self.repo.list_containers().await?;
        containers.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(containers)
    }

    pub async fn act(&self, id: &str, action: ContainerAction) -> Result<()> {
        self.repo.container_action(id, action).await
    }

    pub async fn inspect(&self, id: &str) -> Result<ContainerDetail> {
        self.repo.inspect_container(id).await
    }

    pub fn logs(&self, id: &str, tail: usize) -> LogStream {
        self.repo.logs(id, tail)
    }
}
