//! Read-only check against the first running engine:
//! `cargo test -p infrastructure --test live -- --ignored`

use domain::VmStatus;

#[tokio::test]
#[ignore = "needs a running Docker engine"]
async fn pings_and_lists_containers() {
    let platform = infrastructure::platform();
    let engines = platform.engines.list_engines().unwrap();
    let running = engines.iter().find(|e| e.status == VmStatus::Running);
    let endpoint = &running.expect("a running engine").endpoint;
    let docker = platform.docker.connect(endpoint).unwrap();
    docker.ping().await.unwrap();
    docker.list_containers().await.unwrap();
}
