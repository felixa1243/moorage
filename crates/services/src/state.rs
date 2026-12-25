use std::collections::BTreeSet;
use std::sync::Arc;

use crate::LogView;
use domain::{
    ColimaProfile, ContainerDetail, ContainerSummary, DiskUsage, ImageSummary, Terminal, VmStatus,
    VolumeSummary,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub message: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SystemSnapshot {
    pub images: Vec<ImageSummary>,
    pub volumes: Vec<VolumeSummary>,
    pub usage: DiskUsage,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub profiles: Vec<ColimaProfile>,
    /// False until the first profile check ends, even in an error. `vm` means nothing before that.
    pub profiles_checked: bool,
    pub selected: String,
    /// Of the selected profile. `Stopped` when Docker is unreachable, even if `profiles`, which
    /// holds what Colima reports, still says `Running`.
    pub vm: VmStatus,
    pub containers: Arc<Vec<ContainerSummary>>,
    /// False while `containers` is empty only because Docker has not listed them yet.
    pub containers_loaded: bool,
    /// Ids of containers with an action in progress.
    pub busy: BTreeSet<String>,
    pub detail: Option<Arc<ContainerDetail>>,
    /// The open log. Its lines stay after the container stops.
    pub logs: Option<LogView>,
    pub toasts: Vec<Toast>,
    pub system: Option<Arc<SystemSnapshot>>,
    pub terminals: Vec<Terminal>,
    pub terminal: Terminal,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            profiles: Vec::new(),
            profiles_checked: false,
            selected: "default".into(),
            vm: VmStatus::Stopped,
            containers: Arc::default(),
            containers_loaded: false,
            busy: BTreeSet::new(),
            detail: None,
            logs: None,
            toasts: Vec::new(),
            system: None,
            terminals: Vec::new(),
            terminal: Terminal::TerminalApp,
        }
    }
}
