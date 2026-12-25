use domain::{DomainError, Endpoint, Engine, EngineRepository, Result, VmAction, VmStatus};

use super::{DESKTOP_PIPE, wsl};

const DESKTOP: &str = "docker-desktop";

/// The parts of Windows that listing and controlling engines needs.
pub trait Host: Send + Sync {
    /// Runs `wsl.exe` to its end. Whether it succeeded, and all it printed.
    fn wsl(&self, args: &[&str]) -> Result<(bool, String)>;
    /// False if `wsl.exe` has no distro to list, and might offer to install WSL.
    fn has_distros(&self) -> bool;
    fn has_desktop(&self) -> bool;
    fn keep_alive(&self, distro: &str) -> Result<()>;
    fn end_keep_alive(&self, distro: &str);
}

pub struct WindowsEngines<H> {
    pub host: H,
}

impl<H: Host> WindowsEngines<H> {
    fn distros(&self) -> Result<Vec<wsl::Distro>> {
        if !self.host.has_distros() {
            return Ok(Vec::new());
        }
        let (ok, text) = self.host.wsl(&wsl::LIST)?;
        // Having no distro is a failure too. Real ones have a code such as `Wsl/Service/...`.
        let empty = text.contains("WSL_E_DEFAULT_DISTRO_NOT_FOUND");
        if !ok && !empty && text.contains("Wsl/") {
            return Err(DomainError::Command(one_line(&text)));
        }
        Ok(wsl::parse_list(&text))
    }

    // shortcut: a check also restarts the idle timer of WSL (15 s), so while Moorage is open a
    // running distro stays up without Docker; check less often if its memory matters.
    fn docker_runs(&self, distro: &str) -> bool {
        let result = self.host.wsl(&wsl::status_args(distro));
        result.is_ok_and(|(ok, _)| ok)
    }
}

impl<H: Host> EngineRepository for WindowsEngines<H> {
    fn list_engines(&self) -> Result<Vec<Engine>> {
        let desktop = self.host.has_desktop().then(|| Engine {
            name: DESKTOP.into(),
            status: VmStatus::Running,
            endpoint: Endpoint::Pipe(DESKTOP_PIPE.into()),
            controllable: false,
        });
        let distros = match self.distros() {
            Err(_) if desktop.is_some() => Vec::new(),
            distros => distros?,
        };
        let engine = |distro: wsl::Distro| Engine {
            // Checked in this order: running anything in a stopped distro starts it.
            status: if distro.running && self.docker_runs(&distro.name) {
                VmStatus::Running
            } else {
                VmStatus::Stopped
            },
            endpoint: Endpoint::Wsl(distro.name.clone()),
            controllable: true,
            name: distro.name,
        };
        let engines: Vec<_> = distros.into_iter().map(engine).chain(desktop).collect();
        if engines.is_empty() {
            return Err(DomainError::EngineNotFound);
        }
        Ok(engines)
    }

