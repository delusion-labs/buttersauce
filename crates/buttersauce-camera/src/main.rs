//! Live Brio MJPEG HTTP server + rolling frame buffer & real motion telemetry.
//! Serves:
//!   GET /stream/camera.mjpeg  — live multipart MJPEG from the selected V4L device
//!   GET /stream/camera.jpg    — latest single JPEG
//!   GET /stream/burst.json    — chronological multi-frame burst + motion telemetry for VLM action tracking
//!   GET /stream/camera.info   — JSON probe (modes, fps_actual, motion_pct, activity, live)
//!   GET /health

use std::collections::VecDeque;
use std::convert::Infallible;
use std::io::Cursor;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use bytes::Bytes;
use clap::Parser;
use futures::stream;
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::sync::{broadcast, RwLock};
use tower_http::cors::CorsLayer;
use tracing::{error, info, warn};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

const RING_CAPACITY: usize = 96;
const HEARTBEAT_STALE_MS: u64 = 5_000;
const CAMERA_STREAM_TOKEN_TTL_MS: u64 = 120_000;

static SCOPED_CAMERA_TOKENS: std::sync::Mutex<Vec<(String, u64)>> = std::sync::Mutex::new(Vec::new());

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn mint_camera_stream_token() -> String {
    let now = now_epoch_ms();
    let rnd = now ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tok = format!("ct-{now:x}-{seq:x}-{rnd:x}");
    if let Ok(mut guard) = SCOPED_CAMERA_TOKENS.lock() {
        guard.retain(|(_, exp)| *exp > now);
        guard.push((tok.clone(), now.saturating_add(CAMERA_STREAM_TOKEN_TTL_MS)));
    }
    tok
}

fn verify_camera_stream_token(tok: &str) -> bool {
    let now = now_epoch_ms();
    let Ok(mut guard) = SCOPED_CAMERA_TOKENS.lock() else {
        return false;
    };
    guard.retain(|(_, exp)| *exp > now);
    guard.iter().any(|(t, _)| constant_time_eq(t, tok))
}

async fn token_handler() -> impl IntoResponse {
    let tok = mint_camera_stream_token();
    Json(json!({
        "ok": true,
        "scope": "camera",
        "token": tok,
        "expires_in_secs": CAMERA_STREAM_TOKEN_TTL_MS / 1000,
        "stream_url": format!("/stream/camera.mjpeg?token={tok}"),
    }))
}

fn hive_heartbeat_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("buttersauce-hive.heartbeat");
        }
    }
    PathBuf::from("/tmp/buttersauce-hive.heartbeat")
}

