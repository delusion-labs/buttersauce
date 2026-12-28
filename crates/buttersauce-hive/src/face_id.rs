//! Local YuNet + SFace face gallery for Vision LOOK / live overlay.
//! Matching stays on-device. Missing models fail closed: detection is skipped, names are never invented.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use image::imageops::FilterType;
use image::{Rgb, RgbImage};
use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};

const YUNET_SIZE: u32 = 640;
const SFACE_SIZE: u32 = 112;
const EMBED_DIM: usize = 128;
const DETECT_SCORE: f32 = 0.70;
const NMS_IOU: f32 = 0.30;
const MATCH_COSINE: f32 = 0.40;
const MATCH_MARGIN: f32 = 0.06;
const MAX_SAMPLES: usize = 8;

const SFACE_DST: [(f32, f32); 5] = [
    (38.2946, 51.6963),
    (73.5318, 51.5014),
    (56.0252, 71.7366),
    (41.5493, 92.3655),
    (70.7299, 92.2041),
];

#[derive(Debug, Clone)]
pub struct FaceDet {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub score: f32,
    pub kps: [(f32, f32); 5],
}

#[derive(Debug, Clone)]
pub struct FaceHit {
    pub det: FaceDet,
    pub name: Option<String>,
    pub cosine: f32,
    pub enrolled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct FaceScan {
    pub width: u32,
    pub height: u32,
    pub faces: Vec<FaceHit>,
    pub engine: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FacePerson {
    centroid: Vec<f32>,
    #[serde(default)]
    samples: Vec<Vec<f32>>,
    #[serde(default)]
    sample_count: usize,
    #[serde(default)]
    updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FaceGallery {
    version: u32,
    model: String,
    dim: usize,
    people: std::collections::HashMap<String, FacePerson>,
}

impl Default for FaceGallery {
    fn default() -> Self {
        Self {
            version: 1,
            model: "opencv/sface_2021dec".into(),
            dim: EMBED_DIM,
            people: std::collections::HashMap::new(),
        }
    }
}

struct FaceEngine {
    yunet: Mutex<Session>,
    sface: Mutex<Session>,
}

static ORT_ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();
static ENGINE: OnceLock<Result<FaceEngine, String>> = OnceLock::new();

fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("BUTTERSAUCE_DATA_DIR") {
        let t = d.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(r) = std::env::var("BUTTERSAUCE_ROOT").or_else(|_| std::env::var("BUTTERSAUCE_REPO"))
    {
        let t = r.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("data");
        }
    }
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"))
}

fn gallery_path() -> PathBuf {
    std::env::var("BUTTERSAUCE_FACE_GALLERY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir().join("face_gallery.json"))
}

fn model_candidates(file: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(root) =
        std::env::var("BUTTERSAUCE_ROOT").or_else(|_| std::env::var("BUTTERSAUCE_REPO"))
    {
        let t = root.trim();
        if !t.is_empty() {
            out.push(PathBuf::from(t).join("models/face").join(file));
        }
    }
    out.push(PathBuf::from("models/face").join(file));
    out.push(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../models/face")).join(file));
    if let Ok(home) = std::env::var("HOME") {
        out.push(
            PathBuf::from(home)
                .join("buttersauce/models/face")
                .join(file),
        );
    }
    out
}

fn find_model(file: &str) -> Option<PathBuf> {
    model_candidates(file).into_iter().find(|p| p.exists())
}

fn find_ort_dylib() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ORT_DYLIB_PATH") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    for candidate in [
        "/usr/lib/firefox/libonnxruntime.so",
        "/usr/lib/x86_64-linux-gnu/libonnxruntime.so",
        "/usr/lib/libonnxruntime.so",
        "/usr/local/lib/libonnxruntime.so",
    ] {
        let pb = PathBuf::from(candidate);
        if pb.exists() {
            return Some(pb);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let user_lib = PathBuf::from(home).join(".local/lib/libonnxruntime.so");
        if user_lib.exists() {
            return Some(user_lib);
        }
    }
    None
}

fn ort_env() -> Result<&'static ort::environment::Environment, String> {
    let res = ORT_ENV.get_or_init(|| {
        let dylib = find_ort_dylib().ok_or_else(|| "no libonnxruntime.so found".to_string())?;
        ort::init_from(dylib.to_string_lossy().as_ref())
            .map_err(|e| format!("ort::init_from: {e}"))?
            .with_name("buttersauce-face")
            .build()
            .map_err(|e| format!("ort build: {e}"))
    });
    res.as_ref().map_err(|e| e.clone())
}

fn load_session(path: &Path) -> Result<Session, String> {
    let env = ort_env()?;
    Session::builder(env)
        .map_err(|e| format!("Session::builder: {e}"))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| format!("opt_level: {e}"))?
        .with_intra_threads(1)
        .map_err(|e| format!("intra_threads: {e}"))?
        .commit_from_file(path)
        .map_err(|e| format!("commit_from_file: {e}"))
}

fn engine() -> Result<&'static FaceEngine, String> {
    let res = ENGINE.get_or_init(|| {
        let yunet = find_model("face_detection_yunet_2023mar.onnx")
            .ok_or_else(|| "YuNet face detector model missing".to_string())?;
        let sface = find_model("face_recognition_sface_2021dec.onnx")
            .ok_or_else(|| "SFace recognizer model missing".to_string())?;
        let engine = FaceEngine {
            yunet: Mutex::new(load_session(&yunet)?),
            sface: Mutex::new(load_session(&sface)?),
        };
        info!(
            yunet = %yunet.display(),
            sface = %sface.display(),
            "local face gallery online (YuNet + SFace)"
        );
        Ok(engine)
    });
    res.as_ref().map_err(|e| e.clone())
}

fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let norm = v
        .iter()
        .map(|&x| (x as f64) * (x as f64))
        .sum::<f64>()
        .sqrt();
    if norm <= 1e-8 {
        return vec![0.0; v.len()];
    }
    v.iter().map(|&x| ((x as f64) / norm) as f32).collect()
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

fn iou(a: &FaceDet, b: &FaceDet) -> f32 {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = (a.x + a.w).min(b.x + b.w);
    let y2 = (a.y + a.h).min(b.y + b.h);
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let union = a.w * a.h + b.w * b.h - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

fn nms(mut dets: Vec<FaceDet>) -> Vec<FaceDet> {
    dets.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep = Vec::new();
    for det in dets {
        if keep.iter().all(|k: &FaceDet| iou(&det, k) < NMS_IOU) {
            keep.push(det);
        }
    }
    keep
}

fn decode_jpeg_rgb(jpeg: &[u8]) -> Result<RgbImage, String> {
    image::load_from_memory(jpeg)
        .map_err(|e| format!("jpeg decode: {e}"))
        .map(|img| img.to_rgb8())
}

struct Letterbox {
    canvas: RgbImage,
    scale: f32,
    pad_x: f32,
    pad_y: f32,
}

fn letterbox_640(img: &RgbImage) -> Letterbox {
    let (w, h) = img.dimensions();
    let scale = (YUNET_SIZE as f32 / w as f32).min(YUNET_SIZE as f32 / h as f32);
    let nw = ((w as f32) * scale).round().max(1.0) as u32;
    let nh = ((h as f32) * scale).round().max(1.0) as u32;
    let resized = image::imageops::resize(img, nw, nh, FilterType::Triangle);
    let mut canvas = RgbImage::from_pixel(YUNET_SIZE, YUNET_SIZE, Rgb([0, 0, 0]));
    let pad_x = (YUNET_SIZE - nw) / 2;
    let pad_y = (YUNET_SIZE - nh) / 2;
    image::imageops::overlay(&mut canvas, &resized, pad_x, pad_y);
    Letterbox {
        canvas,
        scale,
        pad_x: pad_x as f32,
        pad_y: pad_y as f32,
    }
}

fn yunet_input(canvas: &RgbImage) -> Vec<f32> {
    let mut blob = vec![0.0f32; 3 * (YUNET_SIZE as usize) * (YUNET_SIZE as usize)];
    let plane = (YUNET_SIZE * YUNET_SIZE) as usize;
    for y in 0..YUNET_SIZE {
        for x in 0..YUNET_SIZE {
            let p = canvas.get_pixel(x, y).0;
            let idx = (y * YUNET_SIZE + x) as usize;
            // YuNet expects BGR 0-255.
            blob[idx] = p[2] as f32;
            blob[plane + idx] = p[1] as f32;
            blob[2 * plane + idx] = p[0] as f32;
        }
    }
    blob
}

fn tensor_f32(outputs: &ort::session::SessionOutputs<'_>, name: &str) -> Result<Vec<f32>, String> {
    outputs[name]
        .try_extract_tensor::<f32>()
        .map(|(_, data)| data.to_vec())
        .map_err(|e| format!("extract {name}: {e}"))
}

fn detect_faces(engine: &FaceEngine, img: &RgbImage) -> Result<Vec<FaceDet>, String> {
    let lb = letterbox_640(img);
    let blob = yunet_input(&lb.canvas);
    let tensor = Tensor::from_array(([1usize, 3, YUNET_SIZE as usize, YUNET_SIZE as usize], blob))
        .map_err(|e| format!("yunet tensor: {e}"))?;
    let mut session = engine
        .yunet
        .lock()
        .map_err(|_| "yunet lock poisoned".to_string())?;
    let outputs = session
        .run(ort::inputs!["input" => tensor])
        .map_err(|e| format!("yunet run: {e}"))?;

    let mut dets = Vec::new();
    for stride in [8u32, 16, 32] {
        let cls = tensor_f32(&outputs, &format!("cls_{stride}"))?;
        let obj = tensor_f32(&outputs, &format!("obj_{stride}"))?;
        let bbox = tensor_f32(&outputs, &format!("bbox_{stride}"))?;
        let kps = tensor_f32(&outputs, &format!("kps_{stride}"))?;
        let cols = YUNET_SIZE / stride;
        let n = (cols * cols) as usize;
        if cls.len() < n || obj.len() < n || bbox.len() < n * 4 || kps.len() < n * 10 {
            return Err(format!("yunet stride {stride} output shape mismatch"));
        }
        for idx in 0..n {
            let score = (cls[idx].max(0.0) * obj[idx].max(0.0)).sqrt();
            if score < DETECT_SCORE {
                continue;
            }
            let row = (idx as u32) / cols;
            let col = (idx as u32) % cols;
            let cx = (col as f32 + bbox[idx * 4]) * stride as f32;
            let cy = (row as f32 + bbox[idx * 4 + 1]) * stride as f32;
            let bw = bbox[idx * 4 + 2].exp() * stride as f32;
            let bh = bbox[idx * 4 + 3].exp() * stride as f32;
            let mut landmarks = [(0.0f32, 0.0f32); 5];
            for k in 0..5 {
                let px = (col as f32 + kps[idx * 10 + k * 2]) * stride as f32;
                let py = (row as f32 + kps[idx * 10 + k * 2 + 1]) * stride as f32;
                landmarks[k] = ((px - lb.pad_x) / lb.scale, (py - lb.pad_y) / lb.scale);
            }
            dets.push(FaceDet {
                x: (cx - bw / 2.0 - lb.pad_x) / lb.scale,
                y: (cy - bh / 2.0 - lb.pad_y) / lb.scale,
                w: bw / lb.scale,
                h: bh / lb.scale,
                score,
                kps: landmarks,
            });
        }
    }
    Ok(nms(dets))
}

fn similarity_2x3(src: &[(f32, f32); 5], dst: &[(f32, f32); 5]) -> Option<[f32; 6]> {
    let mut src_cx = 0.0;
    let mut src_cy = 0.0;
    let mut dst_cx = 0.0;
    let mut dst_cy = 0.0;
    for i in 0..5 {
        src_cx += src[i].0;
        src_cy += src[i].1;
        dst_cx += dst[i].0;
        dst_cy += dst[i].1;
    }
    src_cx /= 5.0;
    src_cy /= 5.0;
    dst_cx /= 5.0;
    dst_cy /= 5.0;
    let mut src_var = 0.0;
    let mut a = 0.0;
    let mut b = 0.0;
    for i in 0..5 {
        let sx = src[i].0 - src_cx;
        let sy = src[i].1 - src_cy;
        let dx = dst[i].0 - dst_cx;
        let dy = dst[i].1 - dst_cy;
        src_var += sx * sx + sy * sy;
        a += sx * dx + sy * dy;
        b += sx * dy - sy * dx;
    }
    if src_var <= 1e-6 {
        return None;
    }
    let scale_cos = a / src_var;
    let scale_sin = b / src_var;
    let tx = dst_cx - scale_cos * src_cx + scale_sin * src_cy;
    let ty = dst_cy - scale_sin * src_cx - scale_cos * src_cy;
    Some([scale_cos, -scale_sin, tx, scale_sin, scale_cos, ty])
}

fn invert_2x3(m: [f32; 6]) -> Option<[f32; 6]> {
    let det = m[0] * m[4] - m[1] * m[3];
    if det.abs() <= 1e-8 {
        return None;
    }
    let inv00 = m[4] / det;
    let inv01 = -m[1] / det;
    let inv10 = -m[3] / det;
    let inv11 = m[0] / det;
    let inv02 = -(inv00 * m[2] + inv01 * m[5]);
    let inv12 = -(inv10 * m[2] + inv11 * m[5]);
    Some([inv00, inv01, inv02, inv10, inv11, inv12])
}

fn sample_rgb(img: &RgbImage, x: f32, y: f32) -> [u8; 3] {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return [0, 0, 0];
    }
    let x = x.clamp(0.0, (w - 1) as f32);
    let y = y.clamp(0.0, (h - 1) as f32);
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let dx = x - x0 as f32;
    let dy = y - y0 as f32;
    let p00 = img.get_pixel(x0, y0).0;
    let p10 = img.get_pixel(x1, y0).0;
    let p01 = img.get_pixel(x0, y1).0;
    let p11 = img.get_pixel(x1, y1).0;
    let mut out = [0u8; 3];
    for c in 0..3 {
        let v = (1.0 - dx) * (1.0 - dy) * p00[c] as f32
            + dx * (1.0 - dy) * p10[c] as f32
            + (1.0 - dx) * dy * p01[c] as f32
            + dx * dy * p11[c] as f32;
        out[c] = v.round().clamp(0.0, 255.0) as u8;
    }
    out
}

