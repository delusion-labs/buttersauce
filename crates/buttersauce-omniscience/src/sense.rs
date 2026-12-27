//! Sensory ingest — clipboard, browser history WAL, perceptual screen diff (CPU).

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{json, Value};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SenseError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("{0}")]
    Msg(String),
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ClipboardEvent {
    pub text: String,
    pub ts: String,
}

pub struct SenseIngest {
    pub last_clipboard: Option<String>,
    pub last_screen_hash: Option<u64>,
}

impl SenseIngest {
    pub fn new() -> Self {
        Self {
            last_clipboard: None,
            last_screen_hash: None,
        }
    }

    /// Read system clipboard once (X11/Wayland via arboard).
    pub fn poll_clipboard(&mut self) -> Result<Option<ClipboardEvent>, SenseError> {
        let mut cb = arboard::Clipboard::new().map_err(|e| SenseError::Msg(e.to_string()))?;
        let text = match cb.get_text() {
            Ok(t) => t,
            Err(_) => return Ok(None),
        };
        if text.trim().is_empty() {
            return Ok(None);
        }
        let redacted = Self::redact_secrets(&text);
        if self.last_clipboard.as_deref() == Some(redacted.as_str()) {
            return Ok(None);
        }
        self.last_clipboard = Some(redacted.clone());
        Ok(Some(ClipboardEvent {
            text: redacted,
            ts: jiff::Timestamp::now().to_string(),
        }))
    }

    /// Ingest clipboard text directly (tests / wl-paste pipe).
    pub fn ingest_clipboard_text(&mut self, text: impl Into<String>) -> ClipboardEvent {
        let redacted = Self::redact_secrets(&text.into());
        self.last_clipboard = Some(redacted.clone());
        ClipboardEvent {
            text: redacted,
            ts: jiff::Timestamp::now().to_string(),
        }
    }

