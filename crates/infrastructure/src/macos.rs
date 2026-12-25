pub mod colima_cli;
pub mod terminal;

use std::path::PathBuf;
use std::sync::Arc;

use domain::{DomainError, Endpoint, Engine, EngineRepository, Result, VmAction, VmStatus};

use crate::{Platform, docker::BollardConnector};
use colima_cli::ColimaCli;

/// Engines of other apps, by their socket below the user's home.
const EXTERNAL: [(&str, &str); 2] = [
    ("docker-desktop", ".docker/run/docker.sock"),
    ("orbstack", ".orbstack/run/docker.sock"),
];

pub fn platform() -> Platform {
    Platform {
        engines: Arc::new(MacEngines {
            colima: ColimaCli::from_env(),
            user_home: std::env::home_dir().unwrap_or_default(),
        }),
        docker: Arc::new(BollardConnector::default()),
        terminal: Arc::new(terminal::MacTerminal::from_env()),
    }
}

/// Colima profiles, plus the engines of other apps.
struct MacEngines {
    colima: ColimaCli,
    user_home: PathBuf,
}

impl EngineRepository for MacEngines {
    fn list_engines(&self) -> Result<Vec<Engine>> {
        let external = EXTERNAL.map(|(name, socket)| Engine {
            name: name.into(),
            status: VmStatus::Running,
            endpoint: Endpoint::Unix(self.user_home.join(socket)),
            controllable: false,
        });
        let mut external = Vec::from(external);
        external.retain(|e| matches!(&e.endpoint, Endpoint::Unix(socket) if socket.exists()));
        let mut engines = match self.colima.list_engines() {
            Err(DomainError::EngineNotFound) if !external.is_empty() => Vec::new(),
            listed => listed?,
        };
        // Names are unique: a Colima profile may be called `orbstack` too.
        external.retain(|e| engines.iter().all(|colima| colima.name != e.name));
        engines.extend(external);
        Ok(engines)
    }

    fn run(&self, name: &str, action: VmAction) -> Result<()> {
        self.colima.run(name, action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{temp_dir, write_file};

    #[test]
    fn lists_running_external_engines() {
        let home = temp_dir("lists_running_external_engines");
        let engines = MacEngines {
            colima: ColimaCli::new(None, home.join(".colima"), vec![home.clone()]),
            user_home: home.clone(),
        };
        assert_eq!(engines.list_engines(), Err(DomainError::EngineNotFound));

        let external = |name: &str, socket: &str| Engine {
            name: name.into(),
            status: VmStatus::Running,
            endpoint: Endpoint::Unix(home.join(socket)),
            controllable: false,
        };
        let desktop = external("docker-desktop", ".docker/run/docker.sock");
        let orbstack = external("orbstack", ".orbstack/run/docker.sock");
        for engine in [&desktop, &orbstack] {
            let Endpoint::Unix(socket) = &engine.endpoint else {
                panic!("{engine:?}")
            };
            std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
            write_file(socket, "", 0o600);
        }
        let expected = vec![desktop.clone(), orbstack];
        assert_eq!(engines.list_engines(), Ok(expected));

        // Colima comes first, and its profile wins a shared name.
        let colima = home.join("colima");
        let script = r#"#!/bin/sh
echo '{"name":"default","status":"Stopped"}'
echo '{"name":"orbstack","status":"Stopped"}'"#;
        write_file(&colima, script, 0o755);
        let listed = engines.list_engines().unwrap();
        let got: Vec<_> = listed.iter().map(|e| (&*e.name, e.controllable)).collect();
        let expected = [
            ("default", true),
            ("orbstack", true),
            ("docker-desktop", false),
        ];
        assert_eq!(got, expected);

        // Any other failure of Colima is still reported.
        write_file(&colima, "#!/bin/sh\necho broken >&2\nexit 1", 0o755);
        let broken = Err(DomainError::Command("broken".into()));
        assert_eq!(engines.list_engines(), broken);
    }
}
