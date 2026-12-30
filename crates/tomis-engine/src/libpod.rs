//! Podman's own API, for what Docker's doesn't have.

use std::time::Duration;

use http_body_util::{BodyExt as _, Full};
pub use hyper::Method;
use hyper::body::Bytes;
use hyper::header::{CONTENT_TYPE, HOST};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::discovery::Endpoint;
use crate::{Error, Result};

/// Any Podman since 4.0 answers to this version.
const VERSION: &str = "v4.0.0";
/// Stopping a pod gives each container ten seconds to finish.
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
struct Failure {
    message: String,
}

/// Sends a request to a path such as `/pods/json` and returns the answer.
pub async fn request(
    endpoint: &Endpoint,
    method: Method,
    path: &str,
    body: Option<String>,
) -> Result<Bytes> {
    let work = async {
        match endpoint {
            #[cfg(unix)]
            Endpoint::Unix(socket) => {
                let stream = tokio::net::UnixStream::connect(socket).await;
                send(stream.map_err(unreachable)?, method, path, body).await
            }
            #[cfg(windows)]
            Endpoint::NamedPipe(pipe) => send(open_pipe(pipe).await?, method, path, body).await,
            _ => Err(Error::Connection(format!(
                "{endpoint} doesn't work on this system"
            ))),
        }
    };
    tokio::time::timeout(TIMEOUT, work)
        .await
        .map_err(|_| Error::Connection("Podman isn't responding".to_owned()))?
}

/// A pipe takes one client at a time and is briefly busy in between.
#[cfg(windows)]
async fn open_pipe(pipe: &str) -> Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let options = tokio::net::windows::named_pipe::ClientOptions::new();
    loop {
        match options.open(pipe) {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            opened => return opened.map_err(unreachable),
        }
    }
}

async fn send(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    method: Method,
    path: &str,
    body: Option<String>,
) -> Result<Bytes> {
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(unreachable)?;
    let request = Request::builder()
        .method(method)
        .uri(format!("/{VERSION}/libpod{path}"))
        .header(HOST, "localhost")
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .map_err(unreachable)?;
    let exchange = async {
        let response = sender.send_request(request).await?;
        let status = response.status();
        Ok((status, response.into_body().collect().await?.to_bytes()))
    };
    // The connection has to be driven for the answer to arrive.
    let (status, body) = tokio::select! {
        answer = exchange => answer.map_err(|error: hyper::Error| unreachable(error))?,
        Err(error) = connection => return Err(unreachable(error)),
    };
    // Podman answers 304 when there's nothing to do.
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        return Ok(body);
    }
    Err(Error::Engine {
        status: status.as_u16(),
        message: serde_json::from_slice::<Failure>(&body).map_or_else(
            |_| format!("Podman answered {status}"),
            |failure| failure.message,
        ),
    })
}

fn unreachable(error: impl std::error::Error) -> Error {
    Error::Connection(crate::describe(&error))
}

/// Makes a name safe to be a part of a path.
pub fn escape(name: &str) -> String {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte);
    name.bytes()
        .map(|byte| match byte {
            byte if is_plain(byte) => char::from(byte).to_string(),
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_change_the_path() {
        assert_eq!(escape("my_pod-1.a"), "my_pod-1.a");
        assert_eq!(escape("../x?force=true"), "..%2Fx%3Fforce%3Dtrue");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn answers_and_failures_are_told_apart() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let folder = tempfile::tempdir().expect("temp dir");
        let socket = folder.path().join("podman.sock");
        let listener = tokio::net::UnixListener::bind(&socket).expect("listen");
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for answer in [
                "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n[]",
                "HTTP/1.1 304 Not Modified\r\n\r\n",
                "HTTP/1.1 404 Not Found\r\ncontent-length: 22\r\n\r\n{\"message\":\"no such\"}\n",
                "HTTP/1.1 500 Oops\r\ncontent-length: 4\r\n\r\noops",
            ] {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut request = [0; 1024];
                let length = stream.read(&mut request).await.expect("read");
                requests.push(String::from_utf8_lossy(&request[..length]).into_owned());
                stream.write_all(answer.as_bytes()).await.expect("answer");
            }
            requests
        });
        let endpoint = Endpoint::Unix(socket);
        let ask = |path| request(&endpoint, Method::GET, path, None);
        assert_eq!(ask("/pods/json").await.expect("an answer").as_ref(), b"[]");
        assert!(
            ask("/pods/a/start")
                .await
                .expect("nothing to do")
                .is_empty()
        );
        let missing = ask("/pods/b/start").await.expect_err("missing");
        assert_eq!(missing.to_string(), "no such");
        let broken = ask("/pods/c/start").await.expect_err("broken");
        assert!(broken.to_string().contains("500"), "{broken}");
        let requests = server.await.expect("the server doesn't panic");
        assert!(
            requests[0].starts_with("GET /v4.0.0/libpod/pods/json HTTP/1.1\r\n"),
            "{}",
            requests[0]
        );
    }
}
