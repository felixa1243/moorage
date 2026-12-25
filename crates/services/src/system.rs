use std::sync::Arc;

use domain::{DockerRepository, DomainError, PruneKind, Result};

use crate::SystemSnapshot;

/// `load` makes Docker measure the disk, which is slow: never poll it.
#[derive(Clone)]
pub struct SystemService {
    repo: Arc<dyn DockerRepository>,
}

impl SystemService {
    pub fn new(repo: Arc<dyn DockerRepository>) -> Self {
        Self { repo }
    }

    /// Volumes by name. Without disk usage, also returns why.
    pub async fn load(&self) -> Result<(SystemSnapshot, Option<DomainError>)> {
        let images = self.repo.list_images().await?;
        // One after the other: older engines refuse to measure the disk twice at the same time.
        let mut volumes = self.repo.list_volumes().await?;
        volumes.sort_by(|a, b| a.name.cmp(&b.name));
        let (usage, error) = match self.repo.disk_usage().await {
            Ok(usage) => (Some(usage), None),
            Err(error) => (None, Some(error)),
        };
        let snapshot = SystemSnapshot {
            images,
            volumes,
            usage,
        };
        Ok((snapshot, error))
    }

    /// Returns bytes reclaimed.
    pub async fn prune(&self, kind: PruneKind) -> Result<u64> {
        self.repo.prune(kind).await
    }
}

/// Decimal units, like the `docker` CLI and Finder.
pub fn format_bytes(bytes: u64) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_uses_decimal_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1_500), "1.5 KB");
        assert_eq!(format_bytes(999_999), "1.0 MB");
        assert_eq!(format_bytes(2_000_000_000), "2.0 GB");
    }
}