fn hive_heartbeat_fresh() -> bool {
    let Ok(raw) = std::fs::read_to_string(hive_heartbeat_path()) else {
        return false;
    };
    let Ok(stamp) = raw.trim().parse::<u64>() else {
        return false;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    now.saturating_sub(stamp) < HEARTBEAT_STALE_MS
}
const MOTION_SAMPLE_INTERVAL_MS: u64 = 200;
const GRID_W: usize = 32;
const GRID_H: usize = 18;

#[derive(Debug, Parser)]
#[command(name = "buttersauce-camera", about = "BUTTERSAUCE Brio MJPEG stream (:8765)")]
struct Args {
    #[arg(long, env = "BUTTERSAUCE_CAMERA_BIND", default_value = "127.0.0.1:8765")]
    bind: String,
    #[arg(long, env = "BUTTERSAUCE_LOOK_DEVICE", default_value = "auto")]
    device: PathBuf,
    #[arg(long, env = "BUTTERSAUCE_CAMERA_SIZE", default_value = "1280x720")]
    size: String,
    #[arg(long, env = "BUTTERSAUCE_CAMERA_FPS", default_value_t = 24)]
    fps: u32,
}

#[derive(Clone)]
struct CapturedFrame {
    seq: u64,
    captured_at_ms: i64,
    captured_mono: Instant,
    jpeg: Bytes,
}

#[derive(Default, Clone)]
struct MotionState {
    prev_grid: Option<Vec<u8>>,
    last_sample_mono: Option<Instant>,
    motion_pct: f32,
    motion_region: String,
    roi_box: Option<[f32; 4]>,
    recent_samples: VecDeque<(Instant, f32)>,
}

struct FrameRing {
    frames: VecDeque<CapturedFrame>,
    next_seq: u64,
    motion: MotionState,
    fps_window: VecDeque<Instant>,
}

impl FrameRing {
    fn new() -> Self {
        Self {
            frames: VecDeque::with_capacity(RING_CAPACITY),
            next_seq: 1,
            motion: MotionState::default(),
            fps_window: VecDeque::with_capacity(64),
        }
    }

    fn push(&mut self, jpeg: Bytes) -> u64 {
        let now = Instant::now();
        let captured_at_ms = unix_ms();
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        if self.frames.len() >= RING_CAPACITY {
            self.frames.pop_front();
        }
        self.frames.push_back(CapturedFrame {
            seq,
            captured_at_ms,
            captured_mono: now,
            jpeg: jpeg.clone(),
        });

        self.fps_window.push_back(now);
        while let Some(front) = self.fps_window.front() {
            if now.duration_since(*front).as_secs_f32() > 2.0 {
                self.fps_window.pop_front();
            } else {
                break;
            }
        }

        let should_sample = self
            .motion
            .last_sample_mono
            .map(|prev| now.duration_since(prev).as_millis() as u64 >= MOTION_SAMPLE_INTERVAL_MS)
            .unwrap_or(true);
        if should_sample {
            self.motion.last_sample_mono = Some(now);
            if let Some(grid) = decode_luma_grid(&jpeg) {
                if let Some(prev) = &self.motion.prev_grid {
                    let (pct, region, roi_box) = compute_motion_telemetry(prev, &grid);
                    self.motion.motion_pct = pct;
                    self.motion.motion_region = region;
                    self.motion.roi_box = roi_box;
                    self.motion.recent_samples.push_back((now, pct));
                    while let Some((ts, _)) = self.motion.recent_samples.front() {
                        if now.duration_since(*ts).as_secs_f32() > 2.5 {
                            self.motion.recent_samples.pop_front();
                        } else {
                            break;
                        }
                    }
                } else {
                    self.motion.motion_pct = 0.0;
                    self.motion.motion_region = "init".into();
                }
                self.motion.prev_grid = Some(grid);
            }
        }
        seq
    }

    fn latest(&self) -> Option<&CapturedFrame> {
        self.frames.back()
    }

    fn fps_actual(&self) -> f32 {
        if self.fps_window.len() < 2 {
            return 0.0;
        }
        if let (Some(first), Some(last)) = (self.fps_window.front(), self.fps_window.back()) {
            let dt = last.duration_since(*first).as_secs_f32();
            if dt > 0.05 {
                return ((self.fps_window.len() - 1) as f32 / dt * 10.0).round() / 10.0;
            }
        }
        0.0
    }

    fn motion_peak_2s(&self) -> f32 {
        let mut peak = self.motion.motion_pct;
        for &(_, pct) in &self.motion.recent_samples {
            if pct > peak {
                peak = pct;
            }
        }
        (peak * 10.0).round() / 10.0
    }

    fn sample_burst(&self, count: usize, span_ms: u64) -> Vec<CapturedFrame> {
        let wanted = count.clamp(1, 6);
        let Some(newest) = self.frames.back() else {
            return Vec::new();
        };
        let cutoff_ms = newest.captured_at_ms.saturating_sub(span_ms as i64);
        let in_window: Vec<&CapturedFrame> = self
            .frames
            .iter()
            .filter(|f| f.captured_at_ms >= cutoff_ms)
            .collect();
        let pool: Vec<&CapturedFrame> = if in_window.is_empty() {
            self.frames.iter().collect()
        } else {
            in_window
        };
        if pool.len() <= wanted {
            return pool.into_iter().cloned().collect();
        }
        let mut picked = Vec::with_capacity(wanted);
        let last_idx = pool.len() - 1;
        for i in 0..wanted {
            let idx = if wanted == 1 {
                last_idx
            } else {
                (i * last_idx) / (wanted - 1)
            };
            picked.push(pool[idx].clone());
        }
        picked
    }
}

#[derive(Clone)]
struct AppState {
    device: Arc<RwLock<PathBuf>>,
    device_gen: Arc<AtomicU64>,
    size: String,
    fps: u32,
    live: Arc<AtomicBool>,
    frames: broadcast::Sender<Bytes>,
    ring: Arc<RwLock<FrameRing>>,
    last_error: Arc<RwLock<Option<String>>>,
    bus_secret: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct V4lDevice {
    path: PathBuf,
    name: String,
    index: u32,
    capture: bool,
}

fn read_trimmed(path: &Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(v) => v.trim().to_string(),
        Err(_) => String::new(),
    }
}

fn list_v4l_devices() -> Vec<V4lDevice> {
    let mut out = Vec::new();
    let rd = match std::fs::read_dir("/sys/class/video4linux") {
        Ok(rd) => rd,
        Err(err) => {
            tracing::debug!(%err, "could not enumerate /sys/class/video4linux");
            return out;
        }
    };
    for entry in rd.flatten() {
        let sys = entry.path();
        let node = entry.file_name();
        let node = node.to_string_lossy();
        if !node.starts_with("video") {
            continue;
        }
        let path = PathBuf::from("/dev").join(node.as_ref());
        if !path.exists() {
            continue;
        }
        let name = read_trimmed(&sys.join("name"));
        let index = read_trimmed(&sys.join("index")).parse::<u32>().unwrap_or(0);
        let low = name.to_ascii_lowercase();
        let metadata = index > 0 || low.contains("metadata");
        out.push(V4lDevice {
            path,
            name,
            index,
            capture: !metadata,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn device_is_virtual(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("shared") || low.contains("loopback") || low.contains("dummy")
}

fn pick_capture_device(devices: &[V4lDevice]) -> Option<PathBuf> {
    devices
        .iter()
        .find(|d| d.capture && !device_is_virtual(&d.name))
        .or_else(|| devices.iter().find(|d| d.capture))
        .map(|d| d.path.clone())
}

fn resolve_look_device(requested: &Path) -> PathBuf {
    let raw = requested.to_string_lossy();
    if raw.trim().is_empty() || raw.eq_ignore_ascii_case("auto") {
        let devices = list_v4l_devices();
        if let Some(picked) = pick_capture_device(&devices) {
            info!(device = %picked.display(), "auto-discovered camera capture device");
            return picked;
        }
        warn!("camera auto-discovery found no capture device; falling back to /dev/video0");
        return PathBuf::from("/dev/video0");
    }
    requested.to_path_buf()
}

fn devices_json(devices: &[V4lDevice]) -> Vec<serde_json::Value> {
    devices
        .iter()
        .map(|d| {
            json!({
                "path": d.path.display().to_string(),
                "name": d.name,
                "index": d.index,
                "capture": d.capture,
            })
        })
        .collect()
}

fn next_camera_backoff_secs(attempt: u32) -> u64 {
    1u64.checked_shl(attempt.min(3)).unwrap_or(8).min(8)
}

fn classify_camera_error(
    device: &Path,
    last_err: Option<&str>,
    heartbeat_ok: bool,
) -> (&'static str, String) {
    if !heartbeat_ok {
        return (
            "heartbeat_stale",
            "buttersauce-hive heartbeat stale; capture paused".into(),
        );
    }
    if !device.exists() {
        return (
            "no_device",
            format!(
                "camera device {} not found (USB unplugged or unenumerated)",
                device.display()
            ),
        );
    }
    if let Some(err) = last_err {
        let low = err.to_ascii_lowercase();
        if low.contains("permission denied") || low.contains("eacces") {
            return ("permission_denied", err.to_string());
        }
        if low.contains("device or resource busy") || low.contains("ebusy") {
            return ("device_busy", err.to_string());
        }
        return ("capture_error", err.to_string());
    }
    ("ok", String::new())
}

fn load_bus_secret() -> String {
    if let Ok(s) = std::env::var("BUTTERSAUCE_BUS_SECRET") {
        let trimmed = s.trim().to_string();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    let candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join(".env"));
    if let Some(p) = candidate {
        if let Ok(raw) = std::fs::read_to_string(p) {
            for line in raw.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("BUTTERSAUCE_BUS_SECRET=") {
                    let v = rest.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !v.is_empty() {
                        return v;
                    }
                }
            }
        }
    }
    String::new()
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

async fn stream_auth(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<Response, StatusCode> {
    if state.bus_secret.is_empty() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let authed = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|tok| constant_time_eq(tok, &state.bus_secret))
        || req
            .uri()
            .query()
            .unwrap_or("")
            .split('&')
            .find_map(|p| p.strip_prefix("token="))
            .is_some_and(|tok| {
                constant_time_eq(tok, &state.bus_secret) || verify_camera_stream_token(tok)
            });
    if !authed {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    let resolved = resolve_look_device(&args.device);
    let (tx, _) = broadcast::channel::<Bytes>(24);
    let live = Arc::new(AtomicBool::new(false));
    let ring = Arc::new(RwLock::new(FrameRing::new()));
    let last_error: Arc<RwLock<Option<String>>> = Arc::new(RwLock::new(None));
    let device = Arc::new(RwLock::new(resolved.clone()));
    let device_gen = Arc::new(AtomicU64::new(1));
    let bus_secret = load_bus_secret();
    if bus_secret.is_empty() {
        warn!("BUTTERSAUCE_BUS_SECRET empty — /stream/* routes will return 503 until configured");
    }
    let state = AppState {
        device: Arc::clone(&device),
        device_gen: Arc::clone(&device_gen),
        size: args.size.clone(),
        fps: args.fps,
        live: Arc::clone(&live),
        frames: tx.clone(),
        ring: Arc::clone(&ring),
        last_error: Arc::clone(&last_error),
        bus_secret,
    };

    {
        let device = Arc::clone(&device);
        let device_gen = Arc::clone(&device_gen);
        let size = args.size.clone();
        let fps = args.fps;
        let live = Arc::clone(&live);
        let ring = Arc::clone(&ring);
        let last_error = Arc::clone(&last_error);
        tokio::spawn(async move {
            let mut fail_streak: u32 = 0;
            loop {
                if !hive_heartbeat_fresh() {
                    live.store(false, Ordering::SeqCst);
                    fail_streak = 0;
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                }
                let current = device.read().await.clone();
                let gen = device_gen.load(Ordering::SeqCst);
                if !current.exists() {
                    live.store(false, Ordering::SeqCst);
                    {
                        let mut g = last_error.write().await;
                        *g = Some(format!("device {} missing", current.display()));
                    }
                    let wait = next_camera_backoff_secs(fail_streak);
                    fail_streak = fail_streak.saturating_add(1);
                    warn!(path = %current.display(), backoff_secs = wait, "camera device missing — waiting for hot-replug");
                    tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                    continue;
                }
                match run_ffmpeg_loop(FfmpegLoop {
                    device: &current,
                    size: &size,
                    fps,
                    tx: &tx,
                    live: &live,
                    ring: &ring,
                    device_gen: &device_gen,
                    expected_gen: gen,
                })
                .await
                {
                    Ok(()) => {
                        fail_streak = 0;
                        let mut g = last_error.write().await;
                        *g = None;
                        warn!("ffmpeg ended cleanly — restarting");
                    }
                    Err(e) => {
                        {
                            let mut g = last_error.write().await;
                            *g = Some(e.clone());
                        }
                        let wait = next_camera_backoff_secs(fail_streak);
                        fail_streak = fail_streak.saturating_add(1);
                        error!(error = %e, backoff_secs = wait, "ffmpeg capture failed — backing off");
                        live.store(false, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                        continue;
                    }
                }
                live.store(false, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
    }

    let allowed_origins = [
        axum::http::HeaderValue::from_static("tauri://localhost"),
        axum::http::HeaderValue::from_static("http://tauri.localhost"),
        axum::http::HeaderValue::from_static("https://tauri.localhost"),
        axum::http::HeaderValue::from_static("http://127.0.0.1:1420"),
        axum::http::HeaderValue::from_static("http://localhost:1420"),
    ];
    let cors = CorsLayer::new()
        .allow_origin(allowed_origins)
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    let authed_stream = Router::new()
        .route("/stream/token", post(token_handler))
        .route("/stream/camera.mjpeg", get(mjpeg_handler))
        .route("/stream/camera.jpg", get(jpeg_handler))
        .route("/stream/burst.json", get(burst_handler))
        .route("/stream/camera.info", get(info_handler))
        .route("/stream/camera.device", post(select_device_handler))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            stream_auth,
        ));

    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .merge(authed_stream)
        .layer(cors)
        .with_state(state);

    let addrs = loopback_binds(&args.bind);
    info!(
        ?addrs,
        device = %resolved.display(),
        size = %args.size,
        "buttersauce-camera listening"
    );

    let mut handles = Vec::new();
    for addr in addrs {
        let app = app.clone();
        let listener = match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                warn!(error = %e, %addr, "bind skipped");
                continue;
            }
        };
        handles.push(tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                error!(error = %e, "serve ended");
            }
        }));
    }
    if handles.is_empty() {
        error!("no listen sockets — exit");
        std::process::exit(1);
    }
    futures::future::join_all(handles).await;
}

/// Prefer dual loopback (v4+v6) so `localhost` (often ::1 first) does not refuse.
fn loopback_binds(bind: &str) -> Vec<SocketAddr> {
    let primary: SocketAddr = bind
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 8765)));
    let port = primary.port();
    if primary.ip().is_loopback() {
        vec![
            SocketAddr::from(([127, 0, 0, 1], port)),
            SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
        ]
    } else {
        vec![primary]
    }
}

struct FfmpegLoop<'a> {
    device: &'a Path,
    size: &'a str,
    fps: u32,
    tx: &'a broadcast::Sender<Bytes>,
    live: &'a AtomicBool,
    ring: &'a RwLock<FrameRing>,
    device_gen: &'a AtomicU64,
    expected_gen: u64,
}

