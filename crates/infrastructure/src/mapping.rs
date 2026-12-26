use std::collections::HashMap;

use bollard::errors::Error;
use bollard::models::{ContainerInspectResponse, PortSummary};
use domain::{
    Dependency, DependencyCondition, DiskUsage, DomainError, LogEntry, LogSource, PortMapping,
    Result,
};

const MAX_LINE_CHARS: usize = 10_000;
const MAX_CARRY_BYTES: usize = 64 * 1024;

/// Sorted by container port; a port published on both `0.0.0.0` and `::` is listed once.
pub fn map_ports(ports: Vec<PortSummary>) -> Vec<PortMapping> {
    let wildcard = |p: &PortMapping| p.host_ip == "0.0.0.0" || p.host_ip == "::";
    let mut ports: Vec<PortMapping> = ports
        .into_iter()
        .map(|p| PortMapping {
            host_ip: p.ip.unwrap_or_default(),
            host_port: p.public_port,
            container_port: p.private_port,
            protocol: p.typ.map(|t| t.to_string()).unwrap_or_default(),
        })
        .collect();
    // Wildcards first within a group, so the two of them are adjacent for the dedup.
    ports.sort_by_cached_key(|p| {
        (
            p.container_port,
            p.protocol.clone(),
            p.host_port,
            !wildcard(p),
            p.host_ip.clone(),
        )
    });
    ports.dedup_by(|a, b| {
        wildcard(a)
            && wildcard(b)
            && (a.host_port, a.container_port, &a.protocol)
                == (b.host_port, b.container_port, &b.protocol)
    });
    ports
}

/// One line of `docker logs --timestamps` output.
pub fn parse_log_chunk(source: LogSource, bytes: &[u8]) -> LogEntry {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_end_matches(['\r', '\n']);
    let (first, rest) = text.split_once(' ').unwrap_or((text, ""));
    let (timestamp, message) = if is_rfc3339(first) {
        (Some(first.to_string()), rest)
    } else {
        (None, text)
    };
    let mut message = strip_ansi(message);
    if let Some((end, _)) = message.char_indices().nth(MAX_LINE_CHARS) {
        message.truncate(end);
        message.shrink_to_fit();
    }
    LogEntry {
        source,
        timestamp,
        message,
    }
}

/// A chunk may hold several lines.
pub fn parse_log_lines(source: LogSource, bytes: &[u8]) -> Vec<LogEntry> {
    bytes
        .split_inclusive(|b| *b == b'\n')
        .map(|line| parse_log_chunk(source.clone(), line))
        .collect()
}

/// Reassembles lines from a TTY log, which arrives as arbitrary byte chunks.
#[derive(Default)]
pub struct LineBuffer {
    carry: Vec<u8>,
    dropping: bool,
}

impl LineBuffer {
    /// Returns the bytes of the lines this chunk completed. A line over the cap is
    /// returned cut off, and the rest of it is discarded.
    pub fn push(&mut self, mut chunk: &[u8]) -> Vec<u8> {
        if self.dropping {
            let Some(end) = chunk.iter().position(|b| *b == b'\n') else {
                return Vec::new();
            };
            chunk = &chunk[end + 1..];
            self.dropping = false;
        }
        self.carry.extend_from_slice(chunk);
        let end = self.carry.iter().rposition(|b| *b == b'\n');
        let mut lines: Vec<u8> = self.carry.drain(..end.map_or(0, |i| i + 1)).collect();
        if self.carry.len() > MAX_CARRY_BYTES {
            lines.append(&mut self.carry);
            self.dropping = true;
        }
        lines
    }

    /// The unterminated last line, at stream end.
    pub fn flush(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.carry)
    }
}

/// `/system/df` as answered before Docker Engine 29: usage and the known volume sizes.
pub fn parse_legacy_df(body: &[u8]) -> Result<(DiskUsage, HashMap<String, u64>)> {
    let unexpected = || DomainError::Docker("unexpected disk usage response".to_string());
    let df: serde_json::Value = serde_json::from_slice(body).map_err(|_| unexpected())?;
    let images = df["LayersSize"].as_u64().ok_or_else(unexpected)?;
    let list = |key: &str| df[key].as_array().into_iter().flatten();
    let containers = list("Containers")
        .filter_map(|c| c["SizeRw"].as_u64())
        .sum();
    let sizes = volume_sizes(list("Volumes"));
    let usage = DiskUsage {
        images,
        containers,
        volumes: sizes.values().sum(),
        // Shared entries are image layers, already in `images`.
        build_cache: list("BuildCache")
            .filter(|c| c["Shared"].as_bool() != Some(true))
            .filter_map(|c| c["Size"].as_u64())
            .sum(),
    };
    Ok((usage, sizes))
}

