//! BUTTERSAUCE blackboard — Tokio Unix socket NDJSON pub/sub with leases, budgets, PEERCRED + secret auth.
//! Default path: `~/buttersauce/run/buttersauce.sock`.

mod budget;
mod client;
mod lease;
mod peercred;

pub use budget::BudgetBook;
pub use client::{BlackboardClient, ClientWriter};
pub use lease::{LeaseRecord, LeaseTable};
pub use peercred::{peer_cred_of_stream, PeerCred};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use buttersauce_events::{ButtersauceEvent, BusOp, SCHEMA_VERSION};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, Mutex, RwLock};
use tracing::{info, warn};
use uuid::Uuid;

const RING_MAX: usize = 200;
const BROADCAST_CAP: usize = 512;

#[derive(Debug, thiserror::Error)]
pub enum BlackboardError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("server already running")]
    AlreadyRunning,
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("unauthorized")]
    Unauthorized,
}

#[derive(Clone)]
pub struct Blackboard {
    sock: PathBuf,
    inner: Arc<Inner>,
}

struct PeerMeta {
    role: String,
    uid: Option<u32>,
    pid: Option<i32>,
    authenticated: bool,
}

struct Inner {
    ring: Mutex<Vec<ButtersauceEvent>>,
    tx: broadcast::Sender<ButtersauceEvent>,
    running: RwLock<bool>,
    peers: Mutex<HashMap<String, PeerMeta>>,
    leases: Mutex<LeaseTable>,
    budgets: Mutex<BudgetBook>,
    started: Instant,
    /// Shared secret (BUTTERSAUCE_BUS_SECRET). Empty = auth optional (PEERCRED still recorded).
    bus_secret: String,
    /// When set, reject peers whose uid is not in this set (comma-separated BUTTERSAUCE_BUS_ALLOW_UIDS).
    allow_uids: Option<Vec<u32>>,
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.is_empty() || ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_bus_secret_env() -> String {
    match std::env::var("BUTTERSAUCE_BUS_SECRET") {
        Ok(s) => s.trim().to_string(),
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(err) => {
            warn!(%err, "BUTTERSAUCE_BUS_SECRET is not valid UTF-8; treating as unset");
            String::new()
        }
    }
}

impl Blackboard {
    pub fn new(sock: impl Into<PathBuf>) -> Self {
        let bus_secret = read_bus_secret_env();
        Self::with_secret(sock, bus_secret)
    }