async fn run_ffmpeg_loop(args: FfmpegLoop<'_>) -> Result<(), String> {
    let FfmpegLoop {
        device,
        size,
        fps,
        tx,
        live,
        ring,
        device_gen,
        expected_gen,
    } = args;
    let fps_str = fps.to_string();
    let dev_str = device.display().to_string();
    let mut child = buttersauce_sandbox::spawn_async(
        "ffmpeg",
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-f",
            "v4l2",
            "-input_format",
            "mjpeg",
            "-video_size",
            size,
            "-framerate",
            &fps_str,
            "-i",
            &dev_str,
            "-c:v",
            "copy",
            "-f",
            "mjpeg",
            "pipe:1",
        ],
        Stdio::null(),
        Stdio::piped(),
        Stdio::piped(),
    )
    .await
    .map_err(|e| format!("spawn ffmpeg: {e}"))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg stdout missing".to_string())?;
    live.store(true, Ordering::SeqCst);
    info!(device = %device.display(), %size, %fps, "Brio capture online");

    let mut buf = vec![0u8; 64 * 1024];
    let mut acc: Vec<u8> = Vec::with_capacity(256 * 1024);
    let mut last_hb_check = std::time::Instant::now();
    let mut hb_misses: u8 = 0;
    loop {
        let n = stdout
            .read(&mut buf)
            .await
            .map_err(|e| format!("read ffmpeg: {e}"))?;
        if n == 0 {
            break;
        }
        acc.extend_from_slice(&buf[..n]);
        while let Some((jpeg, rest)) = take_jpeg(&acc) {
            let bytes = Bytes::from(jpeg);
            {
                let mut guard = ring.write().await;
                guard.push(bytes.clone());
            }
            if let Err(err) = tx.send(bytes) {
                tracing::trace!(bytes = err.0.len(), "camera frame had zero active MJPEG subscribers");
            }
            acc = rest;
        }
        if acc.len() > 4 * 1024 * 1024 {
            acc.clear();
        }
        if last_hb_check.elapsed() >= std::time::Duration::from_millis(500) {
            last_hb_check = std::time::Instant::now();
            if device_gen.load(Ordering::SeqCst) != expected_gen {
                live.store(false, Ordering::SeqCst);
                if let Err(err) = child.kill().await {
                    warn!(%err, "camera ffmpeg kill after device switch failed");
                }
                if let Err(err) = child.wait().await {
                    warn!(%err, "camera ffmpeg reap after device switch failed");
                }
                return Ok(());
            }
            if hive_heartbeat_fresh() {
                hb_misses = 0;
            } else {
                hb_misses = hb_misses.saturating_add(1);
                if hb_misses >= 2 {
                    live.store(false, Ordering::SeqCst);
                    if let Err(err) = child.kill().await {
                        warn!(%err, "camera ffmpeg kill after stale heartbeat failed");
                    }
                    if let Err(err) = child.wait().await {
                        warn!(%err, "camera ffmpeg reap after stale heartbeat failed");
                    }
                    return Err("hive heartbeat stale; camera capture stopped".into());
                }
            }
        }
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("wait ffmpeg: {e}"))?;
    if !status.success() {
        return Err(format!("ffmpeg exit {status}"));
    }
    Ok(())
}

