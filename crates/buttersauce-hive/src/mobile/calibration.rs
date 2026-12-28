//! Voice Calibration UI & API — record clean 16 kHz mono WAV operator clips directly inside BUTTERSAUCE.
//!
//! - Captures raw mic audio (`echoCancellation=false`, `noiseSuppression=false`, `autoGainControl=false`)
//!   with explicit device selection and persists the actual applied `MediaTrackSettings` in `manifest.jsonl`.
//! - Supports `distance` (`desk|2m`) and `tv` (`off|on`) condition tags with per-condition filename suffixes.
//! - Supports `held_out` (50), `dev` (50), and `train` (400 disjoint IT/PT/EN prompts, incl. 60 unclear).
//! - Sends a 10 s calibration mute heartbeat; `buttersauce-audio` auto-unmutes after 30 s without a heartbeat
//!   or immediately on hive restart.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::Json;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use buttersauce_events::{AudioCommand, ButtersauceEvent};

use super::MobileState;

const MAX_WAV_BYTES: usize = 10 * 1024 * 1024; // 10 MiB safety cap

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationPrompt {
    pub id: String,
    pub clip_key: String,
    pub lang: String,
    pub text: String,
    pub split: String,
    pub kind: String,
    pub recorded: bool,
}

#[derive(Debug, Deserialize)]
pub struct PromptsQuery {
    pub distance: Option<String>,
    pub tv: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MuteReq {
    pub muted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppliedConstraints {
    pub echo_cancellation: Option<bool>,
    pub noise_suppression: Option<bool>,
    pub auto_gain_control: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct SaveClipReq {
    pub id: String,
    pub lang: String,
    pub text: String,
    #[serde(default)]
    pub split: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub distance: Option<String>,
    #[serde(default)]
    pub tv: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub constraints_applied: Option<AppliedConstraints>,
    pub wav_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OperatorManifestRecord {
    id: String,
    clip_key: String,
    lang: String,
    text: String,
    split: String,
    kind: String,
    distance: String,
    tv: String,
    device_name: String,
    sample_rate: u32,
    constraints_applied: AppliedConstraints,
    wav: String,
}

#[derive(Debug, Deserialize)]
struct SplitsFile {
    commands_held_out: Vec<String>,
    commands_dev: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ManifestLine {
    id: String,
    lang: String,
    text: String,
    #[serde(default)]
    kind: Option<String>,
}

fn eval_root() -> PathBuf {
    std::env::var_os("BUTTERSAUCE_EVAL_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| crate::config::default_repo_dir().join("eval"))
}

fn train_prompts_path() -> PathBuf {
    eval_root().join("train_prompts.jsonl")
}

fn operator_dir() -> PathBuf {
    eval_root().join("operator_recordings")
}

fn normalize_distance(raw: Option<&str>) -> Result<&'static str, String> {
    match raw.unwrap_or("desk").trim().to_ascii_lowercase().as_str() {
        "desk" => Ok("desk"),
        "2m" => Ok("2m"),
        other => Err(format!("invalid distance '{other}' (expected desk|2m)")),
    }
}

fn normalize_tv(raw: Option<&str>) -> Result<&'static str, String> {
    match raw.unwrap_or("off").trim().to_ascii_lowercase().as_str() {
        "off" => Ok("off"),
        "on" => Ok("on"),
        other => Err(format!("invalid tv '{other}' (expected off|on)")),
    }
}

fn make_clip_key(id: &str, distance: &str, tv: &str) -> String {
    if distance == "desk" && tv == "off" {
        id.to_string()
    } else {
        format!("{id}__{distance}_tv{tv}")
    }
}

fn validate_clip_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 {
        return Err("clip id must be 1..=64 chars".into());
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("clip id contains invalid characters".into());
    }
    Ok(())
}

fn validate_wav_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 44 || bytes.len() > MAX_WAV_BYTES {
        return Err(format!("invalid WAV size: {} bytes", bytes.len()));
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("payload is not a RIFF/WAVE file".into());
    }
    Ok(())
}

fn save_clip_to_dir(
    out_dir: &Path,
    rec: &OperatorManifestRecord,
    wav_bytes: &[u8],
) -> Result<(PathBuf, usize), String> {
    validate_clip_id(&rec.id)?;
    validate_clip_id(&rec.clip_key)?;
    validate_wav_bytes(wav_bytes)?;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;

    let target = out_dir.join(format!("{}.wav", rec.clip_key));
    let tmp = out_dir.join(format!(".{}.wav.tmp", rec.clip_key));
    std::fs::write(&tmp, wav_bytes).map_err(|e| format!("write tmp wav: {e}"))?;
    std::fs::rename(&tmp, &target).map_err(|e| format!("rename wav: {e}"))?;

    let manifest_path = out_dir.join("manifest.jsonl");
    let mut records: BTreeMap<String, OperatorManifestRecord> = BTreeMap::new();
    if let Ok(existing) = std::fs::read_to_string(&manifest_path) {
        for line in existing.lines().filter(|l| !l.trim().is_empty()) {
            if let Ok(parsed) = serde_json::from_str::<OperatorManifestRecord>(line) {
                records.insert(parsed.clip_key.clone(), parsed);
            }
        }
    }
    let mut saved_rec = rec.clone();
    saved_rec.wav = target.display().to_string();
    records.insert(saved_rec.clip_key.clone(), saved_rec);

    let lines: Vec<String> = records
        .values()
        .filter_map(|r| serde_json::to_string(r).ok())
        .collect();
    let manifest_tmp = out_dir.join(".manifest.jsonl.tmp");
    let body = if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    std::fs::write(&manifest_tmp, body).map_err(|e| format!("write manifest: {e}"))?;
    std::fs::rename(&manifest_tmp, &manifest_path).map_err(|e| format!("rename manifest: {e}"))?;
    Ok((target, records.len()))
}

fn load_prompts(distance: &str, tv: &str) -> Result<Vec<CalibrationPrompt>, String> {
    let root = eval_root();
    let splits: SplitsFile = serde_json::from_str(
        &std::fs::read_to_string(root.join("splits.json"))
            .map_err(|e| format!("read splits.json: {e}"))?,
    )
    .map_err(|e| format!("parse splits.json: {e}"))?;
    let held: HashSet<String> = splits.commands_held_out.into_iter().collect();
    let dev: HashSet<String> = splits.commands_dev.into_iter().collect();
    let out_dir = operator_dir();
    let mut prompts = Vec::new();

    let eval_raw = std::fs::read_to_string(root.join("commands/manifest.jsonl"))
        .map_err(|e| format!("read commands/manifest.jsonl: {e}"))?;
    for line in eval_raw.lines().filter(|l| !l.trim().is_empty()) {
        let m: ManifestLine =
            serde_json::from_str(line).map_err(|e| format!("parse manifest line: {e}"))?;
        let split = if held.contains(&m.id) {
            "held_out"
        } else if dev.contains(&m.id) {
            "dev"
        } else {
            "other"
        };
        let clip_key = make_clip_key(&m.id, distance, tv);
        let recorded = out_dir.join(format!("{clip_key}.wav")).exists();
        prompts.push(CalibrationPrompt {
            id: m.id,
            clip_key,
            lang: m.lang,
            text: m.text,
            split: split.to_string(),
            kind: m.kind.unwrap_or_else(|| "clear".into()),
            recorded,
        });
    }

    let tpath = train_prompts_path();
    if let Ok(train_raw) = std::fs::read_to_string(&tpath) {
        for line in train_raw.lines().filter(|l| !l.trim().is_empty()) {
            if let Ok(m) = serde_json::from_str::<ManifestLine>(line) {
                let clip_key = make_clip_key(&m.id, distance, tv);
                let recorded = out_dir.join(format!("{clip_key}.wav")).exists();
                prompts.push(CalibrationPrompt {
                    id: m.id,
                    clip_key,
                    lang: m.lang,
                    text: m.text,
                    split: "train".to_string(),
                    kind: m.kind.unwrap_or_else(|| "clear".into()),
                    recorded,
                });
            }
        }
    }
    Ok(prompts)
}

pub async fn calibration_page() -> Html<&'static str> {
    Html(CALIBRATION_HTML)
}

pub async fn calibration_prompts(
    Query(q): Query<PromptsQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let distance = normalize_distance(q.distance.as_deref()).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
    })?;
    let tv = normalize_tv(q.tv.as_deref()).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
    })?;
    let prompts = load_prompts(distance, tv).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        )
    })?;
    let recorded_count = prompts.iter().filter(|p| p.recorded).count();
    Ok(Json(json!({
        "ok": true,
        "output_dir": operator_dir().display().to_string(),
        "distance": distance,
        "tv": tv,
        "total": prompts.len(),
        "recorded": recorded_count,
        "prompts": prompts,
    })))
}

