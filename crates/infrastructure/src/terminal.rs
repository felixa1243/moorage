//! What the terminal launchers of all OSes share.

use std::process::{Command, Stdio};
#[cfg(unix)]
use std::{
    fs,
    path::{Path, PathBuf},
};

use domain::{DomainError, LogEntry, LogSource, LogStream, Result, TerminalJob};
#[cfg(unix)]
use domain::{Endpoint, Terminal};
use futures_util::stream::{self, StreamExt as _};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, BufReader};

use crate::mapping::parse_log_chunk;
#[cfg(unix)]
use crate::paths;

/// Prefers bash inside the container.
pub const SHELL: &str = "if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi";

/// What follows `docker -H <engine>` to do `job`.
pub fn docker_args(job: &TerminalJob) -> Result<Vec<String>> {
    let args = match job {
        TerminalJob::Shell(id) => {
            check_container_id(id)?;
            ["exec", "-it", id, "/bin/sh", "-c", SHELL]
                .map(String::from)
                .into()
        }
        TerminalJob::Rebuild(compose) => {
            // The names come from container labels; Compose names follow the same rule as ids.
            check_container_id(&compose.project)?;
            check_container_id(&compose.service)?;
            let mut args: Vec<String> = [
                "compose",
                "--project-name",
                &compose.project,
                "--project-directory",
                &compose.directory,
            ]
            .map(String::from)
            .into();
            for (option, files) in [
                ("--env-file", &compose.env_files),
                ("--file", &compose.files),
            ] {
                for file in files {
                    args.extend([option.to_string(), file.clone()]);
                }
            }
            // `--no-deps`: the services it depends on are left as they are.
            let up = ["up", "--detach", "--build", "--force-recreate", "--no-deps"];
            args.extend(up.map(String::from));
            args.push(compose.service.clone());
            args
        }
    };
    Ok(args)
}

/// `docker` against the engine at `endpoint`, with a `PATH` on which it finds its helpers.
#[cfg(unix)]
pub fn docker_command(dirs: &[PathBuf], endpoint: &Endpoint, job: &TerminalJob) -> Result<Command> {
    let Endpoint::Unix(socket) = endpoint else {
        return Err(DomainError::Command(format!(
            "No Docker command for {endpoint:?} here."
        )));
    };
    let docker = paths::find_binary("docker", dirs)
        .ok_or_else(|| DomainError::Command("The docker command was not found.".into()))?;
    let mut command = Command::new(docker);
    command
        .arg("-H")
        .arg(format!("unix://{}", utf8(socket)?))
        .args(docker_args(job)?);
    // A Finder launch has a `PATH` without the credential helpers a build may need.
    // shortcut: variables exported in a shell profile are not seen then, so Compose reads them as
    // blank; run through the login shell if compose files need them.
    if let Ok(path) = std::env::join_paths(dirs) {
        command.env("PATH", path);
    }
    Ok(command)
}

/// Runs `command` without a terminal: the lines of both its outputs, then an error if it failed.
/// Dropping the stream stops it.
pub fn stream(command: Result<Command>) -> LogStream {
    let start = async move {
        let failed = |e: std::io::Error| DomainError::Command(format!("Could not run docker: {e}"));
        let spawned = command.and_then(|command| {
            let mut command = tokio::process::Command::from(command);
            // Its own group, so that stopping also reaches the plugin `docker` starts.
            #[cfg(unix)]
            command.process_group(0);
            command
                // A question gets no answer, which Compose takes as no.
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(cfg!(not(unix)))
                .spawn()
                .map_err(failed)
        });
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => return stream::iter([Err(error)]).boxed(),
        };
        let out = lines(child.stdout.take());
        let err = lines(child.stderr.take());
        let group = Group(child.id());
        let end = stream::once(async move {
            let mut group = group;
            let status = child.wait().await;
            // Ended: its id may be another's by now.
            group.0 = None;
            match status {
                Ok(status) if status.success() => None,
                Ok(status) => Some(Err(DomainError::Command(format!(
                    "docker compose failed: {status}"
                )))),
                Err(error) => Some(Err(failed(error))),
            }
        });
        let end = end.filter_map(std::future::ready);
        stream::select(out, err).chain(end).boxed()
    };
    stream::once(start).flatten().boxed()
}