fn take_jpeg(buf: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == 0xFF && buf[i + 1] == 0xD8 {
            let mut j = i + 2;
            while j + 1 < buf.len() {
                if buf[j] == 0xFF && buf[j + 1] == 0xD9 {
                    let end = j + 2;
                    let jpeg = buf[i..end].to_vec();
                    let rest = buf[end..].to_vec();
                    return Some((jpeg, rest));
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn decode_luma_grid(jpeg: &[u8]) -> Option<Vec<u8>> {
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut decoder = JpegDecoder::new_with_options(Cursor::new(jpeg), opts);
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    let w = usize::from(info.width);
    let h = usize::from(info.height);
    if w == 0 || h == 0 || pixels.len() < w * h {
        return None;
    }
    let mut grid = Vec::with_capacity(GRID_W * GRID_H);
    for gy in 0..GRID_H {
        let sy = (gy * h + h / 2) / GRID_H;
        let row = sy.min(h - 1) * w;
        for gx in 0..GRID_W {
            let sx = (gx * w + w / 2) / GRID_W;
            let px = pixels[row + sx.min(w - 1)];
            grid.push(px);
        }
    }
    Some(grid)
}

fn compute_motion_telemetry(prev: &[u8], curr: &[u8]) -> (f32, String, Option<[f32; 4]>) {
    if prev.len() != GRID_W * GRID_H || curr.len() != GRID_W * GRID_H {
        return (0.0, "still".into(), None);
    }
    let mut changed = 0usize;
    let mut left_hits = 0usize;
    let mut center_hits = 0usize;
    let mut right_hits = 0usize;
    let mut min_gx = GRID_W;
    let mut max_gx = 0usize;
    let mut min_gy = GRID_H;
    let mut max_gy = 0usize;
    let total = GRID_W * GRID_H;

    for gy in 0..GRID_H {
        for gx in 0..GRID_W {
            let idx = gy * GRID_W + gx;
            let diff = prev[idx].abs_diff(curr[idx]);
            if diff >= 14 {
                changed += 1;
                min_gx = min_gx.min(gx);
                max_gx = max_gx.max(gx);
                min_gy = min_gy.min(gy);
                max_gy = max_gy.max(gy);
                if gx < GRID_W / 3 {
                    left_hits += 1;
                } else if gx < (2 * GRID_W) / 3 {
                    center_hits += 1;
                } else {
                    right_hits += 1;
                }
            }
        }
    }

    let pct = ((changed as f32 * 100.0) / (total as f32) * 10.0).round() / 10.0;
    let region = if changed == 0 || pct < 1.2 {
        "still".to_string()
    } else if left_hits > center_hits.saturating_mul(2) && left_hits > right_hits.saturating_mul(2)
    {
        "left".to_string()
    } else if right_hits > center_hits.saturating_mul(2) && right_hits > left_hits.saturating_mul(2)
    {
        "right".to_string()
    } else if center_hits >= left_hits && center_hits >= right_hits {
        "center".to_string()
    } else {
        "wide".to_string()
    };
    let roi_box = if pct >= 2.0 && max_gx >= min_gx && max_gy >= min_gy {
        Some([
            min_gx as f32 / GRID_W as f32,
            min_gy as f32 / GRID_H as f32,
            (max_gx - min_gx + 1) as f32 / GRID_W as f32,
            (max_gy - min_gy + 1) as f32 / GRID_H as f32,
        ])
    } else {
        None
    };
    (pct, region, roi_box)
}

async fn info_handler(State(state): State<AppState>) -> impl IntoResponse {
    let live = state.live.load(Ordering::SeqCst);
    let brio = match std::fs::read_dir("/sys/bus/usb/devices") {
        Ok(rd) => rd.flatten().any(|e| {
            let p = e.path();
            let id_vendor = match std::fs::read_to_string(p.join("idVendor")) {
                Ok(v) => v,
                Err(err) => {
                    tracing::trace!(%err, "skipping unreadable USB idVendor");
                    return false;
                }
            };
            let id_product = match std::fs::read_to_string(p.join("idProduct")) {
                Ok(v) => v,
                Err(err) => {
                    tracing::trace!(%err, "skipping unreadable USB idProduct");
                    return false;
                }
            };
            id_vendor.trim() == "046d" && id_product.trim().eq_ignore_ascii_case("085e")
        }),
        Err(err) => {
            tracing::debug!(%err, "could not inspect /sys/bus/usb/devices");
            false
        }
    };
    let (w, h) = parse_size(&state.size);
    let (latest_seq, age_ms, fps_actual, motion_pct, motion_peak, motion_region, roi_box, buffered) = {
        let guard = state.ring.read().await;
        let age = guard
            .latest()
            .map(|f| f.captured_mono.elapsed().as_millis() as u64)
            .unwrap_or(u64::MAX);
        let seq = guard.latest().map(|f| f.seq).unwrap_or(0);
        (
            seq,
            age,
            guard.fps_actual(),
            guard.motion.motion_pct,
            guard.motion_peak_2s(),
            guard.motion.motion_region.clone(),
            guard.motion.roi_box,
            guard.frames.len(),
        )
    };
    let activity = if !live || age_ms > 3000 {
        "offline"
    } else if motion_peak >= 1.5 {
        "active"
    } else {
        "still"
    };
    let detections: Vec<Value> = if live && age_ms <= 3000 {
        if let Some([x, y, bw, bh]) = roi_box {
            vec![json!({
                "label": format!("motion_{motion_region}"),
                "conf": (motion_pct / 100.0).clamp(0.35, 0.99),
                "x": x,
                "y": y,
                "w": bw,
                "h": bh,
            })]
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let last_err = state.last_error.read().await.clone();
    let current_device = state.device.read().await.clone();
    let devices = list_v4l_devices();
    let (error_kind, error_detail) =
        classify_camera_error(&current_device, last_err.as_deref(), hive_heartbeat_fresh());
    Json(json!({
        "ok": true,
        "service": "buttersauce-camera",
        "build_sha": env!("BUTTERSAUCE_BUILD_SHA"),
        "live": live,
        "error_kind": if live { "ok" } else { error_kind },
        "error_detail": if live { "" } else { error_detail.as_str() },
        "device": current_device.display().to_string(),
        "devices": devices_json(&devices),
        "brio": brio,
        "mode": if h >= 1080 { "1080p" } else { "720p" },
        "width": w,
        "height": h,
        "format": "MJPG",
        "fps": state.fps,
        "fps_actual": fps_actual,
        "latest_seq": latest_seq,
        "last_frame_age_ms": if age_ms == u64::MAX { Value::Null } else { json!(age_ms) },
        "buffered_frames": buffered,
        "motion_pct": motion_pct,
        "motion_peak_2s": motion_peak,
        "motion_region": motion_region,
        "activity": activity,
        "usb2_limit": false,
        "modes": [
            {"id": "720p", "available": true},
            {"id": "1080p", "available": true},
            {"id": "4k", "available": false}
        ],
        "detections": detections,
        "stream": "/stream/camera.mjpeg",
        "jpeg": "/stream/camera.jpg",
        "burst": "/stream/burst.json"
    }))
}

use serde_json::Value;

#[derive(Deserialize)]
struct SelectDeviceBody {
    device: String,
}

async fn select_device_handler(
    State(state): State<AppState>,
    Json(body): Json<SelectDeviceBody>,
) -> impl IntoResponse {
    let requested = body.device.trim();
    if requested.is_empty() || requested.contains("..") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "device path required"})),
        )
            .into_response();
    }
    let devices = list_v4l_devices();
    let resolved = if requested.eq_ignore_ascii_case("auto") {
        match pick_capture_device(&devices) {
            Some(p) => p,
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": "no capture device discovered"})),
                )
                    .into_response();
            }
        }
    } else {
        PathBuf::from(requested)
    };
    let allowed = devices.iter().any(|d| d.path == resolved && d.capture);
    if !allowed {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "device is not a discovered capture node"})),
        )
            .into_response();
    }
    {
        let mut guard = state.device.write().await;
        *guard = resolved.clone();
    }
    state.device_gen.fetch_add(1, Ordering::SeqCst);
    info!(device = %resolved.display(), "camera capture device switched");
    Json(json!({
        "ok": true,
        "device": resolved.display().to_string(),
        "devices": devices_json(&devices),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct BurstQuery {
    count: Option<usize>,
    span_ms: Option<u64>,
}

async fn burst_handler(
    State(state): State<AppState>,
    Query(q): Query<BurstQuery>,
) -> impl IntoResponse {
    let count = q.count.unwrap_or(4).clamp(1, 6);
    let span_ms = q.span_ms.unwrap_or(2400).clamp(300, 4000);
    let (w, h) = parse_size(&state.size);
    let live = state.live.load(Ordering::SeqCst);

    let (sampled, latest_seq, fps_actual, motion_pct, motion_peak, motion_region) = {
        let guard = state.ring.read().await;
        (
            guard.sample_burst(count, span_ms),
            guard.latest().map(|f| f.seq).unwrap_or(0),
            guard.fps_actual(),
            guard.motion.motion_pct,
            guard.motion_peak_2s(),
            guard.motion.motion_region.clone(),
        )
    };

    if sampled.is_empty() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "no camera frames buffered yet" })),
        )
            .into_response();
    }

    let now_ms = unix_ms();
    let newest_age_ms = sampled
        .last()
        .map(|f| now_ms.saturating_sub(f.captured_at_ms).max(0))
        .unwrap_or(i64::MAX);
    if !live || newest_age_ms > 2500 {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "ok": false,
                "stale": true,
                "newest_age_ms": newest_age_ms,
                "error": "camera stream frame is stale (>2500ms); refusing old buffered frames"
            })),
        )
            .into_response();
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let total = sampled.len();
    let frames_json: Vec<Value> = sampled
        .into_iter()
        .enumerate()
        .map(|(idx, frame)| {
            let age_ms = now_ms.saturating_sub(frame.captured_at_ms).max(0);
            let label = if idx + 1 == total {
                "NOW".to_string()
            } else {
                format!("-{:.1}s", (age_ms as f64) / 1000.0)
            };
            json!({
                "seq": frame.seq,
                "captured_at_ms": frame.captured_at_ms,
                "age_ms": age_ms,
                "label": label,
                "bytes": frame.jpeg.len(),
                "b64": b64.encode(&frame.jpeg),
            })
        })
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "live": live,
            "width": w,
            "height": h,
            "fps": state.fps,
            "fps_actual": fps_actual,
            "latest_seq": latest_seq,
            "motion_pct": motion_pct,
            "motion_peak_2s": motion_peak,
            "motion_region": motion_region,
            "span_ms": span_ms,
            "frames": frames_json,
        })),
    )
        .into_response()
}

