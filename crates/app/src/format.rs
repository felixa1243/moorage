use domain::{ContainerSummary, PortMapping};

pub fn port_url(port: &PortMapping) -> Option<String> {
    let host_port = port.host_port.filter(|_| port.protocol == "tcp")?;
    Some(format!("http://localhost:{host_port}"))
}

pub fn port_label(port: &PortMapping) -> String {
    let container_port = port.container_port;
    match port.host_port {
        Some(host_port) if port.protocol == "tcp" => format!("{host_port}:{container_port}"),
        Some(host_port) => format!("{host_port}:{container_port}/{}", port.protocol),
        None => format!("{container_port}/{}", port.protocol),
    }
}

/// Both in Unix seconds.
pub fn age(created: i64, now: i64) -> String {
    let seconds = (now - created).max(0);
    match seconds {
        0..60 => format!("{seconds}s ago"),
        60..3_600 => format!("{}m ago", seconds / 60),
        3_600..86_400 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

/// Decimal units, like the `docker` CLI and Finder.
#[allow(dead_code)] // First used by the system view.
pub fn bytes(bytes: u64) -> String {
    if bytes < 1_000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1_000.0;
    let mut unit = "KB";
    for next in ["MB", "GB", "TB"] {
        // Not 1000, which would show 999,999 bytes as "1000.0 KB".
        if value < 999.95 {
            break;
        }
        value /= 1_000.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

/// Indexes of the containers whose name or image contains `query`.
pub fn filter_containers(containers: &[ContainerSummary], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let matches = |text: &str| text.to_lowercase().contains(&query);
    (0..containers.len())
        .filter(|&i| matches(&containers[i].name) || matches(&containers[i].image))
        .collect()
}

#[cfg(test)]
mod tests {
    use domain::ContainerStatus;

    use super::*;

    fn port(host_port: Option<u16>, protocol: &str) -> PortMapping {
        PortMapping {
            host_ip: "0.0.0.0".into(),
            host_port,
            container_port: 80,
            protocol: protocol.into(),
        }
    }

    fn container(name: &str, image: &str) -> ContainerSummary {
        ContainerSummary {
            id: name.into(),
            name: name.into(),
            image: image.into(),
            status: ContainerStatus::Running,
            status_text: "Up".into(),
            ports: Vec::new(),
            created: 0,
            compose_project: None,
        }
    }

    #[test]
    fn port_url_only_for_published_tcp() {
        let url = port_url(&port(Some(8080), "tcp"));
        assert_eq!(url.as_deref(), Some("http://localhost:8080"));
        assert_eq!(port_url(&port(Some(8080), "udp")), None);
        assert_eq!(port_url(&port(None, "tcp")), None);
    }

    #[test]
    fn port_label_shows_host_port_when_published() {
        assert_eq!(port_label(&port(Some(8080), "tcp")), "8080:80");
        assert_eq!(port_label(&port(Some(8080), "udp")), "8080:80/udp");
        assert_eq!(port_label(&port(None, "tcp")), "80/tcp");
    }

    #[test]
    fn age_formats() {
        let now = 1_000_000;
        assert_eq!(age(now - 5, now), "5s ago");
        assert_eq!(age(now - 3 * 60, now), "3m ago");
        assert_eq!(age(now - 2 * 3_600, now), "2h ago");
        assert_eq!(age(now - 4 * 86_400, now), "4d ago");
        assert_eq!(age(now + 5, now), "0s ago");
    }

    #[test]
    fn bytes_formats() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1_500), "1.5 KB");
        assert_eq!(bytes(999_999), "1.0 MB");
        assert_eq!(bytes(2_000_000_000), "2.0 GB");
    }

    #[test]
    fn filter_matches_name_and_image_case_insensitive() {
        let containers = [
            container("web", "nginx:latest"),
            container("DB", "postgres:17"),
            container("cache", "redis:8"),
        ];
        assert_eq!(filter_containers(&containers, "db"), [1]);
        assert_eq!(filter_containers(&containers, " NGINX "), [0]);
        assert_eq!(filter_containers(&containers, "e"), [0, 1, 2]);
        assert_eq!(filter_containers(&containers, ""), [0, 1, 2]);
        assert!(filter_containers(&containers, "mysql").is_empty());
    }
}