pub async fn calibration_mute(
    State(state): State<MobileState>,
    Json(req): Json<MuteReq>,
) -> Json<Value> {
    if req.muted {
        state
            .bb
            .emit(ButtersauceEvent::audio(AudioCommand::Cancel {
                reason: "voice_calibration".into(),
            }))
            .await;
    }
    state
        .bb
        .emit(ButtersauceEvent::audio(AudioCommand::SetCalibrationMute {
            muted: req.muted,
        }))
        .await;
    Json(json!({ "ok": true, "muted": req.muted, "ttl_secs": 30 }))
}

pub async fn calibration_save(
    Json(req): Json<SaveClipReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let distance = normalize_distance(req.distance.as_deref()).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
    })?;
    let tv = normalize_tv(req.tv.as_deref()).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
    })?;
    let wav_bytes = base64::engine::general_purpose::STANDARD
        .decode(req.wav_b64.trim())
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("base64 decode: {e}") })),
            )
        })?;
    let clip_key = make_clip_key(&req.id, distance, tv);
    let rec = OperatorManifestRecord {
        id: req.id.clone(),
        clip_key: clip_key.clone(),
        lang: req.lang.clone(),
        text: req.text.clone(),
        split: req.split.unwrap_or_else(|| "unknown".into()),
        kind: req.kind.unwrap_or_else(|| "clear".into()),
        distance: distance.to_string(),
        tv: tv.to_string(),
        device_name: req.device_name.unwrap_or_else(|| "unknown".into()),
        sample_rate: req.sample_rate.unwrap_or(16_000),
        constraints_applied: req.constraints_applied.unwrap_or_default(),
        wav: String::new(),
    };
    let (saved_path, recorded_total) = save_clip_to_dir(&operator_dir(), &rec, &wav_bytes)
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": e })),
            )
        })?;
    Ok(Json(json!({
        "ok": true,
        "id": req.id,
        "clip_key": clip_key,
        "distance": distance,
        "tv": tv,
        "path": saved_path.display().to_string(),
        "bytes": wav_bytes.len(),
        "recorded_total": recorded_total,
    })))
}