fn align_face(img: &RgbImage, det: &FaceDet) -> Result<RgbImage, String> {
    let m = similarity_2x3(&det.kps, &SFACE_DST).ok_or_else(|| "face align failed".to_string())?;
    let inv = invert_2x3(m).ok_or_else(|| "face align invert failed".to_string())?;
    let mut out = RgbImage::new(SFACE_SIZE, SFACE_SIZE);
    for y in 0..SFACE_SIZE {
        for x in 0..SFACE_SIZE {
            let sx = inv[0] * x as f32 + inv[1] * y as f32 + inv[2];
            let sy = inv[3] * x as f32 + inv[4] * y as f32 + inv[5];
            out.put_pixel(x, y, Rgb(sample_rgb(img, sx, sy)));
        }
    }
    Ok(out)
}

fn sface_input(aligned: &RgbImage) -> Vec<f32> {
    let mut blob = vec![0.0f32; 3 * (SFACE_SIZE as usize) * (SFACE_SIZE as usize)];
    let plane = (SFACE_SIZE * SFACE_SIZE) as usize;
    for y in 0..SFACE_SIZE {
        for x in 0..SFACE_SIZE {
            let p = aligned.get_pixel(x, y).0;
            let idx = (y * SFACE_SIZE + x) as usize;
            // OpenCV SFace uses swapRB, so RGB 0-255.
            blob[idx] = p[0] as f32;
            blob[plane + idx] = p[1] as f32;
            blob[2 * plane + idx] = p[2] as f32;
        }
    }
    blob
}