    fn redact_secrets(raw: &str) -> String {
        let mut out = Vec::new();
        for line in raw.lines() {
            let t = line.trim();
            let upper = t.to_ascii_uppercase();
            if (upper.contains("API_KEY=")
                || upper.contains("SECRET=")
                || upper.contains("TOKEN=")
                || upper.contains("PASSWORD="))
                && t.contains('=')
            {
                if let Some((k, _)) = t.split_once('=') {
                    out.push(format!("{k}=[REDACTED]"));
                    continue;
                }
            }
            let words: Vec<String> = line
                .split_whitespace()
                .map(|w| {
                    let clean = w.trim_matches(|c: char| c == '"' || c == '\'' || c == ',');
                    if clean.starts_with("sk-")
                        || clean.starts_with("gsk_")
                        || clean.starts_with("AIza")
                        || clean.starts_with("ghp_")
                        || clean.starts_with("nvapi-")
                        || (clean.len() >= 32
                            && clean
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                    {
                        "[REDACTED]".to_string()
                    } else {
                        w.to_string()
                    }
                })
                .collect();
            let joined = words.join(" ");
            if joined.to_ascii_lowercase().contains("bearer ") {
                out.push("Bearer [REDACTED]".to_string());
            } else {
                out.push(joined);
            }
        }
        out.join("\n")
    }

    /// Firefox `places.sqlite` — last N URLs (read-only copy).
    pub fn read_firefox_places(
        profile_places: &Path,
        limit: usize,
    ) -> Result<Vec<Value>, SenseError> {
        if !profile_places.exists() {
            return Ok(vec![]);
        }
        let conn = Connection::open_with_flags(
            profile_places,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut stmt = conn.prepare(
            "SELECT url, title, datetime(last_visit_date/1000000, 'unixepoch') AS visited
             FROM moz_places WHERE last_visit_date > 0 ORDER BY last_visit_date DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |row| {
            Ok(json!({
                "url": row.get::<_, String>(0)?,
                "title": row.get::<_, Option<String>>(1)?,
                "visited": row.get::<_, Option<String>>(2)?,
            }))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn discover_firefox_places() -> Option<PathBuf> {
        let home = directories::UserDirs::new()?.home_dir().to_path_buf();
        let profiles = home.join(".mozilla/firefox");
        if !profiles.exists() {
            return None;
        }
        for ent in std::fs::read_dir(profiles).ok()? {
            let ent = ent.ok()?;
            let p = ent.path().join("places.sqlite");
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    /// Compute 64-bit difference hash (dHash) over a 9x8 grayscale resize.
    fn dhash_image(img: &image::DynamicImage) -> u64 {
        let luma = img
            .resize_exact(9, 8, image::imageops::FilterType::Triangle)
            .into_luma8();
        let mut hash = 0u64;
        for y in 0..8u32 {
            for x in 0..8u32 {
                let left = luma.get_pixel(x, y)[0];
                let right = luma.get_pixel(x + 1, y)[0];
                if left > right {
                    hash |= 1u64 << (y * 8 + x);
                }
            }
        }
        hash
    }

    /// Perceptual diff on PNG path — returns hash + whether changed vs last.
    pub fn screen_diff_png(&mut self, path: &Path) -> Result<Value, SenseError> {
        let img = image::open(path).map_err(|e| SenseError::Msg(e.to_string()))?;
        let hash = Self::dhash_image(&img);
        let changed = self
            .last_screen_hash
            .is_none_or(|prev| (prev ^ hash).count_ones() > 5);
        let hash_hex = format!("{hash:016x}");
        self.last_screen_hash = Some(hash);
        Ok(json!({
            "path": path.display().to_string(),
            "hash_hex": hash_hex,
            "changed": changed,
        }))
    }

    /// True when a fullscreen game / exclusive fullscreen window is focused — pause photographic memory.
    pub fn fullscreen_game_active() -> bool {
        let name = match buttersauce_sandbox::run("xdotool", &["getwindowfocus", "getwindowname"]) {
            Ok(o) => o.stdout.as_str().to_lowercase(),
            Err(err) => {
                tracing::debug!(%err, "xdotool getwindowname unavailable");
                String::new()
            }
        };
        let markers = [
            "steam",
            "proton",
            "unreal",
            "unity",
            "vulkan",
            "directx",
            "cs2",
            "dota",
            "cyberpunk",
        ];
        if markers.iter().any(|m| name.contains(m)) {
            return true;
        }
        // _NET_WM_STATE_FULLSCREEN via xprop
        let id = match buttersauce_sandbox::run("xdotool", &["getwindowfocus"]) {
            Ok(o) => o.stdout,
            Err(err) => {
                tracing::debug!(%err, "xdotool getwindowfocus unavailable");
                String::new()
            }
        };
        let id = id.trim();
        if id.is_empty() {
            return false;
        }
        match buttersauce_sandbox::run("xprop", &["-id", id, "_NET_WM_STATE"]) {
            Ok(o) => o.stdout.as_str().to_uppercase().contains("FULLSCREEN"),
            Err(err) => {
                tracing::debug!(%err, "xprop _NET_WM_STATE unavailable");
                false
            }
        }
    }

    /// Local OCR via `tesseract` (ocrs-compatible host path when installed as tesseract).
    pub fn ocr_image(path: &Path) -> Result<String, SenseError> {
        let path_str = path
            .to_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                SenseError::Msg("OCR image path must be valid non-empty UTF-8".into())
            })?;
        let out = buttersauce_sandbox::run(
            "tesseract",
            &[path_str, "stdout", "-l", "eng", "--psm", "6"],
        )
        .map_err(|e| SenseError::Msg(e.to_string()))?;
        if !out.success {
            return Err(SenseError::Msg(out.stderr));
        }
        Ok(out.stdout.as_str().trim().to_string())
    }
}

impl Default for SenseIngest {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_dedup() {
        let mut s = SenseIngest::new();
        let a = s.ingest_clipboard_text("snippet-42");
        assert_eq!(a.text, "snippet-42");
        let b = s.ingest_clipboard_text("snippet-42");
        assert_eq!(b.text, a.text);
    }

    #[test]
    fn ocr_image_rejects_empty_path() {
        assert!(SenseIngest::ocr_image(Path::new("")).is_err());
    }

    #[test]
    fn screen_diff_png_detects_identical_vs_changed() {
        let Ok(dir) = tempfile::tempdir() else {
            panic!("tempdir creation failed");
        };
        let p1 = dir.path().join("frame1.png");
        let p2 = dir.path().join("frame2.png");

        let img1 = image::ImageBuffer::from_fn(16, 16, |x, _| {
            let v = (x * 16).min(255) as u8;
            image::Rgb([v, v, v])
        });
        if let Err(err) = image::DynamicImage::ImageRgb8(img1).save(&p1) {
            panic!("save frame1 failed: {err}");
        }

        let img2 = image::ImageBuffer::from_fn(16, 16, |x, _| {
            let v = (255u32.saturating_sub(x * 16)) as u8;
            image::Rgb([v, v, v])
        });
        if let Err(err) = image::DynamicImage::ImageRgb8(img2).save(&p2) {
            panic!("save frame2 failed: {err}");
        }

        let mut sense = SenseIngest::new();
        let Ok(first) = sense.screen_diff_png(&p1) else {
            panic!("first diff failed");
        };
        assert_eq!(first["changed"], true);

        let Ok(repeat) = sense.screen_diff_png(&p1) else {
            panic!("repeat diff failed");
        };
        assert_eq!(repeat["changed"], false);

        let Ok(changed) = sense.screen_diff_png(&p2) else {
            panic!("changed diff failed");
        };
        assert_eq!(changed["changed"], true);
    }
}