    fn run(&self, name: &str, action: VmAction) -> Result<()> {
        let distros = self.distros()?;
        let distro = distros.iter().find(|d| d.name == name);
        let distro =
            distro.ok_or_else(|| DomainError::Command(format!("Unknown engine: {name:?}")))?;
        let stop = action == VmAction::Stop;
        if stop && !distro.running {
            return Ok(());
        }
        let (ok, text) = self.host.wsl(&wsl::service_args(name, &action))?;
        // `start` fails where the boot of the distro has started Docker already.
        if !ok && !(action == VmAction::Start && self.docker_runs(name)) {
            return Err(DomainError::Command(
                if text.contains("unrecognized service")
                    || text.contains("docker.service not found")
                {
                    format!("Docker is not installed in {name}. Install Docker Engine there.")
                } else {
                    format!("“service docker” failed in {name}: {}", one_line(&text))
                },
            ));
        }
        if stop {
            self.host.end_keep_alive(name);
            Ok(())
        } else {
            self.host.keep_alive(name)
        }
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const LIST: &str = "  NAME        STATE           VERSION\n\
        * Ubuntu      Running         2\n\
        \x20 My Distro   Running         2\n\
        \x20 Off         Stopped         2\n";

    /// `dockerd` runs in Ubuntu only.
    struct Fake {
        list: (bool, &'static str),
        service: (bool, &'static str),
        desktop: bool,
        calls: Mutex<Vec<String>>,
    }

    impl Host for Fake {
        fn wsl(&self, args: &[&str]) -> Result<(bool, String)> {
            let (ok, text) = match args {
                ["-l", "-v"] => return Ok((self.list.0, self.list.1.into())),
                ["-d", distro, "--exec", "pidof", "dockerd"] => (*distro == "Ubuntu", ""),
                _ => self.service,
            };
            self.calls.lock().unwrap().push(args.join(" "));
            Ok((ok, text.into()))
        }
        fn has_distros(&self) -> bool {
            true
        }
        fn has_desktop(&self) -> bool {
            self.desktop
        }
        fn keep_alive(&self, distro: &str) -> Result<()> {
            self.calls.lock().unwrap().push(format!("keep {distro}"));
            Ok(())
        }
        fn end_keep_alive(&self, distro: &str) {
            self.calls.lock().unwrap().push(format!("end {distro}"));
        }
    }

    fn engines(list: (bool, &'static str), service: (bool, &'static str)) -> WindowsEngines<Fake> {
        WindowsEngines {
            host: Fake {
                list,
                service,
                desktop: false,
                calls: Mutex::default(),
            },
        }
    }

    fn calls(engines: &WindowsEngines<Fake>) -> Vec<String> {
        std::mem::take(&mut engines.host.calls.lock().unwrap())
    }

    #[test]
    fn lists_distros_without_starting_one() {
        let mut engines = engines((true, LIST), (true, ""));
        engines.host.desktop = true;
        let listed = engines.list_engines().unwrap();
        let got: Vec<_> = listed
            .iter()
            .map(|e| (&*e.name, e.status.clone(), e.controllable))
            .collect();
        let expected = [
            ("Ubuntu", VmStatus::Running, true),
            ("My Distro", VmStatus::Stopped, true),
            ("Off", VmStatus::Stopped, true),
            ("docker-desktop", VmStatus::Running, false),
        ];
        assert_eq!(got, expected);
        assert_eq!(listed[1].endpoint, Endpoint::Wsl("My Distro".into()));
        assert!(calls(&engines).iter().all(|call| !call.contains("Off")));
    }

    #[test]
    fn a_failed_listing_is_told_from_an_empty_one() {
        for text in [
            "no installed distributions",
            "No distribution.\r\nError code: Wsl/WSL_E_DEFAULT_DISTRO_NOT_FOUND",
        ] {
            let empty = engines((false, text), (true, ""));
            assert_eq!(empty.list_engines(), Err(DomainError::EngineNotFound));
        }
        let text = "Access is denied.\r\nError code: Wsl/Service/E_ACCESSDENIED";
        let mut failed = engines((false, text), (true, ""));
        let error = "Access is denied. Error code: Wsl/Service/E_ACCESSDENIED";
        assert_eq!(
            failed.list_engines(),
            Err(DomainError::Command(error.into()))
        );
        failed.host.desktop = true;
        assert_eq!(failed.list_engines().unwrap().len(), 1);
    }

    #[test]
    fn start_keeps_the_distro_up_until_stop() {
        let engines = engines((true, LIST), (true, ""));
        assert_eq!(engines.run("Off", VmAction::Start), Ok(()));
        let start = "-d Off -u root --exec service docker start";
        assert_eq!(calls(&engines), [start, "keep Off"]);
        assert_eq!(engines.run("Ubuntu", VmAction::Stop), Ok(()));
        let stop = "-d Ubuntu -u root --exec service docker stop";
        assert_eq!(calls(&engines), [stop, "end Ubuntu"]);
        // Would boot the distro.
        assert_eq!(engines.run("Off", VmAction::Stop), Ok(()));
        for unknown in ["docker-desktop", "default"] {
            assert!(engines.run(unknown, VmAction::Start).is_err());
        }
        assert_eq!(calls(&engines), [""; 0]);
    }

    #[test]
    fn failed_start_says_why() {
        let start = |text, name: &str| {
            let engines = engines((true, LIST), (false, text));
            let result = engines.run(name, VmAction::Start);
            let kept = calls(&engines).iter().any(|call| call.starts_with("keep"));
            assert_eq!(kept, result.is_ok());
            result.map_err(|e| e.to_string())
        };
        for missing in [
            "docker: unrecognized service\n",
            "Failed to start docker.service: Unit docker.service not found.\n",
        ] {
            assert!(
                start(missing, "Off")
                    .unwrap_err()
                    .contains("Install Docker Engine")
            );
        }
        let error = start("Job failed.\nSee logs.\n", "Off").unwrap_err();
        assert!(error.ends_with("Job failed. See logs."), "{error}");
        // It runs already.
        assert_eq!(start("fail", "Ubuntu"), Ok(()));
    }
}
