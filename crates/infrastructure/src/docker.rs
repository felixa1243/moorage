use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use bollard::Docker;
use bollard::container::LogOutput;
use bollard::models::{ContainerInspectResponse, ContainerSummaryStateEnum};
use bollard::query_parameters::{
    DataUsageOptionsBuilder, ListContainersOptionsBuilder, LogsOptionsBuilder,
    PruneImagesOptionsBuilder, PruneVolumesOptionsBuilder, RemoveContainerOptionsBuilder,
};
use domain::{
    ContainerAction, ContainerDetail, ContainerStatus, ContainerSummary, DiskUsage,
    DockerConnector, DockerRepository, DomainError, ImageSummary, LogSource, LogStream, Mount,
    Network, PruneKind, Result, VolumeSummary,
};
use futures_util::{StreamExt, stream};
use tokio::sync::OnceCell;

use crate::mapping::{map_error, map_ports, parse_log_lines};

/// Seconds to wait for response headers; prunes of large disks are slow.
const TIMEOUT_SECS: u64 = 120;

pub struct BollardConnector;

impl DockerConnector for BollardConnector {
    fn connect(&self, socket: &Path) -> Result<Arc<dyn DockerRepository>> {
        let socket = socket.to_str().ok_or_else(|| {
            DomainError::VmUnreachable(format!("socket path is not UTF-8: {socket:?}"))
        })?;
        let raw = Docker::connect_with_unix(socket, TIMEOUT_SECS, bollard::API_DEFAULT_VERSION)
            .map_err(map_error)?;
        Ok(Arc::new(DockerClient {
            raw,
            negotiated: OnceCell::new(),
        }))
    }
}

pub struct DockerClient {
    raw: Docker,
    negotiated: OnceCell<Docker>,
}

impl DockerClient {
    /// The client at the daemon's API version, negotiated on first use (normally `ping`).
    async fn api(&self) -> Result<&Docker> {
        self.negotiated
            .get_or_try_init(|| self.raw.clone().negotiate_version())
            .await
            .map_err(map_error)
    }

    async fn containers(&self) -> Result<Vec<bollard::models::ContainerSummary>> {
        let options = ListContainersOptionsBuilder::default().all(true).build();
        let api = self.api().await?;
        api.list_containers(Some(options)).await.map_err(map_error)
    }
}

#[async_trait]
impl DockerRepository for DockerClient {
    async fn ping(&self) -> Result<()> {
        self.api().await?.ping().await.map_err(map_error)?;
        Ok(())
    }

    async fn list_containers(&self) -> Result<Vec<ContainerSummary>> {
        Ok(self.containers().await?.into_iter().map(summary).collect())
    }

    async fn inspect_container(&self, id: &str) -> Result<ContainerDetail> {
        let api = self.api().await?;
        let response = api.inspect_container(id, None).await.map_err(map_error)?;
        Ok(detail(response))
    }

    // Docker answers 304 for "already started/stopped", which bollard treats as success.
    async fn container_action(&self, id: &str, action: ContainerAction) -> Result<()> {
        let api = self.api().await?;
        match action {
            ContainerAction::Start => api.start_container(id, None).await.map(drop),
            ContainerAction::Stop => api.stop_container(id, None).await.map(drop),
            ContainerAction::Restart => api.restart_container(id, None).await,
            ContainerAction::Pause => api.pause_container(id).await,
            ContainerAction::Unpause => api.unpause_container(id).await,
            ContainerAction::Remove { force } => {
                let options = RemoveContainerOptionsBuilder::default()
                    .force(force)
                    .build();
                api.remove_container(id, Some(options)).await
            }
        }
        .map_err(map_error)
    }

    fn logs(&self, id: &str, tail: usize) -> LogStream {
        let options = LogsOptionsBuilder::default()
            .follow(true)
            .stdout(true)
            .stderr(true)
            .timestamps(true)
            .tail(&tail.to_string())
            .build();
        // Sync, so no negotiating here; the container list that supplied `id` already did.
        let api = self.negotiated.get().unwrap_or(&self.raw);
        Box::pin(api.logs(id, Some(options)).flat_map(|chunk| {
            stream::iter(match chunk {
                Ok(output) => {
                    let (source, bytes) = match output {
                        LogOutput::StdErr { message } => (LogSource::Stderr, message),
                        LogOutput::StdOut { message }
                        | LogOutput::StdIn { message }
                        | LogOutput::Console { message } => (LogSource::Stdout, message),
                    };
                    let lines = parse_log_lines(source, &bytes);
                    lines.into_iter().map(Ok).collect()
                }
                Err(error) => vec![Err(map_error(error))],
            })
        }))
    }

    async fn list_images(&self) -> Result<Vec<ImageSummary>> {
        let api = self.api().await?;
        let images = api.list_images(None::<bollard::query_parameters::ListImagesOptions>);
        let images = images.await.map_err(map_error)?;
        Ok(images
            .into_iter()
            .map(|image| {
                let mut tags = image.repo_tags;
                tags.retain(|tag| tag != "<none>:<none>");
                ImageSummary {
                    id: image.id,
                    dangling: tags.is_empty(),
                    tags,
                    size: bytes(Some(image.size)),
                    created: image.created,
                }
            })
            .collect())
    }