const CALIBRATION_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>BUTTERSAUCE · Voice Calibration</title>
<style>
  :root{--bg:#070b14;--card:#0e1628;--border:#1e2d4d;--cyan:#38bdf8;--green:#22c55e;--red:#ef4444;--amber:#f59e0b;--txt:#e2e8f0;--muted:#94a3b8}
  *{box-sizing:border-box}
  body{margin:0;min-height:100vh;background:radial-gradient(circle at top,#101d38,var(--bg));color:var(--txt);font-family:Inter,system-ui,sans-serif;display:flex;align-items:center;justify-content:center;padding:20px}
  .wrap{width:100%;max-width:820px;background:var(--card);border:1px solid var(--border);border-radius:18px;padding:24px;box-shadow:0 20px 60px rgba(0,0,0,.5)}
  h1{margin:0 0 6px;font-size:20px;letter-spacing:.04em;color:var(--cyan)}
  .sub{color:var(--muted);font-size:13px;margin-bottom:14px}
  .row{display:flex;gap:10px;align-items:center;flex-wrap:wrap;margin-bottom:12px}
  label{font-size:12px;color:var(--muted)}
  input,select{background:#091020;border:1px solid var(--border);color:var(--txt);padding:8px 12px;border-radius:8px;font-size:13px}
  button{background:#162444;border:1px solid var(--border);color:var(--txt);padding:10px 16px;border-radius:10px;font-weight:600;cursor:pointer;font-size:14px}
  button:hover{border-color:var(--cyan)}
  button.primary{background:#0284c7;border-color:#38bdf8;color:#fff}
  button.rec{background:#991b1b;border-color:var(--red);color:#fff}
  button.save{background:#15803d;border-color:var(--green);color:#fff}
  button:disabled{opacity:.45;cursor:not-allowed}
  .prompt-box{background:#091020;border:1px solid var(--border);border-radius:14px;padding:22px;margin:14px 0;text-align:center}
  .meta{font-size:12px;color:var(--cyan);text-transform:uppercase;letter-spacing:.08em;margin-bottom:10px}
  .phrase{font-size:23px;font-weight:600;line-height:1.35}
  .badge{display:inline-block;padding:2px 8px;border-radius:99px;font-size:11px;margin-left:6px;background:#1e293b;color:var(--amber)}
  .meter{height:10px;background:#091020;border-radius:99px;overflow:hidden;border:1px solid var(--border);margin:10px 0}
  .meter>div{height:100%;width:0%;background:linear-gradient(90deg,var(--cyan),var(--green));transition:width 40ms linear}
  .status{font-size:13px;color:var(--muted);min-height:20px}
  .devinfo{font-size:12px;color:#93c5fd;margin-bottom:10px;font-family:monospace}
</style>
</head>
<body>
<div class="wrap">
  <h1>BUTTERSAUCE · VOICE CALIBRATION</h1>
  <div class="sub">Raw mic capture (<code>echoCancellation=false</code>, <code>noiseSuppression=false</code>, <code>autoGainControl=false</code>) with 10s mute heartbeat (auto-unmutes after 30s if tab closes). Press <b>Space</b> to start/stop.</div>

  <div class="row">
    <input id="tok" type="password" placeholder="BUTTERSAUCE Bearer Token (from .env)" style="flex:1"/>
    <button onclick="connect()">Connect &amp; Mute BUTTERSAUCE</button>
    <button onclick="resumeButtersauce()">Resume Live BUTTERSAUCE</button>
  </div>

  <div class="row">
    <label>Mic:</label>
    <select id="micSel" onchange="switchMic()" style="flex:1;min-width:220px"><option value="">(Click Refresh / Connect to list mics)</option></select>
    <button onclick="refreshMics()">Refresh Mics</button>
  </div>
  <div id="devinfo" class="devinfo">Active mic: not initialized</div>

  <div class="row">
    <label>Split:</label>
    <select id="splitSel" onchange="render()">
      <option value="held_out">Held-Out Eval (50)</option>
      <option value="dev">Dev Eval (50)</option>
      <option value="train">Training Set (400)</option>
      <option value="all">All</option>
    </select>
    <label>Distance:</label>
    <select id="distSel" onchange="reloadPrompts()">
      <option value="desk">desk</option>
      <option value="2m">2m</option>
    </select>
    <label>TV:</label>
    <select id="tvSel" onchange="reloadPrompts()">
      <option value="off">off</option>
      <option value="on">on</option>
    </select>
    <span id="prog" class="sub" style="margin:0">Not connected</span>
  </div>

  <div class="prompt-box">
    <div id="meta" class="meta">WAITING FOR CONNECTION</div>
    <div id="phrase" class="phrase">Enter your BUTTERSAUCE token and click Connect.</div>
  </div>

  <div class="meter"><div id="bar"></div></div>

  <div class="row" style="justify-content:center">
    <button id="btnRec" class="primary" disabled onclick="toggleRec()">● Record (Space)</button>
    <button id="btnPlay" disabled onclick="playPreview()">▶ Play</button>
    <button id="btnSave" class="save" disabled onclick="saveClip()">✓ Save &amp; Next</button>
    <button id="btnSkip" disabled onclick="nextUnrecorded(true)">Skip →</button>
  </div>
  <div id="status" class="status"></div>
</div>
<script>
let allPrompts = [], curIdx = 0, token = localStorage.getItem('buttersauce_cal_token') || '';
let audioCtx = null, mediaStream = null, processor = null, chunks = [], sampleRate = 48000;
let activeDeviceName = 'unknown', appliedConstraints = { echo_cancellation: null, noise_suppression: null, auto_gain_control: null };
let recording = false, lastWavBytes = null, lastWavUrl = null, heartbeatTimer = null;
document.getElementById('tok').value = token;

function headers() { return { 'Content-Type': 'application/json', 'Authorization': 'Bearer ' + token }; }
function setStatus(s) { document.getElementById('status').textContent = s; }

function filtered() {
  const mode = document.getElementById('splitSel').value;
  return mode === 'all' ? allPrompts : allPrompts.filter(p => p.split === mode);
}

async function refreshMics() {
  try {
    const tmp = await navigator.mediaDevices.getUserMedia({ audio: true });
    tmp.getTracks().forEach(t => t.stop());
  } catch (e) { setStatus('Mic permission needed: ' + e.message); return; }
  const devs = (await navigator.mediaDevices.enumerateDevices()).filter(d => d.kind === 'audioinput');
  const sel = document.getElementById('micSel');
  const prev = sel.value;
  sel.innerHTML = '';
  for (const d of devs) {
    const opt = document.createElement('option');
    opt.value = d.deviceId;
    opt.textContent = d.label || ('Mic ' + d.deviceId.slice(0, 8));
    sel.appendChild(opt);
  }
  if (prev && [...sel.options].some(o => o.value === prev)) sel.value = prev;
}

async function initAudioStream() {
  if (mediaStream) { mediaStream.getTracks().forEach(t => t.stop()); mediaStream = null; }
  if (processor) { processor.disconnect(); processor = null; }
  const devId = document.getElementById('micSel').value;
  const audioConstraints = {
    echoCancellation: { exact: false },
    noiseSuppression: { exact: false },
    autoGainControl: { exact: false },
  };
  if (devId) audioConstraints.deviceId = { exact: devId };
  try {
    mediaStream = await navigator.mediaDevices.getUserMedia({ audio: audioConstraints });
  } catch (_) {
    const fallback = { echoCancellation: false, noiseSuppression: false, autoGainControl: false };
    if (devId) fallback.deviceId = { exact: devId };
    mediaStream = await navigator.mediaDevices.getUserMedia({ audio: fallback });
  }
  const track = mediaStream.getAudioTracks()[0];
  const st = track.getSettings ? track.getSettings() : {};
  activeDeviceName = track.label || 'unknown';
  appliedConstraints = {
    echo_cancellation: st.echoCancellation ?? null,
    noise_suppression: st.noiseSuppression ?? null,
    auto_gain_control: st.autoGainControl ?? null,
  };
  if (!audioCtx) audioCtx = new AudioContext();
  sampleRate = st.sampleRate || audioCtx.sampleRate;
  const src = audioCtx.createMediaStreamSource(mediaStream);
  processor = audioCtx.createScriptProcessor(4096, 1, 1);
  processor.onaudioprocess = (e) => {
    const ch = e.inputBuffer.getChannelData(0);
    let sq = 0; for (let i = 0; i < ch.length; i++) sq += ch[i] * ch[i];
    document.getElementById('bar').style.width = Math.min(100, Math.sqrt(sq / ch.length) * 350) + '%';
    if (recording) chunks.push(new Float32Array(ch));
  };
  src.connect(processor);
  processor.connect(audioCtx.destination);
  document.getElementById('devinfo').textContent =
    `Active mic: ${activeDeviceName} | rate=${sampleRate}Hz | EC=${appliedConstraints.echo_cancellation} NS=${appliedConstraints.noise_suppression} AGC=${appliedConstraints.auto_gain_control}`;
}

async function switchMic() { if (mediaStream) await initAudioStream(); }

async function sendMute(muted) {
  if (!token) return;
  await fetch('/api/voice/calibration/mute', { method: 'POST', headers: headers(), body: JSON.stringify({ muted }) });
}

async function reloadPrompts() {
  if (!token) return;
  const dist = document.getElementById('distSel').value;
  const tv = document.getElementById('tvSel').value;
  const res = await fetch(`/api/voice/calibration/prompts?distance=${dist}&tv=${tv}`, { headers: headers() });
  if (!res.ok) { setStatus('Auth failed (' + res.status + ').'); return; }
  const data = await res.json();
  allPrompts = data.prompts || [];
  curIdx = 0;
  nextUnrecorded(false);
}

async function connect() {
  token = document.getElementById('tok').value.trim();
  localStorage.setItem('buttersauce_cal_token', token);
  setStatus('Muting live BUTTERSAUCE, enumerating mics & loading prompts...');
  await sendMute(true);
  if (heartbeatTimer) clearInterval(heartbeatTimer);
  heartbeatTimer = setInterval(() => sendMute(true), 10000);
  await refreshMics();
  await initAudioStream();
  await reloadPrompts();
  document.getElementById('btnRec').disabled = false;
  document.getElementById('btnSkip').disabled = false;
  setStatus('Live BUTTERSAUCE muted (10s heartbeat active, 30s auto-unmute failsafe). Ready.');
}

async function resumeButtersauce() {
  if (heartbeatTimer) { clearInterval(heartbeatTimer); heartbeatTimer = null; }
  await sendMute(false);
  setStatus('Live BUTTERSAUCE unmuted and resumed.');
}

function nextUnrecorded(advance) {
  const list = filtered();
  if (!list.length) return render();
  let start = advance ? (curIdx + 1) % list.length : curIdx;
  for (let i = 0; i < list.length; i++) {
    const idx = (start + i) % list.length;
    if (!list[idx].recorded) { curIdx = idx; return render(); }
  }
  curIdx = start;
  render();
}

function render() {
  const list = filtered();
  const done = list.filter(p => p.recorded).length;
  const dist = document.getElementById('distSel').value;
  const tv = document.getElementById('tvSel').value;
  document.getElementById('prog').textContent = `Recorded (${dist}, tv=${tv}): ${done} / ${list.length}`;
  if (!list.length) return;
  const p = list[Math.min(curIdx, list.length - 1)];
  const kindTag = p.kind === 'unclear' ? ' [UNCLEAR/MUMBLE]' : '';
  document.getElementById('meta').textContent = `${p.clip_key} · ${p.lang.toUpperCase()} · ${p.split.toUpperCase()}${kindTag}${p.recorded ? ' · RECORDED ✓' : ''}`;
  document.getElementById('phrase').textContent = p.text;
  lastWavBytes = null;
  document.getElementById('btnPlay').disabled = true;
  document.getElementById('btnSave').disabled = true;
}

function downsampleTo16k(samples, inRate) {
  if (inRate === 16000) return samples;
  const ratio = inRate / 16000;
  const outLen = Math.floor(samples.length / ratio);
  const out = new Float32Array(outLen);
  for (let i = 0; i < outLen; i++) {
    const start = Math.floor(i * ratio);
    const end = Math.min(samples.length, Math.floor((i + 1) * ratio));
    let sum = 0;
    for (let j = start; j < end; j++) sum += samples[j];
    out[i] = sum / Math.max(1, end - start);
  }
  return out;
}

function encodeWav16k(floatSamples) {
  const buf = new ArrayBuffer(44 + floatSamples.length * 2);
  const v = new DataView(buf);
  const str = (off, s) => { for (let i = 0; i < s.length; i++) v.setUint8(off + i, s.charCodeAt(i)); };
  str(0, 'RIFF'); v.setUint32(4, 36 + floatSamples.length * 2, true); str(8, 'WAVE');
  str(12, 'fmt '); v.setUint32(16, 16, true); v.setUint16(20, 1, true); v.setUint16(22, 1, true);
  v.setUint32(24, 16000, true); v.setUint32(28, 32000, true); v.setUint16(32, 2, true); v.setUint16(34, 16, true);
  str(36, 'data'); v.setUint32(40, floatSamples.length * 2, true);
  for (let i = 0; i < floatSamples.length; i++) {
    const s = Math.max(-1, Math.min(1, floatSamples[i]));
    v.setInt16(44 + i * 2, s < 0 ? s * 0x8000 : s * 0x7fff, true);
  }
  return new Uint8Array(buf);
}

async function toggleRec() {
  if (!recording) {
    if (!mediaStream) await initAudioStream();
    chunks = [];
    recording = true;
    const btn = document.getElementById('btnRec');
    btn.className = 'rec';
    btn.textContent = '■ Stop (Space)';
    setStatus('Recording... speak naturally now.');
  } else {
    recording = false;
    const btn = document.getElementById('btnRec');
    btn.className = 'primary';
    btn.textContent = '● Record (Space)';
    const total = chunks.reduce((a, b) => a + b.length, 0);
    const merged = new Float32Array(total);
    let off = 0; for (const c of chunks) { merged.set(c, off); off += c.length; }
    const pcm16k = downsampleTo16k(merged, audioCtx ? audioCtx.sampleRate : sampleRate);
    lastWavBytes = encodeWav16k(pcm16k);
    if (lastWavUrl) URL.revokeObjectURL(lastWavUrl);
    lastWavUrl = URL.createObjectURL(new Blob([lastWavBytes], { type: 'audio/wav' }));
    document.getElementById('btnPlay').disabled = false;
    document.getElementById('btnSave').disabled = false;
    setStatus(`Captured ${(pcm16k.length / 16000).toFixed(2)}s (${lastWavBytes.length} bytes). Review or Save & Next.`);
  }
}

function playPreview() { if (lastWavUrl) new Audio(lastWavUrl).play(); }

async function saveClip() {
  if (!lastWavBytes) return;
  const list = filtered();
  const p = list[curIdx];
  let bin = '';
  for (let i = 0; i < lastWavBytes.length; i++) bin += String.fromCharCode(lastWavBytes[i]);
  const wav_b64 = btoa(bin);
  const res = await fetch('/api/voice/calibration/save', {
    method: 'POST', headers: headers(),
    body: JSON.stringify({
      id: p.id, lang: p.lang, text: p.text, split: p.split, kind: p.kind,
      distance: document.getElementById('distSel').value,
      tv: document.getElementById('tvSel').value,
      device_name: activeDeviceName,
      sample_rate: sampleRate,
      constraints_applied: appliedConstraints,
      wav_b64,
    }),
  });
  const data = await res.json();
  if (!res.ok || !data.ok) { setStatus('Save failed: ' + (data.error || res.status)); return; }
  p.recorded = true;
  setStatus(`Saved ${data.clip_key}.wav (${data.recorded_total} total in manifest).`);
  nextUnrecorded(true);
}

window.addEventListener('keydown', (e) => {
  if (e.code === 'Space' && document.activeElement.tagName !== 'INPUT' && document.activeElement.tagName !== 'SELECT') {
    e.preventDefault();
    if (!document.getElementById('btnRec').disabled) toggleRec();
  }
});
window.addEventListener('beforeunload', () => {
  if (heartbeatTimer) clearInterval(heartbeatTimer);
});
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_id_condition_suffix_and_wav_validation() {
        assert!(validate_clip_id("cmd_001_en").is_ok());
        assert!(validate_clip_id("../evil").is_err());
        assert!(validate_clip_id("").is_err());
        assert_eq!(make_clip_key("cmd_001_en", "desk", "off"), "cmd_001_en");
        assert_eq!(
            make_clip_key("cmd_001_en", "2m", "on"),
            "cmd_001_en__2m_tvon"
        );
        assert!(normalize_distance(Some("5m")).is_err());
        assert!(normalize_tv(Some("maybe")).is_err());
        assert!(validate_wav_bytes(b"not a wav").is_err());

        let mut wav = vec![0u8; 64];
        wav[0..4].copy_from_slice(b"RIFF");
        wav[8..12].copy_from_slice(b"WAVE");
        assert!(validate_wav_bytes(&wav).is_ok());
    }

    #[test]
    fn save_clip_persists_conditions_device_and_constraints() {
        let dir =
            std::env::temp_dir().join(format!("buttersauce-cal-test-{}", uuid::Uuid::new_v4()));
        let mut wav = vec![0u8; 64];
        wav[0..4].copy_from_slice(b"RIFF");
        wav[8..12].copy_from_slice(b"WAVE");
        let rec = OperatorManifestRecord {
            id: "cmd_001_en".into(),
            clip_key: make_clip_key("cmd_001_en", "2m", "on"),
            lang: "en".into(),
            text: "Check my CPU.".into(),
            split: "held_out".into(),
            kind: "clear".into(),
            distance: "2m".into(),
            tv: "on".into(),
            device_name: "Logitech Brio Desk Mic".into(),
            sample_rate: 48_000,
            constraints_applied: AppliedConstraints {
                echo_cancellation: Some(false),
                noise_suppression: Some(false),
                auto_gain_control: Some(false),
            },
            wav: String::new(),
        };
        let (path, count) = save_clip_to_dir(&dir, &rec, &wav).expect("save");
        assert_eq!(count, 1);
        assert!(path.ends_with("cmd_001_en__2m_tvon.wav"));
        let manifest = std::fs::read_to_string(dir.join("manifest.jsonl")).expect("manifest");
        assert!(manifest.contains("\"distance\":\"2m\""));
        assert!(manifest.contains("\"tv\":\"on\""));
        assert!(manifest.contains("\"device_name\":\"Logitech Brio Desk Mic\""));
        assert!(manifest.contains("\"echo_cancellation\":false"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