fn parse_size(s: &str) -> (u32, u32) {
    let mut parts = s.split('x');
    let w = parts.next().and_then(|x| x.parse().ok()).unwrap_or(1280);
    let h = parts.next().and_then(|x| x.parse().ok()).unwrap_or(720);
    (w, h)
}

async fn jpeg_handler(State(state): State<AppState>) -> Response {
    let (frame, motion_pct, region) = {
        let guard = state.ring.read().await;
        (
            guard.latest().cloned(),
            guard.motion.motion_pct,
            guard.motion.motion_region.clone(),
        )
    };
    match frame {
        Some(f) if f.captured_mono.elapsed().as_millis() <= 2500 => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/jpeg")
            .header(header::CACHE_CONTROL, "no-cache, no-store, must-revalidate")
            .header(header::PRAGMA, "no-cache")
            .header("X-Frame-Seq", f.seq.to_string())
            .header(
                "X-Frame-Age-Ms",
                f.captured_mono.elapsed().as_millis().to_string(),
            )
            .header("X-Motion-Pct", format!("{motion_pct:.1}"))
            .header("X-Motion-Region", region)
            .body(Body::from(f.jpeg))
            .unwrap_or_else(|_| {
                (StatusCode::INTERNAL_SERVER_ERROR, "frame build failed").into_response()
            }),
        Some(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "stale camera frame (>2500ms)",
        )
            .into_response(),
        None => (StatusCode::SERVICE_UNAVAILABLE, "no frame yet").into_response(),
    }
}