    async fn list_volumes(&self) -> Result<Vec<VolumeSummary>> {
        let api = self.api().await?;
        let volumes = api.list_volumes(None::<bollard::query_parameters::ListVolumesOptions>);
        let volumes = volumes
            .await
            .map_err(map_error)?
            .volumes
            .unwrap_or_default();
        let used: HashSet<String> = self
            .containers()
            .await?
            .into_iter()
            .flat_map(|c| c.mounts.unwrap_or_default())
            .filter_map(|mount| mount.name)
            .collect();
        // Sizes only come with a verbose `df` (Docker 29+), and are optional: never fail on them.
        let options = DataUsageOptionsBuilder::default().verbose(true).build();
        let sizes: HashMap<String, u64> = api
            .df(Some(options))
            .await
            .ok()
            .and_then(|df| df.volume_usage?.items)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| {
                let size = item["UsageData"]["Size"].as_u64()?; // -1 means unknown
                Some((item["Name"].as_str()?.to_string(), size))
            })
            .collect();
        Ok(volumes
            .into_iter()
            .map(|volume| VolumeSummary {
                size: sizes.get(&volume.name).copied(),
                in_use: used.contains(&volume.name),
                name: volume.name,
                driver: volume.driver,
            })
            .collect())
    }

    async fn disk_usage(&self) -> Result<DiskUsage> {
        let api = self.api().await?;
        let df = api.df(None).await.map_err(map_error)?;
        // Older daemons answer in a shape bollard cannot read; do not report that as zero bytes.
        if df.image_usage.is_none() && df.container_usage.is_none() && df.volume_usage.is_none() {
            return Err(DomainError::Docker(
                "Disk usage needs Docker Engine 29 or newer.".to_string(),
            ));
        }
        Ok(DiskUsage {
            images: bytes(df.image_usage.and_then(|u| u.total_size)),
            containers: bytes(df.container_usage.and_then(|u| u.total_size)),
            volumes: bytes(df.volume_usage.and_then(|u| u.total_size)),
        })
    }

    async fn prune(&self, kind: PruneKind) -> Result<u64> {
        let api = self.api().await?;
        let reclaimed = match kind {
            PruneKind::Containers => api.prune_containers(None).await.map(|r| r.space_reclaimed),
            PruneKind::Images => {
                let filters = HashMap::from([("dangling", vec!["true"])]);
                let options = PruneImagesOptionsBuilder::default()
                    .filters(&filters)
                    .build();
                api.prune_images(Some(options))
                    .await
                    .map(|r| r.space_reclaimed)
            }
            PruneKind::Volumes => {
                // Without `all`, Docker keeps unused named volumes.
                let filters = HashMap::from([("all", vec!["true"])]);
                let options = PruneVolumesOptionsBuilder::default()
                    .filters(&filters)
                    .build();
                api.prune_volumes(Some(options))
                    .await
                    .map(|r| r.space_reclaimed)
            }
        };
        Ok(bytes(reclaimed.map_err(map_error)?))
    }
}

/// Docker reports sizes as `i64`, with -1 for unknown.
fn bytes(size: Option<i64>) -> u64 {
    size.and_then(|s| u64::try_from(s).ok()).unwrap_or(0)
}

fn summary(container: bollard::models::ContainerSummary) -> ContainerSummary {
    use ContainerSummaryStateEnum as State;
    let status = match container.state {
        Some(State::CREATED) => ContainerStatus::Created,
        Some(State::RUNNING) => ContainerStatus::Running,
        Some(State::PAUSED) => ContainerStatus::Paused,
        Some(State::RESTARTING) => ContainerStatus::Restarting,
        Some(State::REMOVING) => ContainerStatus::Removing,
        Some(State::EXITED) => ContainerStatus::Exited,
        Some(State::DEAD) => ContainerStatus::Dead,
        _ => ContainerStatus::Unknown,
    };
    ContainerSummary {
        id: container.id.unwrap_or_default(),
        name: name(container.names.unwrap_or_default().into_iter().next()),
        image: container.image.unwrap_or_default(),
        status,
        status_text: container.status.unwrap_or_default(),
        ports: map_ports(container.ports.unwrap_or_default()),
        created: container.created.unwrap_or_default(),
        compose_project: container
            .labels
            .and_then(|mut labels| labels.remove("com.docker.compose.project")),
    }
}

fn detail(response: ContainerInspectResponse) -> ContainerDetail {
    let config = response.config.unwrap_or_default();
    let env = config.env.unwrap_or_default();
    let env = env.into_iter().map(|var| match var.split_once('=') {
        Some((key, value)) => (key.to_string(), value.to_string()),
        None => (var, String::new()),
    });
    let mounts = response.mounts.unwrap_or_default();
    let mounts = mounts.into_iter().map(|mount| Mount {
        source: mount.source.unwrap_or_default(),
        destination: mount.destination.unwrap_or_default(),
        kind: mount.typ.unwrap_or_default(),
        read_only: mount.rw == Some(false),
    });
    let networks = response.network_settings.and_then(|s| s.networks);
    let mut networks: Vec<Network> = networks
        .unwrap_or_default()
        .into_iter()
        .map(|(name, endpoint)| Network {
            name,
            ip: endpoint.ip_address.unwrap_or_default(),
        })
        .collect();
    networks.sort_by(|a, b| a.name.cmp(&b.name));
    ContainerDetail {
        id: response.id.unwrap_or_default(),
        name: name(response.name),
        env: env.collect(),
        mounts: mounts.collect(),
        networks,
        // What actually runs: entrypoint and cmd, resolved by Docker.
        command: response
            .path
            .into_iter()
            .chain(response.args.unwrap_or_default())
            .collect(),
        labels: config.labels.unwrap_or_default().into_iter().collect(),
    }
}

/// Docker prefixes container names with `/`.
fn name(raw: Option<String>) -> String {
    raw.unwrap_or_default().trim_start_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::temp_dir;
    use domain::DomainError;

    #[test]
    fn connect_missing_socket_is_unreachable() {
        let socket = temp_dir("connect_missing_socket").join("docker.sock");
        let error = BollardConnector.connect(&socket).err().unwrap();
        assert!(matches!(error, DomainError::VmUnreachable(_)), "{error:?}");
    }
}
