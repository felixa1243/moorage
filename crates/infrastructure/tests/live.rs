//! Read-only check against the running `default` profile:
//! `cargo test -p infrastructure --test live -- --ignored`

use domain::DockerConnector;
use infrastructure::{docker::BollardConnector, paths};

#[tokio::test]
#[ignore = "needs a running Colima"]
async fn pings_and_lists_containers() {
    let var = |name| std::env::var(name).ok();
    let home = paths::colima_home(
        var("COLIMA_HOME").as_deref(),
        var("XDG_CONFIG_HOME").as_deref(),
        &std::env::home_dir().unwrap(),
    );
    let docker = BollardConnector
        .connect(&paths::socket_path(&home, "default"))
        .unwrap();
    docker.ping().await.unwrap();
    docker.list_containers().await.unwrap();
}
