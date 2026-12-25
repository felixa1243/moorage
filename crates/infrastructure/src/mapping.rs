use bollard::errors::Error;
use bollard::models::PortSummary;
use domain::{DomainError, LogEntry, LogSource, PortMapping};

const MAX_LINE_CHARS: usize = 10_000;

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
    // Each marker is followed by `[for ]host:port`.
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
        let port = match address.split_once('[') {
            Some((before, v6)) if !before.contains(':') => v6.split_once("]:")?.1,
            _ => address.split_once(':')?.1,
        };
        port.split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    })
}

pub fn map_error(error: Error) -> DomainError {
    match error {
        Error::DockerResponseServerError {
            status_code,
            message,
        } => match parse_port_conflict(&message) {
            Some(port) => DomainError::PortConflict { port },
            None if status_code == 404 => DomainError::NotFound(message),
            None => DomainError::Docker(message),
        },
        Error::IOError { .. }
        | Error::HyperResponseError { .. }
        | Error::HyperLegacyError { .. }
        | Error::SocketNotFoundError(_)
        | Error::RequestTimeoutError => DomainError::VmUnreachable(error.to_string()),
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
    }
}