async fn mjpeg_handler(State(state): State<AppState>) -> Response {
    let current = state.device.read().await.clone();
    if !current.exists() {
        return (StatusCode::SERVICE_UNAVAILABLE, "camera device missing").into_response();
    }
    let initial = state.ring.read().await.latest().map(|f| f.jpeg.clone());
    let rx = state.frames.subscribe();
    let stream = stream::unfold((rx, initial), |(mut rx, mut pending)| async move {
        let jpeg = if let Some(first) = pending.take() {
            first
        } else {
            loop {
                match rx.recv().await {
                    Ok(frame) => break frame,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        };
        let mut part = Vec::with_capacity(jpeg.len() + 80);
        part.extend_from_slice(b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: ");
        part.extend_from_slice(jpeg.len().to_string().as_bytes());
        part.extend_from_slice(b"\r\n\r\n");
        part.extend_from_slice(&jpeg);
        part.extend_from_slice(b"\r\n");
        Some((Ok::<_, Infallible>(Bytes::from(part)), (rx, pending)))
    });

    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            "multipart/x-mixed-replace; boundary=frame",
        )
        .header(header::CACHE_CONTROL, "no-cache, no-store, must-revalidate")
        .header(header::PRAGMA, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| {
            (StatusCode::INTERNAL_SERVER_ERROR, "stream build failed").into_response()
        })
}

#[cfg(test)]
mod tests {
    use super::{compute_motion_telemetry, FrameRing, GRID_H, GRID_W};
    use bytes::Bytes;

    #[test]
    fn ring_samples_chronological_burst_up_to_latest() {
        let mut ring = FrameRing::new();
        for i in 0..12u8 {
            assert_eq!(
                ring.push(Bytes::from(vec![0xFF, 0xD8, i, 0xFF, 0xD9])),
                u64::from(i) + 1
            );
        }
        let burst = ring.sample_burst(4, 5000);
        assert_eq!(burst.len(), 4);
        assert_eq!(burst[0].seq, 1);
        assert_eq!(burst[3].seq, 12);
        assert!(
            burst[0].seq < burst[1].seq
                && burst[1].seq < burst[2].seq
                && burst[2].seq < burst[3].seq
        );
    }

    #[test]
    fn motion_detector_distinguishes_still_vs_right_movement() {
        let prev = vec![40u8; GRID_W * GRID_H];
        let mut right = prev.clone();
        for gy in 4..14 {
            for gx in (GRID_W * 2 / 3)..GRID_W {
                right[gy * GRID_W + gx] = 180;
            }
        }
        let (still_pct, still_region, still_box) = compute_motion_telemetry(&prev, &prev);
        assert_eq!(still_pct, 0.0);
        assert_eq!(still_region, "still");
        assert!(still_box.is_none());

        let (move_pct, move_region, move_box) = compute_motion_telemetry(&prev, &right);
        assert!(
            move_pct > 10.0,
            "expected noticeable motion, got {move_pct}"
        );
        assert_eq!(move_region, "right");
        let bbox = move_box.expect("expected live motion ROI bounding box");
        assert!(
            bbox[0] >= 0.6,
            "expected right-side ROI x >= 0.6, got {bbox:?}"
        );
        assert!(bbox[2] > 0.1 && bbox[3] > 0.2);
    }

    #[test]
    fn constant_time_eq_handles_matches_and_mismatches() {
        assert!(super::constant_time_eq(
            "secret-token-123",
            "secret-token-123"
        ));
        assert!(!super::constant_time_eq(
            "secret-token-123",
            "secret-token-124"
        ));
        assert!(!super::constant_time_eq("short", "much-longer"));
        assert!(!super::constant_time_eq("", ""));
    }

    #[tokio::test]
    async fn stream_auth_fails_closed_when_secret_empty_or_token_wrong() {
        use axum::routing::get;
        use axum::Router;
        use std::path::PathBuf;
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};
        use tokio::sync::{broadcast, RwLock};

        async fn get_status_line(secret: &str, auth_header: Option<&str>) -> String {
            let (tx, _) = broadcast::channel::<Bytes>(4);
            let st = super::AppState {
                device: Arc::new(RwLock::new(PathBuf::from("/dev/null"))),
                device_gen: Arc::new(std::sync::atomic::AtomicU64::new(1)),
                size: "1280x720".into(),
                fps: 24,
                live: Arc::new(AtomicBool::new(false)),
                frames: tx,
                ring: Arc::new(RwLock::new(FrameRing::new())),
                last_error: Arc::new(RwLock::new(None)),
                bus_secret: secret.into(),
            };
            let app = Router::new()
                .route("/stream/camera.info", get(super::info_handler))
                .route_layer(axum::middleware::from_fn_with_state(
                    st.clone(),
                    super::stream_auth,
                ))
                .with_state(st);
            let listener = match TcpListener::bind("127.0.0.1:0").await {
                Ok(l) => l,
                Err(e) => panic!("bind ephemeral port: {e}"),
            };
            let addr = match listener.local_addr() {
                Ok(a) => a,
                Err(e) => panic!("local_addr: {e}"),
            };
            let server = tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, app).await {
                    panic!("axum serve error: {e}");
                }
            });

            let mut stream = match TcpStream::connect(addr).await {
                Ok(s) => s,
                Err(e) => panic!("connect test server: {e}"),
            };
            let mut req = format!("GET /stream/camera.info HTTP/1.1\r\nHost: {addr}\r\n");
            if let Some(h) = auth_header {
                req.push_str(&format!("Authorization: {h}\r\n"));
            }
            req.push_str("Connection: close\r\n\r\n");
            if let Err(e) = stream.write_all(req.as_bytes()).await {
                panic!("write req: {e}");
            }
            let mut resp = Vec::new();
            if let Err(e) = stream.read_to_end(&mut resp).await {
                panic!("read resp: {e}");
            }
            server.abort();
            String::from_utf8_lossy(&resp)
                .lines()
                .next()
                .unwrap_or("")
                .to_string()
        }

        // Empty secret -> 503 Service Unavailable (fail closed)
        let s_empty = get_status_line("", None).await;
        assert!(
            s_empty.starts_with("HTTP/1.1 503"),
            "expected 503 for empty secret, got: {s_empty}"
        );

        // Wrong token -> 401 Unauthorized
        let s_bad = get_status_line("real-secret", Some("Bearer wrong")).await;
        assert!(
            s_bad.starts_with("HTTP/1.1 401"),
            "expected 401 for wrong token, got: {s_bad}"
        );

        // Valid Bearer token -> 200 OK
        let s_ok = get_status_line("real-secret", Some("Bearer real-secret")).await;
        assert!(
            s_ok.starts_with("HTTP/1.1 200"),
            "expected 200 for valid Bearer token, got: {s_ok}"
        );
    }

    #[test]
    fn camera_error_classification_and_backoff_bounds() {
        use std::path::Path;
        assert_eq!(super::next_camera_backoff_secs(0), 1);
        assert_eq!(super::next_camera_backoff_secs(1), 2);
        assert_eq!(super::next_camera_backoff_secs(2), 4);
        assert_eq!(super::next_camera_backoff_secs(3), 8);
        assert_eq!(super::next_camera_backoff_secs(20), 8);

        let (k1, _) = super::classify_camera_error(Path::new("/dev/video0"), None, false);
        assert_eq!(k1, "heartbeat_stale");

        let (k2, _) = super::classify_camera_error(Path::new("/dev/no_such_cam_999"), None, true);
        assert_eq!(k2, "no_device");

        let existing = Path::new("/dev/null");
        let (k3, _) = super::classify_camera_error(existing, Some("Permission denied (EACCES)"), true);
        assert_eq!(k3, "permission_denied");

        let (k4, _) = super::classify_camera_error(existing, Some("Device or resource busy"), true);
        assert_eq!(k4, "device_busy");
    }

    #[test]
    fn auto_discovery_prefers_physical_capture_nodes() {
        let devices = vec![
            super::V4lDevice {
                path: std::path::PathBuf::from("/dev/video10"),
                name: "BRIO Shared".into(),
                index: 0,
                capture: true,
            },
            super::V4lDevice {
                path: std::path::PathBuf::from("/dev/video1"),
                name: "Logitech BRIO".into(),
                index: 1,
                capture: false,
            },
            super::V4lDevice {
                path: std::path::PathBuf::from("/dev/video0"),
                name: "Logitech BRIO".into(),
                index: 0,
                capture: true,
            },
        ];
        let picked = super::pick_capture_device(&devices).expect("capture device");
        assert_eq!(picked, std::path::PathBuf::from("/dev/video0"));
        assert_eq!(
            super::resolve_look_device(std::path::Path::new("/dev/video10")),
            std::path::PathBuf::from("/dev/video10")
        );
    }
}