    pub fn with_secret(sock: impl Into<PathBuf>, bus_secret: impl Into<String>) -> Self {
        let bus_secret = bus_secret.into().trim().to_string();
        let allow_uids = std::env::var_os("BUTTERSAUCE_BUS_ALLOW_UIDS")
            .and_then(|v| v.into_string().map(Some).unwrap_or(None))
            .map(|s| {
                s.split(',')
                    .filter_map(|p| p.trim().parse::<u32>().map(Some).unwrap_or(None))
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty());
        let (tx, _) = broadcast::channel(BROADCAST_CAP);
        Self {
            sock: sock.into(),
            inner: Arc::new(Inner {
                ring: Mutex::new(Vec::with_capacity(RING_MAX)),
                tx,
                running: RwLock::new(false),
                peers: Mutex::new(HashMap::new()),
                leases: Mutex::new(LeaseTable::new()),
                budgets: Mutex::new(BudgetBook::phase_a_defaults()),
                started: Instant::now(),
                bus_secret,
                allow_uids,
            }),
        }
    }

    pub fn default_sock() -> PathBuf {
        directories::UserDirs::new()
            .map(|u| u.home_dir().join("buttersauce/run/buttersauce.sock"))
            .unwrap_or_else(|| PathBuf::from("/tmp/buttersauce.sock"))
    }

    pub fn sock_path(&self) -> &Path {
        &self.sock
    }

    pub fn auth_required(&self) -> bool {
        !self.inner.bus_secret.is_empty()
    }

    pub fn uptime_ms(&self) -> u64 {
        self.inner.started.elapsed().as_millis() as u64
    }

    pub async fn emit(&self, event: ButtersauceEvent) {
        {
            let mut budgets = self.inner.budgets.lock().await;
            if let Err(budget_ev) = budgets.try_consume("pubsub_events_per_min", 1) {
                warn!(event = ?budget_ev, "blackboard pubsub_events_per_min budget exhausted");
            }
        }
        {
            let mut ring = self.inner.ring.lock().await;
            ring.push(event.clone());
            if ring.len() > RING_MAX {
                let overflow = ring.len() - RING_MAX;
                ring.drain(0..overflow);
            }
        }
        if let Err(err) = self.inner.tx.send(event) {
            tracing::trace!(event = ?err.0, "broadcast event had zero active subscribers");
        }
    }

    pub async fn recent(&self, limit: usize) -> Vec<ButtersauceEvent> {
        let ring = self.inner.ring.lock().await;
        let start = ring.len().saturating_sub(limit);
        ring[start..].to_vec()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ButtersauceEvent> {
        self.inner.tx.subscribe()
    }

    pub async fn peer_count(&self) -> usize {
        self.inner.peers.lock().await.len()
    }

    pub async fn status_reply(&self) -> BusOp {
        {
            let mut leases = self.inner.leases.lock().await;
            for ev in leases.purge_expired() {
                drop(leases);
                self.emit(ev).await;
                leases = self.inner.leases.lock().await;
            }
        }
        let peers = self.inner.peers.lock().await.len();
        let ring = self.inner.ring.lock().await.len();
        let leases = self.inner.leases.lock().await.len();
        let budgets = self.inner.budgets.lock().await.snapshot_json();
        BusOp::StatusReply {
            ok: true,
            schema: SCHEMA_VERSION,
            sock: self.sock.display().to_string(),
            peers,
            ring,
            leases,
            budgets,
            uptime_ms: self.uptime_ms(),
            auth_required: self.auth_required(),
            features: vec![
                "pubsub".into(),
                "leases".into(),
                "budgets".into(),
                "peercred".into(),
                "shared_secret".into(),
                "ring".into(),
            ],
        }
    }

    pub async fn serve(self: Arc<Self>) -> Result<(), BlackboardError> {
        {
            let mut running = self.inner.running.write().await;
            if *running {
                return Err(BlackboardError::AlreadyRunning);
            }
            *running = true;
        }

        if let Some(parent) = self.sock.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        match tokio::fs::remove_file(&self.sock).await {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(BlackboardError::Io(err)),
        }

        let listener = UnixListener::bind(&self.sock)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&self.sock, perms)?;
        }

        info!(
            sock = %self.sock.display(),
            auth_required = self.auth_required(),
            "blackboard listening"
        );
        self.emit(ButtersauceEvent::blackboard_online(
            self.sock.display().to_string(),
        ))
        .await;

        {
            let bb = Arc::clone(&self);
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
                loop {
                    tick.tick().await;
                    let expired = {
                        let mut leases = bb.inner.leases.lock().await;
                        leases.purge_expired()
                    };
                    for ev in expired {
                        bb.emit(ev).await;
                    }
                }
            });
        }

