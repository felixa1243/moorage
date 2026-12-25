use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy, split};

/// The answer instead of Docker's when the user of the distro may not use its socket.
const DENIED: &str = "The user of this WSL distribution is not allowed to use Docker. Run \
     “sudo usermod -aG docker $USER” in it, then press Refresh.";

/// Connects a client to the standard streams of `docker system dial-stdio`, until either is gone.
pub async fn bridge(
    client: impl AsyncRead + AsyncWrite,
    mut stdin: impl AsyncWrite + Unpin,
    mut stdout: impl AsyncRead + Unpin,
    stderr: impl AsyncRead + Unpin,
) {
    let (mut requests, mut answers) = split(client);
    let up = async {
        let mut buffer = vec![0; 8 * 1024];
        let mut open = true;
        // A pipe has no half-close: at its end the client is gone.
        while let Ok(n @ 1..) = requests.read(&mut buffer).await {
            // On an error Docker is gone, but its last words may still be on their way.
            open =
                open && stdin.write_all(&buffer[..n]).await.is_ok() && stdin.flush().await.is_ok();
        }
    };
    let down = async {
        if matches!(copy(&mut stdout, &mut answers).await, Ok(0)) {
            let mut error = Vec::new();
            let _ = stderr.take(4096).read_to_end(&mut error).await;
            if super::wsl::decode(&error).contains("permission denied") {
                let answer = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{DENIED}",
                    DENIED.len()
                );
                let _ = answers.write_all(answer.as_bytes()).await;
            }
        }
    };
    tokio::select! {
        () = up => {}
        () = down => {}
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{duplex, empty, sink};
    use tokio::time::timeout;

    use super::*;

    const SOON: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn carries_both_ways_until_the_client_is_gone() {
        let (mut client, server) = duplex(64);
        let (stdin, mut docker_in) = duplex(64);
        let (stdout, mut docker_out) = duplex(64);
        let bridged = tokio::spawn(bridge(server, stdin, stdout, empty()));
        let mut got = [0; 4];
        client.write_all(b"ping").await.unwrap();
        docker_in.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ping");
        docker_out.write_all(b"pong").await.unwrap();
        client.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"pong");
        // Docker is silent, as while a log is followed.
        drop(client);
        timeout(SOON, bridged).await.expect("ends").unwrap();
        assert_eq!(docker_in.read(&mut got).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn docker_that_ends_closes_the_client() {
        let (mut client, server) = duplex(64);
        client.write_all(b"GET").await.unwrap();
        let bridged = bridge(server, sink(), &b"answer"[..], empty());
        timeout(SOON, bridged).await.expect("ends");
        let mut got = String::new();
        client.read_to_string(&mut got).await.unwrap();
        assert_eq!(got, "answer");
    }

    #[tokio::test]
    async fn missing_permission_is_explained() {
        let (mut client, server) = duplex(1024);
        client.write_all(b"GET").await.unwrap();
        // Its end was dropped: writing fails before the reason is read.
        let (stdin, _) = duplex(1);
        let stderr = &b"dial unix /var/run/docker.sock: connect: permission denied"[..];
        timeout(SOON, bridge(server, stdin, empty(), stderr))
            .await
            .expect("ends");
        let mut got = String::new();
        client.read_to_string(&mut got).await.unwrap();
        assert!(got.starts_with("HTTP/1.1 403 "), "{got}");
        assert!(got.contains("usermod -aG docker"), "{got}");
    }
}