/// Name and size of each volume in a `df` answer; a size of -1 (unknown) is left out.
pub fn volume_sizes<'a>(
    volumes: impl Iterator<Item = &'a serde_json::Value>,
) -> HashMap<String, u64> {
    volumes
        .filter_map(|volume| {
            let size = volume["UsageData"]["Size"].as_u64()?;
            Some((volume["Name"].as_str()?.to_string(), size))
        })
        .collect()
}

fn is_rfc3339(token: &str) -> bool {
    let b = token.as_bytes();
    b.len() >= 20 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[10] == b'T'
}

/// Removes CSI, OSC and short escape sequences.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: parameters, then one final byte.
            Some('[') => {
                chars.find(|c| ('@'..='~').contains(c));
            }
            // OSC: ends with BEL or `ESC \`.
            Some(']') => {
                if chars.find(|c| matches!(c, '\x07' | '\x1b')) == Some('\x1b') {
                    chars.next();
                }
            }
            // e.g. `ESC ( B`: intermediates, then a final byte.
            Some(' '..='/') => {
                chars.find(|c| !(' '..='/').contains(c));
            }
            _ => {}
        }
    }
    out
}

/// The host port named by a Docker bind failure.
pub fn parse_port_conflict(msg: &str) -> Option<u16> {
    if !msg.contains("port is already allocated") && !msg.contains("address already in use") {
        return None;
    }
    // Each marker is followed by `[for ]host:port`; old daemons write the host `::` bare.
    [
        "Bind for ",
        "listen tcp4 ",
        "listen tcp6 ",
        "listen tcp ",
        "listen udp4 ",
        "listen udp6 ",
        "listen udp ",
        "bind host port ",
    ]
    .iter()
    .find_map(|marker| {
        let (_, address) = msg.split_once(marker)?;
        let address = address.strip_prefix("for ").unwrap_or(address);
        let port = if let Some(port) = address.strip_prefix(":::") {
            port
        } else {
            match address.split_once('[') {
                Some((before, v6)) if !before.contains(':') => v6.split_once("]:")?.1,
                _ => address.split_once(':')?.1,
            }
        };
        port.split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    })
}

/// Reads Compose's `service:condition:restart` list, separated by commas.
pub fn parse_depends_on(label: &str) -> Vec<Dependency> {
    let entries = label.split(',').filter_map(|entry| {
        let mut parts = entry.split(':');
        let service = parts.next().filter(|s| !s.is_empty())?;
        let condition = match parts.next() {
            Some("service_healthy") => DependencyCondition::Healthy,
            Some("service_completed_successfully") => DependencyCondition::Completed,
            _ => DependencyCondition::Started,
        };
        Some(Dependency {
            service: service.into(),
            condition,
        })
    });
    entries.collect()
}

/// The local TCP ports a container that is not running is set to publish.
pub fn requested_ports(inspect: &ContainerInspectResponse) -> Vec<u16> {
    if inspect.state.as_ref().and_then(|s| s.running) == Some(true) {
        return Vec::new();
    }
    let bindings = inspect
        .host_config
        .iter()
        .filter_map(|host| host.port_bindings.as_ref())
        .flatten()
        .filter(|(container_port, _)| container_port.ends_with("/tcp"))
        .filter_map(|(_, bindings)| bindings.as_ref())
        .flatten();
    bindings
        .filter(|b| {
            let ip = b.host_ip.as_deref().unwrap_or_default();
            matches!(ip, "" | "0.0.0.0" | "127.0.0.1" | "::")
        })
        .filter_map(|b| b.host_port.as_ref()?.parse().ok())
        .collect()
}