/// Ends the process group of a command that is still running.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(id) = self.0 {
            let group = format!("-{id}");
            let _ = Command::new("kill").args(["-TERM", "--", &group]).status();
        }
    }
}

fn lines(
    pipe: Option<impl AsyncRead + Unpin + Send + 'static>,
) -> impl futures_util::Stream<Item = Result<LogEntry>> + Send {
    let lines = pipe.map(|pipe| BufReader::new(pipe).split(b'\n'));
    stream::unfold(lines, |mut lines| async move {
        let line = lines.as_mut()?.next_segment().await.ok()??;
        // Compose reports its progress on standard error, so neither output means trouble.
        Some((Ok(parse_log_chunk(LogSource::Stdout, &line)), lines))
    })
}

/// Rejects what docker or a shell could read as anything but an id.
pub fn check_container_id(id: &str) -> Result<()> {
    let valid = id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if valid {
        Ok(())
    } else {
        Err(DomainError::Command(format!(
            "Invalid container id: {id:?}"
        )))
    }
}

#[cfg(unix)]
pub fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| DomainError::Command(format!("Path is not UTF-8: {path:?}")))
}

/// The choice saved in `settings`, if it is one of `available`.
#[cfg(unix)]
pub fn saved(settings: &Path, available: &[Terminal]) -> Option<Terminal> {
    let name = fs::read_to_string(settings).unwrap_or_default();
    let mut terminals = available.iter().copied();
    terminals.find(|t| t.name() == name.trim())
}

#[cfg(unix)]
pub fn save(settings: &Path, terminal: Terminal) -> Result<()> {
    let dir = settings.parent().map_or(Ok(()), fs::create_dir_all);
    dir.and_then(|()| fs::write(settings, terminal.name()))
        .map_err(|e| DomainError::Command(format!("Could not save the terminal choice: {e}")))
}

/// Reports a terminal that fails at once. One that does not may run until its window closes, so
/// it is left alone.
#[cfg(not(target_os = "macos"))]
pub fn settle(mut child: std::process::Child) -> std::result::Result<(), String> {
    for _ in 0..10 {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(status.to_string()),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(error) => return Err(error.to_string()),
        }
    }
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use domain::ComposeService;

    use super::*;

    fn rebuild(service: &str) -> Result<Vec<String>> {
        docker_args(&TerminalJob::Rebuild(ComposeService {
            project: "shop".into(),
            service: service.into(),
            directory: "/srv/my shop".into(),
            files: vec!["/srv/my shop/a.yml".into()],
            env_files: vec!["/srv/my shop/prod.env".into()],
        }))
    }

    #[cfg(unix)]
    fn sh(script: &str) -> LogStream {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", script]);
        stream(Ok(command))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stream_gives_both_outputs_and_then_the_failure() {
        let items: Vec<_> = sh("echo out; echo err >&2; exit 3").collect().await;
        let mut lines: Vec<_> = items[..2]
            .iter()
            .map(|item| item.as_ref().unwrap().message.clone())
            .collect();
        lines.sort();
        assert_eq!(lines, ["err", "out"]);
        let failed = DomainError::Command("docker compose failed: exit status: 3".into());
        assert_eq!(items[2..], [Err(failed)]);
        assert_eq!(sh("true").collect::<Vec<_>>().await, []);
    }

    /// `docker` runs Compose as a child, which must end too.
    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_the_stream_stops_the_whole_process_group() {
        let mut output = sh("sleep 30 & echo $!; wait");
        let child = output.next().await.unwrap().unwrap().message;
        let alive = || {
            let mut kill = std::process::Command::new("kill");
            let status = kill.args(["-0", &child]).stderr(Stdio::null()).status();
            status.unwrap().success()
        };
        assert!(alive());
        drop(output);
        for _ in 0..100 {
            if !alive() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("still running");
    }

    #[test]
    fn rebuild_builds_and_replaces_one_service() {
        let expected = "compose|--project-name|shop|--project-directory|/srv/my shop\
                        |--env-file|/srv/my shop/prod.env|--file|/srv/my shop/a.yml\
                        |up|--detach|--build|--force-recreate|--no-deps|web";
        assert_eq!(rebuild("web").unwrap().join("|"), expected);
        for service in ["--volumes", "a b", "", "$(id)"] {
            assert!(rebuild(service).is_err(), "{service:?}");
        }
    }
}