fn embed_face(engine: &FaceEngine, img: &RgbImage, det: &FaceDet) -> Result<Vec<f32>, String> {
    let aligned = align_face(img, det)?;
    let blob = sface_input(&aligned);
    let tensor = Tensor::from_array(([1usize, 3, SFACE_SIZE as usize, SFACE_SIZE as usize], blob))
        .map_err(|e| format!("sface tensor: {e}"))?;
    let mut session = engine
        .sface
        .lock()
        .map_err(|_| "sface lock poisoned".to_string())?;
    let outputs = session
        .run(ort::inputs!["data" => tensor])
        .map_err(|e| format!("sface run: {e}"))?;
    let data = tensor_f32(&outputs, "fc1")?;
    if data.len() != EMBED_DIM {
        return Err(format!("bad face embedding dim {}", data.len()));
    }
    Ok(l2_normalize(&data))
}

fn load_gallery() -> FaceGallery {
    let path = gallery_path();
    match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|err| {
            warn!(%err, path = %path.display(), "corrupt face gallery; starting empty");
            FaceGallery::default()
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => FaceGallery::default(),
        Err(err) => {
            warn!(%err, path = %path.display(), "failed reading face gallery");
            FaceGallery::default()
        }
    }
}

fn save_gallery(gallery: &FaceGallery) -> Result<(), String> {
    let path = gallery_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let encoded = serde_json::to_string_pretty(gallery).map_err(|e| format!("serialize: {e}"))?;
    std::fs::write(&tmp, encoded).map_err(|e| format!("write tmp: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

fn match_gallery(probe: &[f32], gallery: &FaceGallery) -> (Option<String>, f32, f32) {
    if gallery.people.is_empty() {
        return (None, 0.0, 0.0);
    }
    let unit = l2_normalize(probe);
    let mut scored: Vec<(f32, String)> = gallery
        .people
        .iter()
        .filter_map(|(name, person)| {
            if person.centroid.len() != EMBED_DIM {
                return None;
            }
            Some((cosine(&unit, &l2_normalize(&person.centroid)), name.clone()))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let Some((best, name)) = scored.first().cloned() else {
        return (None, 0.0, 0.0);
    };
    let second = scored.get(1).map(|p| p.0).unwrap_or(0.0);
    let margin = best - second;
    if best >= MATCH_COSINE && (scored.len() == 1 || margin >= MATCH_MARGIN) {
        (Some(name), best, margin)
    } else {
        (None, best, margin)
    }
}

fn enroll_embedding(gallery: &mut FaceGallery, name: &str, embedding: &[f32]) {
    let unit = l2_normalize(embedding);
    let now = jiff::Timestamp::now().as_second();
    let entry = gallery
        .people
        .entry(name.to_string())
        .or_insert(FacePerson {
            centroid: unit.clone(),
            samples: Vec::new(),
            sample_count: 0,
            updated_at: now,
        });
    entry.samples.push(unit);
    if entry.samples.len() > MAX_SAMPLES {
        entry.samples.remove(0);
    }
    let mut centroid = vec![0.0f32; EMBED_DIM];
    for sample in &entry.samples {
        for (i, v) in sample.iter().enumerate() {
            centroid[i] += *v;
        }
    }
    entry.centroid = l2_normalize(&centroid);
    entry.sample_count = entry.samples.len();
    entry.updated_at = now;
}

pub fn is_placeholder_person_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n.is_empty()
        || n == "unidentified"
        || n == "unidentified person"
        || n == "unknown"
        || n == "unknown person"
        || n.starts_with("unidentified ")
}

fn last_verified_speaker() -> Option<String> {
    let path = data_dir().join("last_speaker_emb.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let status = val.pointer("/match/status").and_then(|v| v.as_str())?;
    if status != "verified" {
        return None;
    }
    val.pointer("/match/speaker")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "unknown")
        .map(ToOwned::to_owned)
}

pub fn known_people_prompt_block() -> String {
    let Ok(workspace) = buttersauce_omniscience::shared_workspace() else {
        return String::new();
    };
    let Ok(people) = workspace.list_domain("person", 16) else {
        return String::new();
    };
    let lines: Vec<String> = people
        .into_iter()
        .filter(|p| !is_placeholder_person_name(&p.title))
        .map(|p| format!("- {}", p.content.chars().take(240).collect::<String>()))
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!("\n\n[known_people]\n{}\n[/known_people]", lines.join("\n"))
    }
}

pub fn purge_placeholder_people() {
    static PURGED: OnceLock<()> = OnceLock::new();
    if PURGED.get().is_some() {
        return;
    }
    let Ok(workspace) = buttersauce_omniscience::shared_workspace() else {
        return;
    };
    if PURGED.set(()).is_err() {
        return;
    }
    let Ok(people) = workspace.list_domain("person", 100) else {
        return;
    };
    for person in people {
        if is_placeholder_person_name(&person.title) {
            if let Err(err) = workspace.delete_node(person.id) {
                warn!(%err, name = %person.title, "failed deleting placeholder person record");
            } else {
                info!(name = %person.title, "removed placeholder person record from known_people");
            }
        }
    }
}

pub fn scan_jpeg(jpeg: &[u8], enroll_operator: bool) -> Result<FaceScan, String> {
    let engine = engine()?;
    let img = decode_jpeg_rgb(jpeg)?;
    let (width, height) = img.dimensions();
    let dets = detect_faces(engine, &img)?;
    let mut gallery = load_gallery();
    let operator = crate::profile::load_profile().operator_name;
    let speaker = last_verified_speaker();
    let mut faces = Vec::new();
    let mut gallery_dirty = false;

    for det in dets {
        let embedding = match embed_face(engine, &img, &det) {
            Ok(v) => v,
            Err(err) => {
                warn!(%err, "face embedding failed");
                faces.push(FaceHit {
                    det,
                    name: None,
                    cosine: 0.0,
                    enrolled: false,
                });
                continue;
            }
        };
        let (matched, cosine, _) = match_gallery(&embedding, &gallery);
        let mut enrolled = false;
        let mut name = matched.clone();
        if enroll_operator
            && name.is_none()
            && gallery.people.is_empty()
            && !operator.trim().is_empty()
            && speaker
                .as_deref()
                .is_none_or(|s| s.eq_ignore_ascii_case(operator.trim()))
        {
            enroll_embedding(&mut gallery, operator.trim(), &embedding);
            name = Some(operator.trim().to_string());
            enrolled = true;
            gallery_dirty = true;
        } else if let Some(ref matched_name) = matched {
            enroll_embedding(&mut gallery, matched_name, &embedding);
            gallery_dirty = true;
        }
        faces.push(FaceHit {
            det,
            name,
            cosine,
            enrolled,
        });
    }
    if gallery_dirty {
        if let Err(err) = save_gallery(&gallery) {
            warn!(%err, "failed saving face gallery");
        }
    }
    Ok(FaceScan {
        width,
        height,
        faces,
        engine: "yunet+sface".into(),
    })
}

pub fn identity_prompt_block(scan: &FaceScan) -> String {
    if scan.faces.is_empty() {
        return "Local face gallery: no face detected in Frame NOW.".into();
    }
    let mut lines = vec!["Local face gallery (YuNet+SFace, on-device):".to_string()];
    for (idx, face) in scan.faces.iter().enumerate() {
        match &face.name {
            Some(name) if face.enrolled => lines.push(format!(
                "- Face {}: enrolled and identified as {name} (first local gallery sample).",
                idx + 1
            )),
            Some(name) => lines.push(format!(
                "- Face {}: identified as {name} (cosine={:.3}). Refer to this person as {name}.",
                idx + 1,
                face.cosine
            )),
            None => lines.push(format!(
                "- Face {}: detected (score={:.2}) but not in the local gallery. Describe visible traits and ask who they are; do not invent a name.",
                idx + 1,
                face.det.score
            )),
        }
    }
    lines.join("\n")
}

pub fn rewrite_analysis(analysis: &str, scan: &FaceScan) -> String {
    let mut out = analysis.trim().to_string();
    if let Some(primary) = scan.faces.iter().find(|f| f.name.is_some()) {
        if let Some(name) = primary.name.as_deref() {
            out = out.replace("UNIDENTIFIED PERSON", name);
            out = out.replace("Unidentified Person", name);
            out = out.replace("unidentified person", name);
            if !out
                .to_ascii_lowercase()
                .contains(&name.to_ascii_lowercase())
            {
                out = format!("Identity: {name} (local face match). {out}");
            }
        }
    }
    out
}

pub fn detections_json(scan: &FaceScan) -> Vec<Value> {
    let w = scan.width.max(1) as f32;
    let h = scan.height.max(1) as f32;
    scan.faces
        .iter()
        .enumerate()
        .map(|(idx, face)| {
            let label = match &face.name {
                Some(name) => name.clone(),
                None => "face".into(),
            };
            json!({
                "id": format!("face-{idx}"),
                "label": label,
                "conf": if face.name.is_some() { face.cosine.max(face.det.score) } else { face.det.score },
                "x": (face.det.x / w).clamp(0.0, 1.0),
                "y": (face.det.y / h).clamp(0.0, 1.0),
                "w": (face.det.w / w).clamp(0.0, 1.0),
                "h": (face.det.h / h).clamp(0.0, 1.0),
                "identity": face.name,
                "cosine": face.cosine,
                "enrolled": face.enrolled,
            })
        })
        .collect()
}

pub async fn fetch_and_scan_camera(enroll_operator: bool) -> Result<FaceScan, String> {
    purge_placeholder_people();
    let client = crate::frame_firewall::vision_http_client()?;
    let resp = crate::vision::cam_get(client, "http://127.0.0.1:8765/stream/camera.jpg")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("camera.jpg http_{}", resp.status().as_u16()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || scan_jpeg(&bytes, enroll_operator))
        .await
        .map_err(|e| e.to_string())?
}

pub fn attach_scan_to_payload(payload: &mut Value, scan: &FaceScan) {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("faces".into(), json!(detections_json(scan)));
        obj.insert(
            "identity".into(),
            json!({
                "engine": scan.engine,
                "count": scan.faces.len(),
                "people": scan.faces.iter().map(|f| json!({
                    "name": f.name,
                    "cosine": f.cosine,
                    "enrolled": f.enrolled,
                    "score": f.det.score,
                })).collect::<Vec<_>>(),
            }),
        );
        if let Some(analysis) = obj
            .get("analysis")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        {
            obj.insert("analysis".into(), json!(rewrite_analysis(&analysis, scan)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_person_names_are_rejected() {
        assert!(is_placeholder_person_name("UNIDENTIFIED PERSON"));
        assert!(is_placeholder_person_name(" unidentified "));
        assert!(is_placeholder_person_name("unknown person"));
        assert!(!is_placeholder_person_name("Frederico"));
    }

    #[test]
    fn cosine_match_requires_threshold() {
        let mut gallery = FaceGallery::default();
        let mut enrolled = vec![0.0; EMBED_DIM];
        enrolled[0] = 1.0;
        enroll_embedding(&mut gallery, "Ada", &enrolled);
        let mut probe = vec![0.0; EMBED_DIM];
        probe[0] = 1.0;
        let (name, cosine, _) = match_gallery(&probe, &gallery);
        assert_eq!(name.as_deref(), Some("Ada"));
        assert!(cosine > 0.99);
        let mut other = vec![0.0; EMBED_DIM];
        other[1] = 1.0;
        let (name, _, _) = match_gallery(&other, &gallery);
        assert!(name.is_none());
    }

    #[test]
    fn rewrite_replaces_unidentified_when_gallery_matches() {
        let scan = FaceScan {
            width: 1920,
            height: 1080,
            engine: "test".into(),
            faces: vec![FaceHit {
                det: FaceDet {
                    x: 10.0,
                    y: 10.0,
                    w: 20.0,
                    h: 20.0,
                    score: 0.9,
                    kps: [(0.0, 0.0); 5],
                },
                name: Some("Frederico".into()),
                cosine: 0.71,
                enrolled: false,
            }],
        };
        let rewritten = rewrite_analysis("An UNIDENTIFIED PERSON sits in a white chair.", &scan);
        assert!(rewritten.contains("Frederico"));
        assert!(!rewritten.contains("UNIDENTIFIED PERSON"));
    }

    #[test]
    fn blank_frame_detects_no_faces_when_models_present() {
        if find_model("face_detection_yunet_2023mar.onnx").is_none()
            || find_model("face_recognition_sface_2021dec.onnx").is_none()
        {
            eprintln!(
                "skipping blank_frame_detects_no_faces_when_models_present: face models absent"
            );
            return;
        }
        let img = RgbImage::from_pixel(320, 240, Rgb([12, 12, 12]));
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(img.as_raw(), 320, 240, image::ColorType::Rgb8)
            .expect("encode blank jpeg");
        let scan = scan_jpeg(&jpeg, false).expect("scan blank");
        assert!(scan.faces.is_empty());
    }
}