        loop {
            let (stream, _) = listener.accept().await?;
            let bb = Arc::clone(&self);
            tokio::spawn(async move {
                if let Err(e) = bb.handle_client(stream).await {
                    warn!(error = %e, "client session ended");
                }
            });
        }
    }

    async fn handle_client(self: Arc<Self>, stream: UnixStream) -> Result<(), BlackboardError> {
        let cred = peer_cred_of_stream(&stream);
        if let (Some(allow), Some(c)) = (&self.inner.allow_uids, cred) {
            if !allow.contains(&c.uid) {
                warn!(
                    uid = c.uid,
                    "peer uid not in BUTTERSAUCE_BUS_ALLOW_UIDS — dropping"
                );
                return Err(BlackboardError::Unauthorized);
            }
        }

        let peer_id = Uuid::new_v4().to_string();
        let (reader, mut writer) = stream.into_split();
        let mut lines = BufReader::new(reader).lines();

        let auth_required = self.auth_required();
        {
            let meta = PeerMeta {
                role: "anonymous".into(),
                uid: cred.map(|c| c.uid),
                pid: cred.map(|c| c.pid),
                authenticated: !auth_required,
            };
            info!(
                peer = %peer_id,
                role = %meta.role,
                uid = ?meta.uid,
                pid = ?meta.pid,
                authenticated = meta.authenticated,
                "peer connected"
            );
            let mut peers = self.inner.peers.lock().await;
            peers.insert(peer_id.clone(), meta);
        }

        let hello = BusOp::Hello {
            sock: self.sock.display().to_string(),
            v: SCHEMA_VERSION,
            ts: chrono_ts(),
            peer_id: Some(peer_id.clone()),
            peer_uid: cred.map(|c| c.uid),
            peer_gid: cred.map(|c| c.gid),
            peer_pid: cred.map(|c| c.pid),
            auth_required,
        };
        write_line(&mut writer, &hello).await?;

        self.emit(ButtersauceEvent::ClientJoined {
            ts: jiff::Timestamp::now(),
            peer_id: peer_id.clone(),
            role: "anonymous".into(),
            uid: cred.map(|c| c.uid),
            pid: cred.map(|c| c.pid),
        })
        .await;

        let mut rx = self.subscribe();
        let writer = Arc::new(Mutex::new(writer));
        let writer_fwd = Arc::clone(&writer);
        let fwd = tokio::spawn(async move {
            while let Ok(event) = rx.recv().await {
                let op = BusOp::Event { event };
                let mut w = writer_fwd.lock().await;
                if write_line(&mut *w, &op).await.is_err() {
                    break;
                }
            }
        });

        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            let op: BusOp = match serde_json::from_str(&line) {
                Ok(o) => o,
                Err(e) => {
                    warn!(error = %e, "bad client frame");
                    let mut w = writer.lock().await;
                    if let Err(write_err) = write_line(
                        &mut *w,
                        &BusOp::Error {
                            message: format!("bad json: {e}"),
                        },
                    )
                    .await
                    {
                        warn!(error = %write_err, peer = %peer_id, "failed sending bad-json error; closing peer");
                        break;
                    }
                    continue;
                }
            };

            // Enforce auth for mutating / privileged ops when secret configured.
            if auth_required {
                let authed = {
                    let peers = self.inner.peers.lock().await;
                    peers
                        .get(&peer_id)
                        .map(|p| p.authenticated)
                        .unwrap_or(false)
                };
                let needs_auth = matches!(
                    op,
                    BusOp::Pub { .. }
                        | BusOp::LeaseAcquire { .. }
                        | BusOp::LeaseRenew { .. }
                        | BusOp::LeaseRelease { .. }
                );
                if needs_auth && !authed {
                    let mut w = writer.lock().await;
                    write_line(
                        &mut *w,
                        &BusOp::AuthDenied {
                            message: "auth required before this op".into(),
                        },
                    )
                    .await?;
                    continue;
                }
            }

            match op {
                BusOp::Auth { secret } => {
                    let ok = !auth_required || constant_time_eq(&secret, &self.inner.bus_secret);
                    {
                        let mut peers = self.inner.peers.lock().await;
                        if let Some(p) = peers.get_mut(&peer_id) {
                            p.authenticated = ok || !auth_required;
                        }
                    }
                    let mut w = writer.lock().await;
                    if ok || !auth_required {
                        write_line(
                            &mut *w,
                            &BusOp::AuthOk {
                                peer_id: peer_id.clone(),
                            },
                        )
                        .await?;
                    } else {
                        write_line(
                            &mut *w,
                            &BusOp::AuthDenied {
                                message: "bad secret".into(),
                            },
                        )
                        .await?;
                    }
                }
                BusOp::Ping { .. } => {
                    let mut w = writer.lock().await;
                    write_line(&mut *w, &BusOp::Pong { ts: chrono_ts() }).await?;
                }
                BusOp::Pub { event } => {
                    self.emit(event).await;
                }
                BusOp::Sub { role } => {
                    let role = role.unwrap_or_else(|| "subscriber".into());
                    {
                        let mut peers = self.inner.peers.lock().await;
                        if let Some(p) = peers.get_mut(&peer_id) {
                            p.role = role.clone();
                        }
                    }
                    let mut w = writer.lock().await;
                    write_line(
                        &mut *w,
                        &BusOp::Subscribed {
                            ts: chrono_ts(),
                            peer_id: peer_id.clone(),
                        },
                    )
                    .await?;
                }
                BusOp::Recent { limit } => {
                    let events = self.recent(limit.min(RING_MAX)).await;
                    let mut w = writer.lock().await;
                    write_line(&mut *w, &BusOp::RecentReply { events }).await?;
                }
                BusOp::LeaseAcquire {
                    resource,
                    holder,
                    ttl_ms,
                } => {
                    let reply = {
                        let limit = {
                            let budgets = self.inner.budgets.lock().await;
                            budgets
                                .snapshot_json()
                                .get("leases_held")
                                .and_then(|v| v.get("limit"))
                                .and_then(|v| v.as_u64())
                                .unwrap_or(16)
                        };
                        let mut leases = self.inner.leases.lock().await;
                        if (leases.len() as u64) >= limit
                            && !leases
                                .snapshot()
                                .iter()
                                .any(|r| r.resource == resource && r.holder == holder)
                        {
                            BusOp::LeaseReply {
                                ok: false,
                                lease_id: None,
                                resource: Some(resource.clone()),
                                holder: Some(holder.clone()),
                                expires_at_ms: None,
                                error: Some("leases_held budget exhausted".into()),
                            }
                        } else {
                            match leases.acquire(&resource, &holder, ttl_ms) {
                                Ok((rec, ev)) => {
                                    drop(leases);
                                    self.emit(ev).await;
                                    BusOp::LeaseReply {
                                        ok: true,
                                        lease_id: Some(rec.lease_id),
                                        resource: Some(rec.resource),
                                        holder: Some(rec.holder),
                                        expires_at_ms: Some(rec.expires_at_ms),
                                        error: None,
                                    }
                                }
                                Err(ev) => {
                                    drop(leases);
                                    self.emit(*ev).await;
                                    BusOp::LeaseReply {
                                        ok: false,
                                        lease_id: None,
                                        resource: Some(resource),
                                        holder: Some(holder),
                                        expires_at_ms: None,
                                        error: Some("resource busy".into()),
                                    }
                                }
                            }
                        }
                    };
                    let mut w = writer.lock().await;
                    write_line(&mut *w, &reply).await?;
                }
                BusOp::LeaseRenew { lease_id, ttl_ms } => {
                    let reply = {
                        let mut leases = self.inner.leases.lock().await;
                        match leases.renew(&lease_id, ttl_ms) {
                            Ok((rec, ev)) => {
                                drop(leases);
                                self.emit(ev).await;
                                BusOp::LeaseReply {
                                    ok: true,
                                    lease_id: Some(rec.lease_id),
                                    resource: Some(rec.resource),
                                    holder: Some(rec.holder),
                                    expires_at_ms: Some(rec.expires_at_ms),
                                    error: None,
                                }
                            }
                            Err(e) => BusOp::LeaseReply {
                                ok: false,
                                lease_id: Some(lease_id),
                                resource: None,
                                holder: None,
                                expires_at_ms: None,
                                error: Some(e),
                            },
                        }
                    };
                    let mut w = writer.lock().await;
                    write_line(&mut *w, &reply).await?;
                }
                BusOp::LeaseRelease { lease_id } => {
                    let reply = {
                        let mut leases = self.inner.leases.lock().await;
                        match leases.release(&lease_id) {
                            Ok((rec, ev)) => {
                                drop(leases);
                                self.emit(ev).await;
                                BusOp::LeaseReply {
                                    ok: true,
                                    lease_id: Some(rec.lease_id),
                                    resource: Some(rec.resource),
                                    holder: Some(rec.holder),
                                    expires_at_ms: None,
                                    error: None,
                                }
                            }
                            Err(e) => BusOp::LeaseReply {
                                ok: false,
                                lease_id: Some(lease_id),
                                resource: None,
                                holder: None,
                                expires_at_ms: None,
                                error: Some(e),
                            },
                        }
                    };
                    let mut w = writer.lock().await;
                    write_line(&mut *w, &reply).await?;
                }
                BusOp::Health => {
                    let st = self.status_reply().await;
                    let detail = match &st {
                        BusOp::StatusReply {
                            peers,
                            ring,
                            leases,
                            budgets,
                            uptime_ms,
                            ..
                        } => serde_json::json!({
                            "peers": peers,
                            "ring": ring,
                            "leases": leases,
                            "budgets": budgets,
                            "uptime_ms": uptime_ms,
                        }),
                        _ => serde_json::json!({}),
                    };
                    self.emit(ButtersauceEvent::health("blackboard", true, detail))
                        .await;
                    let mut w = writer.lock().await;
                    write_line(&mut *w, &st).await?;
                }
                BusOp::Status => {
                    let st = self.status_reply().await;
                    let mut w = writer.lock().await;
                    write_line(&mut *w, &st).await?;
                }
                BusOp::Hello { .. }
                | BusOp::Event { .. }
                | BusOp::Pong { .. }
                | BusOp::Subscribed { .. }
                | BusOp::RecentReply { .. }
                | BusOp::LeaseReply { .. }
                | BusOp::StatusReply { .. }
                | BusOp::AuthOk { .. }
                | BusOp::AuthDenied { .. }
                | BusOp::Error { .. } => {}
            }
        }

        fwd.abort();
        let role = {
            let mut peers = self.inner.peers.lock().await;
            peers
                .remove(&peer_id)
                .map(|p| p.role)
                .unwrap_or_else(|| "anonymous".into())
        };
        self.emit(ButtersauceEvent::ClientLeft {
            ts: jiff::Timestamp::now(),
            peer_id,
            role,
        })
        .await;
        Ok(())
    }
}

