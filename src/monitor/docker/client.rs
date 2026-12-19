//! A sampling round uses at most two HTTP connections to the local daemon.
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use axum::body::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::Request;
use hyper::client::conn::http1::SendRequest;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout_at};

pub(super) struct Client<'a> {
    socket: &'a Path,
    deadline: Instant,
    connection: Option<Connection>,
}

struct Connection {
    sender: SendRequest<Empty<Bytes>>,
    driver: JoinHandle<Result<(), hyper::Error>>,
}

impl Connection {
    #[cfg(unix)]
    async fn open(path: &Path) -> Result<Self> {
        let socket = tokio::net::UnixStream::connect(path)
            .await
            .with_context(|| format!("connect to Docker socket {}", path.display()))?;
        let (sender, driver) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(socket)).await?;
        Ok(Self {
            sender,
            driver: tokio::spawn(driver),
        })
    }

    #[cfg(not(unix))]
    async fn open(_: &Path) -> Result<Self> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Docker monitoring requires a Unix domain socket",
        )
        .into())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

impl<'a> Client<'a> {
    pub(super) fn new(socket: &'a Path, deadline: Instant) -> Self {
        Self {
            socket,
            deadline,
            connection: None,
        }
    }

    pub(super) async fn get(&mut self, path: &str, limit: usize) -> Result<Bytes> {
        let deadline = self
            .deadline
            .min(Instant::now() + Duration::from_millis(1500));
        timeout_at(deadline, self.request(path, limit))
            .await
            .context("Docker API request timed out")?
    }

    async fn request(&mut self, path: &str, limit: usize) -> Result<Bytes> {
        // Keep only fully consumed, successful connections. A timeout immediately
        // drops the driver and its socket rather than leaving an orphaned task.
        let mut conn = match self.connection.take() {
            Some(conn) if !conn.sender.is_closed() => conn,
            _ => Connection::open(self.socket).await?,
        };
        let request = Request::get(path)
            .header("Host", "localhost")
            .body(Empty::new())?;
        conn.sender.ready().await?;
        let response = conn.sender.send_request(request).await?;
        ensure!(
            response.status().is_success(),
            "Docker API returned {}",
            response.status()
        );
        let body = Limited::new(response.into_body(), limit)
            .collect()
            .await
            .map_err(anyhow::Error::from_boxed)?
            .to_bytes();
        self.connection = Some(conn);
        Ok(body)
    }
}
