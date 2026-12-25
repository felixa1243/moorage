use std::path::Path;
use std::process::Stdio;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use std::{io, mem};

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::process::Command;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, timeout};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::w;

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
        // As the first instance, it cannot join a pipe that another program made under this name.
        let first = create(&name, true)?;
        let task = tokio::spawn(accept(name.clone(), first, serve));
        Ok(Self { name, task })
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Creates an instance of the pipe that only its owner can open. By default everyone on this
/// computer could, which starts a `wsl.exe` each time. Remote clients are rejected anyway.
fn create(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    // All rights, among them the one to create more instances, for the owner alone. That is the
    // user, or the administrators if Moorage runs elevated; its own token holds either.
    let sddl = w!("D:P(A;;GA;;;OW)");
    let mut descriptor = null_mut();
    // SAFETY: `sddl` ends with a NUL, and `descriptor` is valid for writing.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl,
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: `attributes` and its descriptor are valid during the call.
    let server = unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .create_with_security_attributes_raw(name, (&raw mut attributes).cast())
    };
    // SAFETY: allocated by the conversion, and not used after this.
    unsafe { LocalFree(descriptor) };
    server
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
            match create(&name, false) {
                Ok(next) => break next,
                Err(_) => sleep(RETRY).await,
            }
        };
        let client = mem::replace(&mut server, next);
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
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

    use tokio::io::{AsyncReadExt, AsyncWriteExt, copy, split};

    use super::*;

    const SOON: Duration = Duration::from_secs(20);

    /// The access list of the pipe, as SDDL.
    fn dacl(pipe: &NamedPipeServer) -> String {
        let mut descriptor = null_mut();
        let mut text = null_mut();
        // SAFETY: the handle is open, the outputs are valid, and each is freed once after use.
        unsafe {
            let error = GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            );
            assert_eq!(error, 0);
            let converted = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                null_mut(),
            );
            assert_ne!(converted, 0, "{}", io::Error::last_os_error());
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            LocalFree(descriptor);
            sddl
        }
    }

    #[tokio::test]
    async fn only_the_owner_may_open_any_instance() {
        let name = format!(r"\\.\pipe\moorage-test-{}", std::process::id());
        let first = create(&name, true).unwrap();
        let later = create(&name, false).unwrap();
        for pipe in [&first, &later] {
            let sddl = dacl(pipe);
            // One entry; the flags and the spelling of the rights are up to Windows.
            assert_eq!(sddl.matches('(').count(), 1, "{sddl}");
            assert!(sddl.contains("(A;;"), "{sddl}");
            assert!(sddl.ends_with(";;;OW)"), "{sddl}");
        }
        let _clients = [
            connect(Path::new(&name)).await.unwrap(),
            connect(Path::new(&name)).await.unwrap(),
        ];
        for pipe in [&first, &later] {
            timeout(SOON, pipe.connect())
                .await
                .expect("connected")
                .unwrap();
        }
        assert!(create(&name, true).is_err());
    }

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
