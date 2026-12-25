use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::process::Command;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, timeout};

use super::{bridge::bridge, host, wsl};

/// From `winerror.h`: every instance of the pipe has a client.
const ERROR_PIPE_BUSY: i32 = 231;
const RETRY: Duration = Duration::from_millis(50);
/// For `wsl.exe` to end by itself once its input is closed.
const GRACE: Duration = Duration::from_secs(5);

/// A named pipe whose every connection leads to Docker inside a distro. Dropping it ends them.
pub struct PipeServer {
    pub name: String,
    task: JoinHandle<()>,
}

impl PipeServer {
    /// Needs a Tokio runtime.
    pub fn for_distro(distro: &str) -> io::Result<Self> {
        let distro = distro.to_owned();
        Self::start(move |client| {
            let distro = distro.clone();
            async move {
                // Without an answer the client reports Docker as unreachable.
                let _ = serve(client, &distro).await;
            }
        })
    }

    fn start<F: Future<Output = ()> + Send + 'static>(
        serve: impl Fn(NamedPipeServer) -> F + Send + 'static,
    ) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!(r"\\.\pipe\moorage-{}-{number}", std::process::id());
        // Remote clients are rejected by default. As the first instance, it cannot join a pipe
        // that another program made under this name.
        let first = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&name)?;
        let task = tokio::spawn(accept(name.clone(), first, serve));
        Ok(Self { name, task })
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn accept<F: Future<Output = ()> + Send + 'static>(
    name: String,
    mut server: NamedPipeServer,
    serve: impl Fn(NamedPipeServer) -> F,
) {
    // Dropped with this task, which ends the connections.
    let mut clients = JoinSet::new();
    loop {
        let connected = tokio::select! {
            connected = server.connect() => connected,
            Some(_) = clients.join_next() => continue,
        };
        // Before the client is served: without a free instance the next one finds no pipe.
        let next = loop {
            match ServerOptions::new().create(&name) {
                Ok(next) => break next,
                Err(_) => sleep(RETRY).await,
            }
        };
        let client = std::mem::replace(&mut server, next);
        // An error means that the client has left already.
        if connected.is_ok() {
            clients.spawn(serve(client));
        }
    }
}

async fn serve(client: NamedPipeServer, distro: &str) -> io::Result<()> {
    // A distro that was shut down meanwhile must not be started by the next poll.
    let mut list = Command::from(host::hidden_wsl(&wsl::LIST));
    let listed = list.kill_on_drop(true).output().await?;
    let distros = wsl::parse_list(&wsl::decode(&listed.stdout));
    if !distros.iter().any(|d| d.running && d.name == distro) {
        return Ok(());
    }
    let mut child = Command::from(host::hidden_wsl(&wsl::dial_args(distro)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    if let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    {
        bridge(client, stdin, stdout, stderr).await;
    }
    // Its input is closed now, which ends Docker's side too. Otherwise it is killed on drop.
    let _ = timeout(GRACE, child.wait()).await;
    Ok(())
}

/// Connects to a named pipe, waiting for a free instance.
pub async fn connect(name: &Path) -> io::Result<NamedPipeClient> {
    loop {
        match ClientOptions::new().open(name) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => sleep(RETRY).await,
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, copy, split};

    use super::*;

    const SOON: Duration = Duration::from_secs(20);

    #[tokio::test]
    async fn serves_many_clients_and_ends_them_when_dropped() {
        let server = PipeServer::start(|client| async {
            let (mut read, mut write) = split(client);
            let _ = copy(&mut read, &mut write).await;
        })
        .unwrap();
        let name = std::path::PathBuf::from(&server.name);
        // All stay open, as followed logs do.
        let clients = (0..40u8).map(|i| {
            let name = name.clone();
            tokio::spawn(async move {
                let mut client = connect(&name).await.unwrap();
                client.write_all(&[i; 100]).await.unwrap();
                let mut echo = [0; 100];
                client.read_exact(&mut echo).await.unwrap();
                assert_eq!(echo, [i; 100]);
                client
            })
        });
        let clients: Vec<_> = clients.collect();
        let mut open = Vec::new();
        for client in clients {
            open.push(timeout(SOON, client).await.expect("served").unwrap());
        }
        drop(server);
        for mut client in open {
            let end = timeout(SOON, client.read(&mut [0; 1])).await;
            assert!(matches!(end.expect("closed"), Ok(0) | Err(_)));
        }
        assert!(connect(&name).await.is_err());
    }
}
