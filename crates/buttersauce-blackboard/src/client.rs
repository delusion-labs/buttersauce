//! Pub/sub client for the BUTTERSAUCE blackboard Unix socket.

use std::path::{Path, PathBuf};
use std::time::Duration;

use buttersauce_events::{ButtersauceEvent, BusOp, SCHEMA_VERSION};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::BlackboardError;

#[derive(Debug)]
pub struct BlackboardClient {
    sock: PathBuf,
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
    pub peer_id: String,
    pub hello: BusOp,
}

impl BlackboardClient {
    pub async fn connect(sock: impl Into<PathBuf>) -> Result<Self, BlackboardError> {
        let sock = sock.into();
        let stream = timeout(Duration::from_secs(2), UnixStream::connect(&sock))
            .await
            .map_err(|_| {
                BlackboardError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "connect timeout",
                ))
            })??;
        let (reader, writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let mut line = String::new();
        timeout(Duration::from_secs(2), reader.read_line(&mut line))
            .await
            .map_err(|_| {
                BlackboardError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "hello timeout",
                ))
            })??;
        let hello: BusOp = serde_json::from_str(line.trim())?;
        let peer_id = match &hello {
            BusOp::Hello { peer_id, v, .. } => {
                if *v != SCHEMA_VERSION {
                    return Err(BlackboardError::Protocol(format!(
                        "schema mismatch: got {v}, want {SCHEMA_VERSION}"
                    )));
                }
                peer_id.clone().unwrap_or_else(|| "unknown".into())
            }
            other => {
                return Err(BlackboardError::Protocol(format!(
                    "expected hello, got {other:?}"
                )));
            }
        };
        Ok(Self {
            sock,
            reader,
            writer,
            peer_id,
            hello,
        })
    }

    pub fn sock_path(&self) -> &Path {
        &self.sock
    }

    pub async fn send(&mut self, op: &BusOp) -> Result<(), BlackboardError> {
        let mut buf = serde_json::to_vec(op)?;
        buf.push(b'\n');
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn recv_op(&mut self) -> Result<BusOp, BlackboardError> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).await?;
        if n == 0 {
            return Err(BlackboardError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed",
            )));
        }
        Ok(serde_json::from_str(line.trim())?)
    }

    pub async fn ping(&mut self) -> Result<f64, BlackboardError> {
        let ts = chrono_ts();
        self.send(&BusOp::Ping { ts: Some(ts) }).await?;
        loop {
            match self.recv_op().await? {
                BusOp::Pong { ts } => return Ok(ts),
                BusOp::Event { .. } | BusOp::Subscribed { .. } => continue,
                other => {
                    return Err(BlackboardError::Protocol(format!(
                        "expected pong, got {other:?}"
                    )));
                }
            }
        }
    }

    pub async fn subscribe(&mut self, role: Option<&str>) -> Result<String, BlackboardError> {
        self.send(&BusOp::Sub {
            role: role.map(|s| s.to_string()),
        })
        .await?;
        loop {
            match self.recv_op().await? {
                BusOp::Subscribed { peer_id, .. } => return Ok(peer_id),
                BusOp::Event { .. } => continue,
                other => {
                    return Err(BlackboardError::Protocol(format!(
                        "expected subscribed, got {other:?}"
                    )));
                }
            }
        }
    }

    pub async fn publish(&mut self, event: ButtersauceEvent) -> Result<(), BlackboardError> {
        self.send(&BusOp::Pub { event }).await
    }

    /// Authenticate with shared secret when `BUTTERSAUCE_BUS_SECRET` is set on the server.
    pub async fn auth(&mut self, secret: &str) -> Result<(), BlackboardError> {
        self.send(&BusOp::Auth {
            secret: secret.into(),
        })
        .await?;
        loop {
            match self.recv_op().await? {
                BusOp::AuthOk { .. } => return Ok(()),
                BusOp::AuthDenied { message } => {
                    return Err(BlackboardError::Protocol(format!("auth denied: {message}")));
                }
                BusOp::Event { .. } | BusOp::Subscribed { .. } => continue,
                other => {
                    return Err(BlackboardError::Protocol(format!(
                        "expected auth_ok, got {other:?}"
                    )));
                }
            }
        }
    }

    pub async fn recent(&mut self, limit: usize) -> Result<Vec<ButtersauceEvent>, BlackboardError> {
        self.send(&BusOp::Recent { limit }).await?;
        loop {
            match self.recv_op().await? {
                BusOp::RecentReply { events } => return Ok(events),
                BusOp::Event { .. } | BusOp::Subscribed { .. } => continue,
                other => {
                    return Err(BlackboardError::Protocol(format!(
                        "expected recent_reply, got {other:?}"
                    )));
                }
            }
        }
    }

    pub async fn status(&mut self) -> Result<BusOp, BlackboardError> {
        self.send(&BusOp::Status).await?;
        loop {
            match self.recv_op().await? {
                s @ BusOp::StatusReply { .. } => return Ok(s),
                BusOp::Event { .. } | BusOp::Subscribed { .. } => continue,
                other => {
                    return Err(BlackboardError::Protocol(format!(
                        "expected status_reply, got {other:?}"
                    )));
                }
            }
        }
    }

    pub async fn lease_acquire(
        &mut self,
        resource: &str,
        holder: &str,
        ttl_ms: u64,
    ) -> Result<BusOp, BlackboardError> {
        self.send(&BusOp::LeaseAcquire {
            resource: resource.into(),
            holder: holder.into(),
            ttl_ms,
        })
        .await?;
        loop {
            match self.recv_op().await? {
                r @ BusOp::LeaseReply { .. } => return Ok(r),
                BusOp::Event { .. } => continue,
                other => {
                    return Err(BlackboardError::Protocol(format!(
                        "expected lease_reply, got {other:?}"
                    )));
                }
            }
        }
    }

    pub async fn lease_release(&mut self, lease_id: &str) -> Result<BusOp, BlackboardError> {
        self.send(&BusOp::LeaseRelease {
            lease_id: lease_id.into(),
        })
        .await?;
        loop {
            match self.recv_op().await? {
                r @ BusOp::LeaseReply { .. } => return Ok(r),
                BusOp::Event { .. } => continue,
                other => {
                    return Err(BlackboardError::Protocol(format!(
                        "expected lease_reply, got {other:?}"
                    )));
                }
            }
        }
    }

    /// Spawn a reader task that forwards `Event` frames to a channel.
    pub fn into_event_stream(self) -> (ClientWriter, mpsc::Receiver<ButtersauceEvent>) {
        let (tx, rx) = mpsc::channel(128);
        let mut reader = self.reader;
        tokio::spawn(async move {
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        if let Ok(BusOp::Event { event }) = serde_json::from_str(line.trim()) {
                            if tx.send(event).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        (
            ClientWriter {
                writer: self.writer,
                peer_id: self.peer_id,
            },
            rx,
        )
    }
}

pub struct ClientWriter {
    writer: tokio::net::unix::OwnedWriteHalf,
    pub peer_id: String,
}

impl ClientWriter {
    pub async fn send(&mut self, op: &BusOp) -> Result<(), BlackboardError> {
        let mut buf = serde_json::to_vec(op)?;
        buf.push(b'\n');
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn publish(&mut self, event: ButtersauceEvent) -> Result<(), BlackboardError> {
        self.send(&BusOp::Pub { event }).await
    }
}

fn chrono_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}
