use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::LogView;
use domain::{
    ContainerDetail, ContainerSummary, DiskUsage, Engine, ImageSummary, PruneKind, Terminal,
    VmStatus, VolumeSummary,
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
    /// `None` if Docker could not tell.
    pub usage: Option<DiskUsage>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub profiles: Vec<Engine>,
    /// False until the first profile check ends, even in an error. `vm` means nothing before that.
    pub profiles_checked: bool,
    pub selected: String,
    /// See `EngineRepository::creates_default`.
    pub creates_default: bool,
    /// Of the selected engine. `Stopped` when Docker is unreachable, even if `profiles`, which
    /// holds what the engine reports, still says `Running`.
    pub vm: VmStatus,
    pub containers: Arc<Vec<ContainerSummary>>,
    /// False while `containers` is empty only because Docker has not listed them yet.
    pub containers_loaded: bool,
    /// Ids of containers with an action in progress.
    pub busy: BTreeSet<String>,
    pub detail: Option<Arc<ContainerDetail>>,
    /// The open log. Its lines stay after the container stops.
    pub logs: Option<LogView>,
    /// The output of the rebuild that runs, or of the last one until it is closed.
    pub build: Option<LogView>,
    pub toasts: Vec<Toast>,
    /// Loaded on demand; stays while it is loaded again.
    pub system: Option<Arc<SystemSnapshot>>,
    pub system_loading: bool,
    /// The prune in progress, by profile. Others of that profile are ignored until it ends.
    pub pruning: BTreeMap<String, PruneKind>,
    pub terminals: Vec<Terminal>,
    pub terminal: Terminal,
}

impl AppState {
    /// Whether the selected engine may be started and stopped here. An unlisted `default` may be
    /// where its first start creates it.
    pub fn controllable(&self) -> bool {
        let engine = self.profiles.iter().find(|p| p.name == self.selected);
        engine.map_or(self.creates_default && self.selected == "default", |e| {
            e.controllable
        })
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            profiles: Vec::new(),
            profiles_checked: false,
            selected: "default".into(),
            creates_default: false,
            vm: VmStatus::Stopped,
            containers: Arc::default(),
            containers_loaded: false,
            busy: BTreeSet::new(),
            detail: None,
            logs: None,
            build: None,
            toasts: Vec::new(),
            system: None,
            system_loading: false,
            pruning: BTreeMap::new(),
            terminals: Vec::new(),
            terminal: Terminal::TerminalApp,
        }
    }
}
