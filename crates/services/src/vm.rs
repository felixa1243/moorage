use std::sync::Arc;
use std::time::Duration;

use domain::{ColimaProfile, ColimaRepository, DomainError, Result, VmAction};
use tokio::sync::Semaphore;
use tokio::task::{JoinError, spawn_blocking};

const LIST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct VmService {
    repo: Arc<dyn ColimaRepository>,
    /// One `colima list` at a time, so a hung one does not pile up processes.
    listing: Arc<Semaphore>,
}

impl VmService {
    pub fn new(repo: Arc<dyn ColimaRepository>) -> Self {
        Self {
            repo,
            listing: Arc::new(Semaphore::new(1)),
        }
    }

    pub async fn profiles(&self) -> Result<Vec<ColimaProfile>> {
        let list = async {
            let permit = self.listing.clone().acquire_owned().await;
            let repo = self.repo.clone();
            spawn_blocking(move || {
                // Held by the thread: it outlives a timeout or an aborted caller.
                let _permit = permit;
                repo.list_profiles()
            })
            .await
            .map_err(join_error)?
        };
        tokio::time::timeout(LIST_TIMEOUT, list)
            .await
            .map_err(|_| DomainError::Command("colima list timed out.".into()))?
    }

    pub async fn run(&self, profile: String, action: VmAction) -> Result<()> {
        let repo = self.repo.clone();
        spawn_blocking(move || repo.run(&profile, action))
            .await
            .map_err(join_error)?
    }
}

pub(crate) fn join_error(error: JoinError) -> DomainError {
    DomainError::Command(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, channel};

    use super::*;

    /// `list_profiles` hangs until the sender is dropped.
    struct Hanging {
        gate: Mutex<Receiver<()>>,
        calls: AtomicUsize,
    }

    impl ColimaRepository for Hanging {
        fn list_profiles(&self) -> Result<Vec<ColimaProfile>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = self.gate.lock().unwrap().recv();
            Ok(Vec::new())
        }

        fn run(&self, _profile: &str, _action: VmAction) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn hung_listing_times_out_and_does_not_pile_up() {
        let (release, gate) = channel();
        let repo = Arc::new(Hanging {
            gate: Mutex::new(gate),
            calls: AtomicUsize::new(0),
        });
        let vm = VmService::new(repo.clone());
        for _ in 0..2 {
            let (result, ()) = tokio::join!(vm.profiles(), tokio::time::advance(LIST_TIMEOUT));
            assert!(matches!(result, Err(DomainError::Command(_))));
        }
        assert!(repo.calls.load(Ordering::SeqCst) <= 1);
        drop(release);
        assert_eq!(vm.profiles().await, Ok(Vec::new()));
        assert_eq!(repo.calls.load(Ordering::SeqCst), 2);
    }
}
