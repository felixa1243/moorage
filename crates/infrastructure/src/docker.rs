use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bollard::Docker;
use bollard::container::LogOutput;
use bollard::errors::Error;
use bollard::models::{ContainerInspectResponse, ContainerSummaryStateEnum};
use bollard::query_parameters::{
    DataUsageOptionsBuilder, ListContainersOptionsBuilder, LogsOptionsBuilder,
    PruneBuildOptionsBuilder, PruneImagesOptionsBuilder, PruneVolumesOptionsBuilder,
    RemoveContainerOptionsBuilder,
};
use domain::{
    ContainerAction, ContainerDetail, ContainerStatus, ContainerSummary, DiskUsage,
    DockerConnector, DockerRepository, DomainError, Endpoint, ImageSummary, LogEntry, LogSource,
    LogStream, Mount, Network, PruneKind, Result, VolumeSummary,
};
use futures_util::{Stream, StreamExt, stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::OnceCell;

use crate::mapping::{
    LineBuffer, map_error, map_ports, parse_depends_on, parse_legacy_df, parse_log_lines,
    requested_ports, unpublished_port, volume_sizes,
};
#[cfg(windows)]
use crate::windows::pipe::{self, PipeServer};

/// Seconds to wait for response headers.
const TIMEOUT_SECS: u64 = 120;
/// Docker answers a prune only when it is done, which takes long on a large disk.
const PRUNE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Blocking. Fails for a socket that must not be connected to now.
pub type Guard = Arc<dyn Fn(&Path) -> Result<()> + Send + Sync>;

#[derive(Default)]
pub struct BollardConnector {
    /// Asked before every use of the API.
    pub guard: Option<Guard>,
}

impl DockerConnector for BollardConnector {
    fn connect(&self, endpoint: &Endpoint) -> Result<Arc<dyn DockerRepository>> {
        let (raw, socket, tunnel) = open(endpoint)?;
        Ok(Arc::new(DockerClient {
            raw,
            negotiated: Arc::default(),
            socket,
            guard: self.guard.clone(),
            tunnel,
        }))
    }
}

/// Something that must live as long as the connection.
type Tunnel = Option<Arc<dyn Any + Send + Sync>>;

fn unsupported(endpoint: &Endpoint) -> DomainError {
    DomainError::VmUnreachable(format!("{endpoint:?} is not supported here"))
}

#[cfg(unix)]
fn open(endpoint: &Endpoint) -> Result<(Docker, PathBuf, Tunnel)> {
    let Endpoint::Unix(path) = endpoint else {
        return Err(unsupported(endpoint));
    };
    let socket = path
        .to_str()
        .ok_or_else(|| DomainError::VmUnreachable(format!("socket path is not UTF-8: {path:?}")))?;
    let raw = Docker::connect_with_unix(socket, TIMEOUT_SECS, bollard::API_DEFAULT_VERSION);
    Ok((raw.map_err(map_error)?, path.clone(), None))
}

/// Needs a Tokio runtime for a WSL distro.
#[cfg(windows)]
fn open(endpoint: &Endpoint) -> Result<(Docker, PathBuf, Tunnel)> {
    let (pipe, tunnel): (_, Tunnel) = match endpoint {
        Endpoint::Pipe(name) => (name.clone(), None),
        Endpoint::Wsl(distro) => {
            let server = PipeServer::for_distro(distro)
                .map_err(|e| DomainError::VmUnreachable(e.to_string()))?;
            (server.name.clone(), Some(Arc::new(server)))
        }
        Endpoint::Unix(_) => return Err(unsupported(endpoint)),
    };
    let raw = Docker::connect_with_named_pipe(&pipe, TIMEOUT_SECS, bollard::API_DEFAULT_VERSION);
    Ok((raw.map_err(map_error)?, pipe.into(), tunnel))
}

#[derive(Clone)]
pub struct DockerClient {
    raw: Docker,
    negotiated: Arc<OnceCell<Docker>>,
    socket: PathBuf,
    guard: Option<Guard>,
    tunnel: Tunnel,
}

impl DockerClient {
    /// The client at the daemon's API version, negotiated on first use.
    async fn api(&self) -> Result<&Docker> {
        if let Some(guard) = self.guard.clone() {
            let socket = self.socket.clone();
            let check = tokio::task::spawn_blocking(move || guard(&socket)).await;
            check.map_err(|e| DomainError::Docker(e.to_string()))??;
        }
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

    /// Disk usage, plus volume sizes when `verbose`.
    async fn data_usage(&self, verbose: bool) -> Result<(DiskUsage, HashMap<String, u64>)> {
        let options = DataUsageOptionsBuilder::default().verbose(verbose).build();
        let api = self.api().await?;
        let df = api.df(Some(options)).await.map_err(map_error)?;
        // All absent means Engine < 29, whose answer bollard cannot read.
        if df.image_usage.is_none() && df.container_usage.is_none() && df.volume_usage.is_none() {
            return self.legacy_df().await;
        }
        let volumes = df.volume_usage.unwrap_or_default();
        let usage = DiskUsage {
            build_cache: bytes(df.build_cache_usage.and_then(|u| u.total_size)),
            images: bytes(df.image_usage.and_then(|u| u.total_size)),
            containers: bytes(df.container_usage.and_then(|u| u.total_size)),
            volumes: bytes(volumes.total_size),
        };
        Ok((usage, volume_sizes(volumes.items.iter().flatten())))
    }

    async fn legacy_df(&self) -> Result<(DiskUsage, HashMap<String, u64>)> {
        let io = |error: std::io::Error| map_error(error.into());
        // HTTP/1.0: the daemon sends the body unchunked and then closes.
        let exchange = async {
            #[cfg(unix)]
            let mut socket = UnixStream::connect(&self.socket).await.map_err(io)?;
            #[cfg(windows)]
            let mut socket = pipe::connect(&self.socket).await.map_err(io)?;
            let request = b"GET /v1.41/system/df HTTP/1.0\r\nHost: docker\r\n\r\n";
            socket.write_all(request).await.map_err(io)?;
            let mut response = Vec::new();
            socket.read_to_end(&mut response).await.map_err(io)?;
            parse_legacy_df(http_body(&response)?)
        };
        tokio::time::timeout(Duration::from_secs(TIMEOUT_SECS), exchange)
            .await
            .map_err(|_| map_error(Error::RequestTimeoutError))?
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
        // Colima publishes a port without complaint while a program on the Mac holds it.
        let taken = match action {
            ContainerAction::Start if cfg!(target_os = "macos") => {
                match api.inspect_container(id, None).await {
                    Ok(inspect) => answering(&requested_ports(&inspect)).await,
                    Err(_) => None,
                }
            }
            _ => None,
        };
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
        .map_err(map_error)?;
        if matches!(action, ContainerAction::Start | ContainerAction::Restart)
            && let Ok(inspect) = api.inspect_container(id, None).await
            && let Some(port) = unpublished_port(&inspect)
        {
            return Err(DomainError::Warning(format!(
                "Started without its published port {port}. Recreate the container to get it back."
            )));
        }
        if let Some(port) = taken {
            return Err(DomainError::Warning(format!(
                "Started, but another program already uses port {port}: \
                 localhost:{port} may open that one."
            )));
        }
        Ok(())
    }

    fn logs(&self, id: &str, tail: usize) -> LogStream {
        let options = LogsOptionsBuilder::default()
            .follow(true)
            .stdout(true)
            .stderr(true)
            .timestamps(true)
            .tail(&tail.to_string())
            .build();
        let (client, id) = (self.clone(), id.to_owned());
        let chunks = stream::once(async move {
            match client.api().await {
                Ok(api) => api
                    .logs(&id, Some(options))
                    .map(|chunk| chunk.map_err(map_error))
                    .left_stream(),
                Err(error) => stream::iter([Err(error)]).right_stream(),
            }
        });
        // The log may outlive this client.
        let tunnel = self.tunnel.clone();
        Box::pin(entries(chunks.flatten()).inspect(move |_| _ = &tunnel))
    }

    async fn list_images(&self) -> Result<Vec<ImageSummary>> {
        let api = self.api().await?;
        let images = api.list_images(None::<bollard::query_parameters::ListImagesOptions>);
        let images = images.await.map_err(map_error)?;
        Ok(images.into_iter().map(image_summary).collect())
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
        // Sizes are optional: never fail the list on them.
        let sizes = self.data_usage(true).await.map(|(_, sizes)| sizes);
        let sizes = sizes.unwrap_or_default();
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
        Ok(self.data_usage(false).await?.0)
    }

    async fn prune(&self, kind: PruneKind) -> Result<u64> {
        let api = self.api().await?.clone().with_timeout(PRUNE_TIMEOUT);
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
            PruneKind::BuildCache => {
                // Without `all`, Docker keeps most of the cache.
                let options = PruneBuildOptionsBuilder::default().all(true).build();
                api.prune_build(Some(options))
                    .await
                    .map(|r| r.space_reclaimed)
            }
        };
        Ok(bytes(reclaimed.map_err(map_error)?))
    }
}

/// The first of `ports` that something on this computer already answers on.
async fn answering(ports: &[u16]) -> Option<u16> {
    for &port in ports {
        let connect = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
        let answer = tokio::time::timeout(Duration::from_millis(200), connect).await;
        if matches!(answer, Ok(Ok(_))) {
            return Some(port);
        }
    }
    None
}

/// Turns raw log chunks into entries. `Console` (TTY containers) cuts lines anywhere,
/// so only it is buffered; multiplexed chunks already hold whole lines.
fn entries(chunks: impl Stream<Item = Result<LogOutput>>) -> impl Stream<Item = Result<LogEntry>> {
    let mut tty = LineBuffer::default();
    // The trailing `None` marks the end of the stream, where a partial TTY line is flushed.
    let chunks = chunks.map(Some).chain(stream::iter([None]));
    chunks.flat_map(move |chunk| {
        let (source, bytes, error) = match chunk {
            Some(Ok(LogOutput::StdErr { message })) => (LogSource::Stderr, message, None),
            Some(Ok(LogOutput::StdOut { message } | LogOutput::StdIn { message })) => {
                (LogSource::Stdout, message, None)
            }
            Some(Ok(LogOutput::Console { message })) => {
                (LogSource::Stdout, tty.push(&message).into(), None)
            }
            Some(Err(error)) => (LogSource::Stdout, tty.flush().into(), Some(error)),
            None => (LogSource::Stdout, tty.flush().into(), None),
        };
        let lines = parse_log_lines(source, &bytes).into_iter().map(Ok);
        stream::iter(lines.chain(error.map(Err)).collect::<Vec<_>>())
    })
}

/// The body of a successful HTTP response.
fn http_body(response: &[u8]) -> Result<&[u8]> {
    let unexpected = |what: &str| DomainError::Docker(format!("disk usage request failed: {what}"));
    let end = response.windows(4).position(|w| w == b"\r\n\r\n");
    let end = end.ok_or_else(|| unexpected("truncated response"))?;
    let status = response.split(|b| *b == b'\r').next().unwrap_or_default();
    let status = String::from_utf8_lossy(status);
    if status.split(' ').nth(1) != Some("200") {
        return Err(unexpected(&status));
    }
    Ok(&response[end + 4..])
}

/// Docker reports sizes as `i64`, with -1 for unknown.
fn bytes(size: Option<i64>) -> u64 {
    size.and_then(|s| u64::try_from(s).ok()).unwrap_or(0)
}

/// Dangling as Docker means it: neither a tag nor a digest, `<none>` placeholders aside.
fn image_summary(image: bollard::models::ImageSummary) -> ImageSummary {
    let mut tags = image.repo_tags;
    tags.retain(|tag| tag != "<none>:<none>");
    let digests = image.repo_digests.iter();
    ImageSummary {
        id: image.id,
        dangling: tags.is_empty() && digests.filter(|d| *d != "<none>@<none>").count() == 0,
        tags,
        size: bytes(Some(image.size)),
        created: image.created,
    }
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
    let mut labels = container.labels.unwrap_or_default();
    ContainerSummary {
        id: container.id.unwrap_or_default(),
        name: name(container.names.unwrap_or_default().into_iter().next()),
        image: container.image.unwrap_or_default(),
        status,
        status_text: container.status.unwrap_or_default(),
        ports: map_ports(container.ports.unwrap_or_default()),
        created: container.created.unwrap_or_default(),
        compose_project: labels.remove("com.docker.compose.project"),
        compose_service: labels.remove("com.docker.compose.service"),
        compose_depends_on: labels
            .get("com.docker.compose.depends_on")
            .map_or_else(Vec::new, |label| parse_depends_on(label)),
        compose_oneoff: labels
            .get("com.docker.compose.oneoff")
            .is_some_and(|value| value == "True"),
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
    #[cfg(unix)]
    use crate::testing::temp_dir;
    use futures_util::FutureExt;

    #[tokio::test]
    async fn finds_the_port_something_answers_on() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let taken = listener.local_addr().unwrap().port();
        let free = {
            let other = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            other.local_addr().unwrap().port()
        };
        assert_eq!(answering(&[free, taken]).await, Some(taken));
        assert_eq!(answering(&[free]).await, None);
    }

    #[cfg(unix)]
    #[test]
    fn connect_missing_socket_is_unreachable() {
        let socket = temp_dir("connect_missing_socket").join("docker.sock");
        let error = BollardConnector::default()
            .connect(&Endpoint::Unix(socket))
            .err()
            .unwrap();
        assert!(matches!(error, DomainError::VmUnreachable(_)), "{error:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn guard_keeps_the_socket_untouched() {
        let socket = temp_dir("guard").join("docker.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stopped = DomainError::VmUnreachable("stopped".into());
        let error = stopped.clone();
        let connector = BollardConnector {
            guard: Some(Arc::new(move |_| Err(error.clone()))),
        };
        let docker = connector.connect(&Endpoint::Unix(socket)).unwrap();
        assert_eq!(docker.list_containers().await, Err(stopped.clone()));
        assert_eq!(docker.logs("0a1b", 1).next().await, Some(Err(stopped)));
        assert!(listener.accept().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn open_log_keeps_the_tunnel() {
        let socket = temp_dir("open_log").join("docker.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (raw, socket, _) = open(&Endpoint::Unix(socket)).unwrap();
        let tunnel = Arc::new(());
        let client = DockerClient {
            raw,
            negotiated: Arc::default(),
            socket,
            guard: None,
            tunnel: Some(tunnel.clone()),
        };
        let log = client.logs("0a1b", 1);
        drop(client);
        assert!(Arc::strong_count(&tunnel) > 1);
        drop(log);
        assert_eq!(Arc::strong_count(&tunnel), 1);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn socket_without_access_says_what_to_do() {
        use std::os::unix::{fs::PermissionsExt, net};
        let socket = temp_dir("socket_without_access").join("docker.sock");
        let _listener = net::UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o000)).unwrap();
        if net::UnixStream::connect(&socket).is_ok() {
            return eprintln!("skipped: root may connect to any socket");
        }
        let docker = BollardConnector::default()
            .connect(&Endpoint::Unix(socket))
            .unwrap();
        let denied = crate::mapping::permission_denied();
        assert!(matches!(&denied, DomainError::Docker(m) if m.contains("usermod -aG docker")));
        assert_eq!(docker.ping().await, Err(denied));
    }

    fn console(bytes: &'static str) -> Result<LogOutput> {
        Ok(LogOutput::Console {
            message: bytes.into(),
        })
    }

    #[test]
    fn only_tty_chunks_are_reassembled() {
        let stderr = |bytes: &'static str| {
            Ok(LogOutput::StdErr {
                message: bytes.into(),
            })
        };
        let lost = DomainError::VmUnreachable("gone".into());
        let chunks = [
            console("hel"),
            stderr("partial frame"),
            console("lo\nwor"),
            console("ld"),
            Err(lost.clone()),
        ];
        let got: Vec<_> = entries(stream::iter(chunks))
            .map(|entry| entry.map(|e| e.message))
            .collect::<Vec<_>>()
            .now_or_never()
            .unwrap();
        let ok = |text: &str| Ok(text.to_string());
        assert_eq!(
            got,
            [ok("partial frame"), ok("hello"), ok("world"), Err(lost)]
        );

        let at_end = entries(stream::iter([console("no newline")]))
            .collect::<Vec<_>>()
            .now_or_never()
            .unwrap();
        assert_eq!(at_end.len(), 1);
    }

    #[test]
    fn http_body_needs_status_200() {
        let ok = b"HTTP/1.0 200 OK\r\nServer: Docker\r\n\r\n{}";
        assert_eq!(http_body(ok).unwrap(), b"{}");
        assert!(http_body(b"HTTP/1.0 500 Internal Server Error\r\n\r\n{}").is_err());
        assert!(http_body(b"HTTP/1.0 200 OK\r\n").is_err());
    }

    #[test]
    fn only_images_without_tags_and_digests_are_dangling() {
        let mapped = |tags: &[&str], digests: &[&str]| {
            let owned = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
            image_summary(bollard::models::ImageSummary {
                repo_tags: owned(tags),
                repo_digests: owned(digests),
                ..Default::default()
            })
        };
        assert!(mapped(&[], &[]).dangling);
        assert!(mapped(&["<none>:<none>"], &["<none>@<none>"]).dangling);
        assert!(!mapped(&["a:1"], &[]).dangling);
        let pulled_by_digest = mapped(&["<none>:<none>"], &["a@sha256:1"]);
        assert!(!pulled_by_digest.dangling);
        assert!(pulled_by_digest.tags.is_empty());
    }

    #[test]
    fn summary_reads_compose_labels() {
        let labelled = |oneoff: &str| {
            let labels = [
                ("com.docker.compose.project", "shop"),
                ("com.docker.compose.oneoff", oneoff),
            ];
            summary(bollard::models::ContainerSummary {
                labels: Some(labels.map(|(k, v)| (k.into(), v.into())).into()),
                ..Default::default()
            })
        };
        assert_eq!(labelled("True").compose_project.as_deref(), Some("shop"));
        assert!(labelled("True").compose_oneoff);
        assert!(!labelled("False").compose_oneoff);
        assert!(!summary(Default::default()).compose_oneoff);
    }
}
