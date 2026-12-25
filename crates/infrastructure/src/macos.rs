pub mod colima_cli;
pub mod terminal;

use std::os::unix::net::UnixStream;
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
        // A quit app can leave its socket file behind.
        external.retain(|e| matches!(&e.endpoint, Endpoint::Unix(socket) if UnixStream::connect(socket).is_ok()));
        let mut engines = match self.colima.list_engines() {
            Err(DomainError::EngineNotFound) if !external.is_empty() => Vec::new(),
            // Listed so it can be selected and started, which creates it.
            Ok(profiles) if profiles.is_empty() && !external.is_empty() => {
                vec![self.colima.new_default()]
            }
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

    fn creates_default(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;
    use crate::testing::{temp_dir, write_file};

    #[test]
    fn lists_running_external_engines() {
        // A short name: a socket path has at most 104 bytes.
        let home = temp_dir("external");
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
        let listen = |engine: &Engine| {
            let Endpoint::Unix(socket) = &engine.endpoint else {
                panic!("{engine:?}")
            };
            std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
            UnixListener::bind(socket).unwrap()
        };
        let _desktop = listen(&desktop);
        let quit = listen(&orbstack);
        let expected = vec![desktop.clone(), orbstack.clone()];
        assert_eq!(engines.list_engines(), Ok(expected));

        // The app quit and left its socket file behind.
        drop(quit);
        // A process that another test starts meanwhile holds a copy of the listener until it execs.
        let Endpoint::Unix(socket) = &orbstack.endpoint else {
            panic!("{orbstack:?}")
        };
        while UnixStream::connect(socket).is_ok() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(engines.list_engines(), Ok(vec![desktop.clone()]));

        // Without a profile, the first one can still be created.
        let colima = home.join("colima");
        write_file(&colima, "#!/bin/sh\n", 0o755);
        let default = Engine {
            name: "default".into(),
            status: VmStatus::Stopped,
            endpoint: Endpoint::Unix(home.join(".colima/default/docker.sock")),
            controllable: true,
        };
        assert_eq!(engines.list_engines(), Ok(vec![default, desktop]));

        // Colima comes first, and its profile wins a shared name.
        std::fs::remove_file(socket).unwrap();
        let _orbstack = listen(&orbstack);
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