/// The first host port a running container was configured to publish, if it published nothing.
/// Docker does this silently when starting again after a port clash.
pub fn unpublished_port(inspect: &ContainerInspectResponse) -> Option<u16> {
    let host = inspect.host_config.as_ref()?;
    let mode = host.network_mode.as_deref().unwrap_or_default();
    if inspect.state.as_ref()?.running != Some(true)
        || mode == "host"
        || mode == "none"
        || mode.starts_with("container:")
    {
        return None;
    }
    let actual = inspect.network_settings.as_ref()?.ports.as_ref();
    if actual.is_some_and(|ports| ports.values().flatten().any(|b| !b.is_empty())) {
        return None;
    }
    let mut bindings = host.port_bindings.iter().flat_map(|ports| ports.values());
    bindings.find_map(|b| {
        b.as_ref()?
            .iter()
            .find_map(|b| b.host_port.as_ref()?.parse().ok())
    })
}

/// Connecting to the system socket on Linux takes root or the `docker` group.
#[cfg(target_os = "linux")]
pub fn permission_denied() -> DomainError {
    DomainError::Docker(
        "Your user is not allowed to use Docker. Run “sudo usermod -aG docker $USER” in a \
         terminal, then log out and in again."
            .into(),
    )
}

#[cfg(target_os = "linux")]
fn is_permission_denied(error: &(dyn std::error::Error + 'static)) -> bool {
    let io = error.downcast_ref::<std::io::Error>();
    io.is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
        || error.source().is_some_and(is_permission_denied)
}

pub fn map_error(error: Error) -> DomainError {
    #[cfg(target_os = "linux")]
    {
        // `IOError` is transparent: it hides the I/O error from `source`.
        let cause: &dyn std::error::Error = match &error {
            Error::IOError { err } => err,
            other => other,
        };
        if is_permission_denied(cause) {
            return permission_denied();
        }
    }
    match error {
        Error::DockerResponseServerError {
            status_code,
            message,
        } => match parse_port_conflict(&message) {
            Some(port) => DomainError::PortConflict { port },
            None if status_code == 404 => DomainError::NotFound(message),
            None => DomainError::Docker(message),
        },
        Error::RequestTimeoutError => DomainError::Docker("request timed out".to_string()),
        Error::IOError { .. }
        | Error::HyperResponseError { .. }
        | Error::HyperLegacyError { .. }
        | Error::SocketNotFoundError(_) => DomainError::VmUnreachable(error.to_string()),
        other => DomainError::Docker(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bollard::models::PortSummaryTypeEnum;

    fn port(ip: &str, private: u16, public: Option<u16>) -> PortSummary {
        PortSummary {
            ip: (!ip.is_empty()).then(|| ip.to_string()),
            private_port: private,
            public_port: public,
            typ: Some(PortSummaryTypeEnum::TCP),
        }
    }

    fn line(text: &[u8]) -> LogEntry {
        parse_log_chunk(LogSource::Stdout, text)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn denied_io_error_says_what_to_do() {
        let err = std::io::ErrorKind::PermissionDenied.into();
        assert_eq!(map_error(Error::IOError { err }), permission_denied());
    }

    #[test]
    fn dedupes_dual_stack_ports() {
        let mapped = map_ports(vec![
            port("::", 80, Some(8080)),
            port("127.0.0.1", 80, Some(8080)),
            port("0.0.0.0", 80, Some(8080)),
            port("::", 80, Some(8081)),
            port("", 22, None),
        ]);
        let got: Vec<_> = mapped
            .iter()
            .map(|p| (p.container_port, p.host_port, p.host_ip.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (22, None, ""),
                (80, Some(8080), "0.0.0.0"),
                (80, Some(8080), "127.0.0.1"),
                (80, Some(8081), "::"),
            ]
        );
        assert_eq!(mapped[0].protocol, "tcp");
    }

    #[test]
    fn parses_port_conflicts() {
        for (message, port) in [
            (
                "Bind for 0.0.0.0:8080 failed: port is already allocated",
                8080,
            ),
            (
                "listen tcp4 0.0.0.0:5432: bind: address already in use",
                5432,
            ),
            ("Bind for [::]:3000 failed: port is already allocated", 3000),
            ("Bind for :::8080 failed: port is already allocated", 8080),
            ("listen tcp6 :::8081: bind: address already in use", 8081),
            (
                "failed to bind host port for :::8082:172.17.0.2:80/tcp: address already in use",
                8082,
            ),
            // Docker 28+
            (
                "failed to bind host port for 0.0.0.0:9000:172.17.0.2:80/tcp: address already in use",
                9000,
            ),
            (
                "failed to bind host port 0.0.0.0:9001/tcp: address already in use",
                9001,
            ),
        ] {
            assert_eq!(parse_port_conflict(message), Some(port), "{message}");
        }
        assert_eq!(parse_port_conflict("No such container: 8080"), None);
    }

    #[test]
    fn maps_errors() {
        let server = |status_code, message: &str| {
            map_error(Error::DockerResponseServerError {
                status_code,
                message: message.to_string(),
            })
        };
        assert_eq!(
            server(
                500,
                "Bind for 0.0.0.0:8080 failed: port is already allocated"
            ),
            DomainError::PortConflict { port: 8080 }
        );
        assert_eq!(server(404, "gone"), DomainError::NotFound("gone".into()));
        assert_eq!(server(409, "busy"), DomainError::Docker("busy".into()));
        assert_eq!(
            map_error(Error::RequestTimeoutError),
            DomainError::Docker("request timed out".into())
        );
        let io = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert!(matches!(
            map_error(io.into()),
            DomainError::VmUnreachable(_)
        ));
    }

    #[test]
    fn log_line_splits_timestamp() {
        let entry = line(b"2024-05-01T10:00:00.123456789Z hello world\r\n");
        assert_eq!(
            entry.timestamp.as_deref(),
            Some("2024-05-01T10:00:00.123456789Z")
        );
        assert_eq!(entry.message, "hello world");
        assert_eq!(line(b"plain text\n").timestamp, None);
        assert_eq!(line(b"plain text\n").message, "plain text");

        let lines = parse_log_lines(
            LogSource::Stderr,
            b"2024-05-01T10:00:00Z one\n2024-05-01T10:00:01Z \n2024-05-01T10:00:02Z three",
        );
        let messages: Vec<_> = lines.iter().map(|l| l.message.as_str()).collect();
        assert_eq!(messages, ["one", "", "three"]);
        assert!(
            lines
                .iter()
                .all(|l| l.source == LogSource::Stderr && l.timestamp.is_some())
        );
    }

    #[test]
    fn log_line_strips_ansi_and_non_utf8() {
        let entry = line(
            b"2024-05-01T10:00:00Z \x1b[1;31mred\x1b[0m \x1b]0;title\x07a\x1b]8;;url\x1b\\b\x1b(B \xff\n",
        );
        assert_eq!(entry.message, "red ab \u{fffd}");
    }

    #[test]
    fn log_line_truncates() {
        let entry = line("é".repeat(20_000).as_bytes());
        assert_eq!(entry.message.chars().count(), 10_000);
        assert_eq!(entry.message.capacity(), entry.message.len());
    }

    #[test]
    fn tty_line_split_across_chunks() {
        let whole = "2024-05-01T10:00:00Z \x1b[31mcaf\u{e9}\x1b[0m\r\nnext".as_bytes();
        let escape = whole.iter().position(|b| *b == b'[').unwrap();
        let inside_char = whole.iter().position(|b| *b == 0xc3).unwrap() + 1;
        for split in [escape, inside_char] {
            let mut buffer = LineBuffer::default();
            assert!(buffer.push(&whole[..split]).is_empty());
            let lines = parse_log_lines(LogSource::Stdout, &buffer.push(&whole[split..]));
            assert_eq!(lines.len(), 1);
            assert_eq!(lines[0].message, "caf\u{e9}");
            assert_eq!(buffer.flush(), b"next");
            assert!(buffer.flush().is_empty());
        }
    }

    #[test]
    fn tty_unterminated_input_stays_bounded() {
        let mut buffer = LineBuffer::default();
        let mut emitted = 0;
        for _ in 0..100 {
            emitted += buffer.push(&[b'x'; 4096]).len();
            assert!(buffer.carry.len() <= MAX_CARRY_BYTES);
        }
        // Emitted once, at the cap; the rest of that line is discarded.
        assert!(emitted > MAX_CARRY_BYTES && emitted <= MAX_CARRY_BYTES + 4096);
        assert!(buffer.flush().is_empty());
        assert_eq!(buffer.push(b"tail of it\nok\n"), b"ok\n");
    }

    #[test]
    fn parses_legacy_df() {
        let body = br#"{
            "BuildCache":[{"Size":7,"Shared":false},{"Size":100,"Shared":true},{"Size":3}],
            "LayersSize": 1000,
            "Images": [{"Id": "sha256:a", "Size": 900}],
            "Containers": [{"Id": "a", "SizeRw": 5}, {"Id": "b"}, {"Id": "c", "SizeRw": 7}],
            "Volumes": [
                {"Name": "data", "UsageData": {"Size": 30, "RefCount": 1}},
                {"Name": "nfs", "UsageData": {"Size": -1, "RefCount": 0}},
                {"Name": "bare", "UsageData": null}
            ]
        }"#;
        let (usage, sizes) = parse_legacy_df(body).unwrap();
        assert_eq!(
            usage,
            DiskUsage {
                build_cache: 10,
                images: 1000,
                containers: 12,
                volumes: 30
            }
        );
        assert_eq!(sizes, HashMap::from([("data".to_string(), 30)]));

        let empty = br#"{"LayersSize": 0, "Containers": null, "Volumes": null}"#;
        assert_eq!(parse_legacy_df(empty).unwrap().0.total(), 0);
        // Not a df answer: an error, never a silent zero.
        assert!(parse_legacy_df(b"{}").is_err());
        assert!(parse_legacy_df(b"<html>").is_err());
    }

    #[test]
    fn finds_a_configured_port_that_was_not_published() {
        let inspect = |mode: &str, running: bool, actual: &str| -> ContainerInspectResponse {
            serde_json::from_str(&format!(
                r#"{{"State":{{"Running":{running}}},"NetworkSettings":{{"Ports":{actual}}},
                "HostConfig":{{"NetworkMode":"{mode}",
                "PortBindings":{{"80/tcp":[{{"HostIp":"","HostPort":"18090"}}]}}}}}}"#
            ))
            .unwrap()
        };
        let published = r#"{"80/tcp":[{"HostIp":"0.0.0.0","HostPort":"18090"}]}"#;
        assert_eq!(
            unpublished_port(&inspect("bridge", true, "{}")),
            Some(18090)
        );
        assert_eq!(
            unpublished_port(&inspect("bridge", true, r#"{"80/tcp":null}"#)),
            Some(18090)
        );
        assert_eq!(unpublished_port(&inspect("bridge", true, published)), None);
        assert_eq!(unpublished_port(&inspect("bridge", false, "{}")), None);
        assert_eq!(unpublished_port(&inspect("host", true, "{}")), None);
    }

    #[test]
    fn reads_compose_dependencies() {
        let label =
            "db:service_healthy:false,job:service_completed_successfully:true,web:service_started";
        let read: Vec<_> = parse_depends_on(label)
            .into_iter()
            .map(|d| (d.service, d.condition))
            .collect();
        let expected = [
            ("db", DependencyCondition::Healthy),
            ("job", DependencyCondition::Completed),
            ("web", DependencyCondition::Started),
        ];
        assert_eq!(read, expected.map(|(s, c)| (s.to_string(), c)));
        assert!(parse_depends_on("").is_empty());
    }

    #[test]
    fn lists_the_local_tcp_ports_a_stopped_container_asks_for() {
        let inspect = |running: bool| -> ContainerInspectResponse {
            let bindings = r#"{
                "80/tcp": [{"HostIp": "", "HostPort": "8080"}],
                "81/tcp": [{"HostIp": "192.168.1.2", "HostPort": "8081"}],
                "53/udp": [{"HostIp": "", "HostPort": "8053"}],
                "82/tcp": [{"HostIp": "127.0.0.1", "HostPort": ""}]
            }"#;
            let json = format!(
                r#"{{"State":{{"Running":{running}}},"HostConfig":{{"PortBindings":{bindings}}}}}"#
            );
            serde_json::from_str(&json).unwrap()
        };
        assert_eq!(requested_ports(&inspect(false)), [8080]);
        assert!(requested_ports(&inspect(true)).is_empty());
    }
}