async fn write_line<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    op: &BusOp,
) -> Result<(), BlackboardError> {
    let mut buf = serde_json::to_vec(op)?;
    buf.push(b'\n');
    writer.write_all(&buf).await?;
    writer.flush().await?;
    Ok(())
}

fn chrono_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn constant_time_eq_rejects_empty_and_mismatched_secrets() {
        assert!(!constant_time_eq("", ""));
        assert!(!constant_time_eq("", "secret"));
        assert!(!constant_time_eq("secret", "secre"));
        assert!(!constant_time_eq("secret", "Secret"));
        assert!(constant_time_eq("top-secret-42", "top-secret-42"));
    }

    #[tokio::test]
    async fn blackboard_enforces_auth_and_reports_bad_json_frame() {
        let dir = std::env::temp_dir().join(format!("buttersauce-bb-test-{}", Uuid::new_v4()));
        if let Err(err) = std::fs::create_dir_all(&dir) {
            panic!("mkdir temp dir failed: {err}");
        }
        let sock = dir.join("bb.sock");
        let bb = Arc::new(Blackboard::with_secret(&sock, "s3cr3t"));
        let srv = tokio::spawn({
            let bb = Arc::clone(&bb);
            async move { bb.serve().await }
        });
        for _ in 0..40 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }

        let stream = match UnixStream::connect(&sock).await {
            Ok(s) => s,
            Err(err) => panic!("connect to blackboard failed: {err}"),
        };
        let (r, mut w) = stream.into_split();
        let mut lines = BufReader::new(r).lines();
        // Read Hello
        let hello = match lines.next_line().await {
            Ok(Some(l)) => l,
            other => panic!("expected Hello line, got {other:?}"),
        };
        assert!(hello.contains("\"auth_required\":true"));

        // Bad JSON returns BusOp::Error
        if let Err(err) = w.write_all(b"not-valid-json\n").await {
            panic!("write bad json failed: {err}");
        }
        let err_line = match lines.next_line().await {
            Ok(Some(l)) => l,
            other => panic!("expected Error frame, got {other:?}"),
        };
        assert!(err_line.contains("bad json"));

        // Unauthenticated LeaseAcquire returns AuthDenied
        let req = serde_json::to_string(&BusOp::LeaseAcquire {
            resource: "mic".into(),
            holder: "test".into(),
            ttl_ms: 1000,
        });
        let req_str = match req {
            Ok(s) => s,
            Err(err) => panic!("serialize LeaseAcquire failed: {err}"),
        };
        if let Err(err) = w.write_all(format!("{req_str}\n").as_bytes()).await {
            panic!("write LeaseAcquire failed: {err}");
        }
        let mut got_denied = false;
        for _ in 0..6 {
            let line = match lines.next_line().await {
                Ok(Some(l)) => l,
                other => panic!("expected frame, got {other:?}"),
            };
            if line.contains("auth required before this op") {
                got_denied = true;
                break;
            }
        }
        assert!(got_denied, "expected AuthDenied before authenticating");

        srv.abort();
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup bb test dir failed: {err}");
        }
    }
}
