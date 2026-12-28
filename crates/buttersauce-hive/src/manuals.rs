//! Local Page-Cited PDF Manual Vault (Car / Home / Lab).
//!
//! - Stores PDFs under `<BUTTERSAUCE_DATA_DIR>/manuals/<category>/<manual_id>.pdf`.
//! - Extracts text page-by-page via `pdftotext` inside `buttersauce-sandbox` (with automatic
//!   `pdftoppm` + `tesseract` OCR fallback for scanned pages with sparse text).
//! - Indexes chunks in SQLite WAL + FTS5 (`<BUTTERSAUCE_DATA_DIR>/manuals/manuals.sqlite`) with
//!   exact `{ manual_id, title, filename, category, asset_tag, page_start, page_end, sha256 }`
//!   so maintenance and lab answers cite exact file + page numbers and never invent specs.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::Path as AxumPath;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use base64::Engine as _;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const ALLOWED_CATEGORIES: &[&str] = &["car", "home", "lab"];
const MAX_PDF_BYTES: usize = 35 * 1024 * 1024; // 35 MB safety bound

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn manuals_dir() -> PathBuf {
    if let Ok(d) = std::env::var("BUTTERSAUCE_DATA_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d).join("manuals");
        }
    }
    crate::config::default_repo_dir().join("data/manuals")
}

fn manuals_db_path() -> PathBuf {
    manuals_dir().join("manuals.sqlite")
}

fn open_db() -> Result<Connection, String> {
    let dir = manuals_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("create manuals dir: {e}"))?;
    let db_path = manuals_db_path();
    let conn = Connection::open(&db_path).map_err(|e| format!("open manuals.sqlite: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS manuals (
             id TEXT PRIMARY KEY,
             title TEXT NOT NULL,
             filename TEXT NOT NULL,
             category TEXT NOT NULL,
             asset_tag TEXT NOT NULL DEFAULT '',
             sha256 TEXT NOT NULL,
             page_count INTEGER NOT NULL,
             ocr_pages INTEGER NOT NULL DEFAULT 0,
             file_path TEXT NOT NULL,
             created_at_ms INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS manual_chunks (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             manual_id TEXT NOT NULL REFERENCES manuals(id) ON DELETE CASCADE,
             page_start INTEGER NOT NULL,
             page_end INTEGER NOT NULL,
             content TEXT NOT NULL
         );
         CREATE VIRTUAL TABLE IF NOT EXISTS manual_chunks_fts USING fts5(
             content,
             manual_id UNINDEXED,
             page_start UNINDEXED,
             page_end UNINDEXED,
             tokenize='unicode61'
         );",
    )
    .map_err(|e| format!("init manuals schema: {e}"))?;
    Ok(conn)
}

fn normalize_category(raw: &str) -> Result<&'static str, String> {
    let low = raw.trim().to_ascii_lowercase();
    for &c in ALLOWED_CATEGORIES {
        if low == c {
            return Ok(c);
        }
    }
    Err(format!(
        "invalid category '{raw}' (expected one of: car, home, lab)"
    ))
}

fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("manual.pdf");
    let cleaned: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "manual.pdf".into()
    } else if trimmed.to_ascii_lowercase().ends_with(".pdf") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.pdf")
    }
}

/// Extract text page-by-page using `pdftotext` inside `buttersauce-sandbox`, falling back to
/// `pdftoppm` + `tesseract` OCR for scanned pages with sparse text (< 20 chars).
async fn extract_pdf_pages(pdf_path: &Path) -> Result<(Vec<(i64, String)>, usize), String> {
    let pdf_str = pdf_path.to_string_lossy().to_string();
    let out = buttersauce_sandbox::run_async("pdftotext", &[pdf_str.as_str(), "-"]).await?;
    if !out.success {
        return Err(format!(
            "pdftotext failed (exit {}): {}",
            out.code,
            out.stderr.trim()
        ));
    }

    // `pdftotext` separates pages with ASCII form-feed `\x0c`.
    let mut raw_pages: Vec<String> = out
        .stdout
        .split('\x0c')
        .map(|s| s.trim().to_string())
        .collect();
    // Drop trailing empty split after final form-feed.
    if raw_pages.len() > 1 && raw_pages.last().is_some_and(|s| s.is_empty()) {
        raw_pages.pop();
    }
    if raw_pages.is_empty() {
        raw_pages.push(String::new());
    }

    let mut pages: Vec<(i64, String)> = Vec::with_capacity(raw_pages.len());
    let mut ocr_pages = 0usize;

    // OCR fallback for scanned pages (bounded to first 12 scanned pages per import for responsiveness).
    let tmp_dir =
        std::env::temp_dir().join(format!("buttersauce-pdf-ocr-{}", uuid::Uuid::new_v4()));
    let mut created_tmp = false;

    for (idx, text) in raw_pages.into_iter().enumerate() {
        let page_num = (idx + 1) as i64;
        if text.len() < 20 && ocr_pages < 12 {
            if !created_tmp && std::fs::create_dir_all(&tmp_dir).is_ok() {
                created_tmp = true;
            }
            if created_tmp {
                let prefix = tmp_dir.join(format!("p{page_num}"));
                let p_str = page_num.to_string();
                let prefix_str = prefix.to_string_lossy().to_string();
                if let Ok(ppm) = buttersauce_sandbox::run_async(
                    "pdftoppm",
                    &[
                        "-png",
                        "-r",
                        "150",
                        "-f",
                        &p_str,
                        "-l",
                        &p_str,
                        pdf_str.as_str(),
                        prefix_str.as_str(),
                    ],
                )
                .await
                {
                    if ppm.success {
                        // Find generated PNG file matching `p<N>-*.png`
                        if let Ok(rd) = std::fs::read_dir(&tmp_dir) {
                            let png_path = rd.flatten().map(|e| e.path()).find(|p| {
                                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                                    n.starts_with(&format!("p{page_num}-")) && n.ends_with(".png")
                                })
                            });
                            if let Some(img) = png_path {
                                let img_str = img.to_string_lossy().to_string();
                                if let Ok(ocr) = buttersauce_sandbox::run_async(
                                    "tesseract",
                                    &[img_str.as_str(), "stdout", "--psm", "6"],
                                )
                                .await
                                {
                                    if ocr.success && !ocr.stdout.trim().is_empty() {
                                        ocr_pages += 1;
                                        pages.push((page_num, ocr.stdout.trim().to_string()));
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        pages.push((page_num, text));
    }

    if created_tmp {
        if let Err(err) = std::fs::remove_dir_all(&tmp_dir) {
            tracing::warn!(%err, "failed to clean temporary PDF OCR dir");
        }
    }

    Ok((pages, ocr_pages))
}

pub async fn import_pdf_bytes(
    filename_raw: &str,
    title_raw: &str,
    category_raw: &str,
    asset_tag_raw: &str,
    pdf_bytes: &[u8],
) -> Result<Value, (StatusCode, String)> {
    if pdf_bytes.len() < 8 || !pdf_bytes.starts_with(b"%PDF-") {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid PDF file (missing %PDF- header).".into(),
        ));
    }
    if pdf_bytes.len() > MAX_PDF_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("PDF exceeds {} MB limit.", MAX_PDF_BYTES / (1024 * 1024)),
        ));
    }

    let category = normalize_category(category_raw).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let filename = sanitize_filename(filename_raw);
    let title = if title_raw.trim().is_empty() {
        filename.trim_end_matches(".pdf").to_string()
    } else {
        title_raw.trim().to_string()
    };
    let asset_tag = asset_tag_raw.trim().to_string();

    let mut hasher = Sha256::new();
    hasher.update(pdf_bytes);
    let sha256 = format!("{:x}", hasher.finalize());

    let manual_id = format!("man-{}", &sha256[..12]);
    let cat_dir = manuals_dir().join(category);
    std::fs::create_dir_all(&cat_dir).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("mkdir manuals/{category}: {e}"),
        )
    })?;
    let dest_path = cat_dir.join(format!("{manual_id}.pdf"));
    std::fs::write(&dest_path, pdf_bytes)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("write pdf: {e}")))?;

    let (pages, ocr_pages) = extract_pdf_pages(&dest_path)
        .await
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?;

    let page_count = pages.len() as i64;
    let ts = now_ms();
    let dest_str = dest_path.to_string_lossy().to_string();

    let conn = open_db().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    conn.execute(
        "DELETE FROM manual_chunks_fts WHERE manual_id = ?1",
        params![&manual_id],
    )
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("clear fts: {e}")))?;
    conn.execute("DELETE FROM manuals WHERE id = ?1", params![&manual_id])
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("clear manual: {e}"),
            )
        })?;

    conn.execute(
        "INSERT INTO manuals (id, title, filename, category, asset_tag, sha256, page_count, ocr_pages, file_path, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            &manual_id,
            &title,
            &filename,
            category,
            &asset_tag,
            &sha256,
            page_count,
            ocr_pages as i64,
            &dest_str,
            ts
        ],
    )
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("insert manual: {e}")))?;

    let mut indexed_chunks = 0usize;
    for (page_num, page_text) in &pages {
        if page_text.trim().is_empty() {
            continue;
        }
        conn.execute(
            "INSERT INTO manual_chunks (manual_id, page_start, page_end, content) VALUES (?1, ?2, ?3, ?4)",
            params![&manual_id, page_num, page_num, page_text],
        )
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("insert chunk: {e}")))?;
        conn.execute(
            "INSERT INTO manual_chunks_fts (content, manual_id, page_start, page_end) VALUES (?1, ?2, ?3, ?4)",
            params![page_text, &manual_id, page_num, page_num],
        )
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("insert fts chunk: {e}")))?;
        indexed_chunks += 1;
    }

    Ok(json!({
        "ok": true,
        "manual": {
            "id": manual_id,
            "title": title,
            "filename": filename,
            "category": category,
            "asset_tag": asset_tag,
            "sha256": sha256,
            "page_count": page_count,
            "ocr_pages": ocr_pages,
            "indexed_chunks": indexed_chunks,
            "created_at_ms": ts,
        }
    }))
}

pub async fn manuals_list_get() -> impl IntoResponse {
    let conn = match open_db() {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": e})),
            );
        }
    };
    let mut stmt = match conn.prepare(
        "SELECT id, title, filename, category, asset_tag, sha256, page_count, ocr_pages, created_at_ms
         FROM manuals ORDER BY created_at_ms DESC",
    ) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": format!("prepare manuals list: {e}")})),
            );
        }
    };
    let rows = stmt
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "title": r.get::<_, String>(1)?,
                "filename": r.get::<_, String>(2)?,
                "category": r.get::<_, String>(3)?,
                "asset_tag": r.get::<_, String>(4)?,
                "sha256": r.get::<_, String>(5)?,
                "page_count": r.get::<_, i64>(6)?,
                "ocr_pages": r.get::<_, i64>(7)?,
                "created_at_ms": r.get::<_, i64>(8)?,
            }))
        })
        .map(|iter| iter.flatten().collect::<Vec<_>>())
        .unwrap_or_default();

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "count": rows.len(),
            "manuals": rows,
        })),
    )
}

pub async fn manuals_import_post(Json(body): Json<Value>) -> impl IntoResponse {
    let filename = body
        .get("filename")
        .and_then(Value::as_str)
        .unwrap_or("manual.pdf");
    let title = body.get("title").and_then(Value::as_str).unwrap_or("");
    let category = body
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("home");
    let asset_tag = body.get("asset_tag").and_then(Value::as_str).unwrap_or("");

    let pdf_bytes: Vec<u8> = if let Some(b64) = body.get("pdf_base64").and_then(Value::as_str) {
        let stripped = b64
            .trim()
            .strip_prefix("data:application/pdf;base64,")
            .unwrap_or(b64.trim());
        match base64::engine::general_purpose::STANDARD.decode(stripped) {
            Ok(b) => b,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": format!("invalid base64 pdf: {e}")})),
                );
            }
        }
    } else if let Some(path_str) = body.get("path").and_then(Value::as_str) {
        let p = Path::new(path_str.trim());
        if path_str.contains("..") {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "path traversal ('..') is forbidden"})),
            );
        }
        match std::fs::read(p) {
            Ok(b) => b,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": format!("read pdf path: {e}")})),
                );
            }
        }
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "provide pdf_base64 or path"})),
        );
    };

    match import_pdf_bytes(filename, title, category, asset_tag, &pdf_bytes).await {
        Ok(val) => (StatusCode::OK, Json(val)),
        Err((status, msg)) => (status, Json(json!({"ok": false, "error": msg}))),
    }
}

pub fn search_manuals_sync(
    query: &str,
    category_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let conn = open_db()?;
    let lim = limit.clamp(1, 25) as i64;

    // Build safe FTS5 token query (quoting tokens to handle hyphens/part numbers cleanly)
    let tokens: Vec<String> = q
        .split_whitespace()
        .map(|w| w.replace('"', ""))
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\""))
        .collect();
    let fts_query = tokens.join(" OR ");

    let sql = if category_filter.is_some() {
        "SELECT m.id, m.title, m.filename, m.category, m.asset_tag, m.sha256,
                f.page_start, f.page_end, snippet(manual_chunks_fts, 0, '[', ']', ' … ', 28)
         FROM manual_chunks_fts f
         JOIN manuals m ON m.id = f.manual_id
         WHERE manual_chunks_fts MATCH ?1 AND m.category = ?2
         ORDER BY bm25(manual_chunks_fts)
         LIMIT ?3"
    } else {
        "SELECT m.id, m.title, m.filename, m.category, m.asset_tag, m.sha256,
                f.page_start, f.page_end, snippet(manual_chunks_fts, 0, '[', ']', ' … ', 28)
         FROM manual_chunks_fts f
         JOIN manuals m ON m.id = f.manual_id
         WHERE manual_chunks_fts MATCH ?1
         ORDER BY bm25(manual_chunks_fts)
         LIMIT ?2"
    };

    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("prepare search: {e}"))?;
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Value> {
        let filename: String = r.get(2)?;
        let page_start: i64 = r.get(6)?;
        let page_end: i64 = r.get(7)?;
        let citation = if page_start == page_end {
            format!("{filename} · p. {page_start}")
        } else {
            format!("{filename} · pp. {page_start}-{page_end}")
        };
        Ok(json!({
            "manual_id": r.get::<_, String>(0)?,
            "title": r.get::<_, String>(1)?,
            "filename": filename,
            "category": r.get::<_, String>(3)?,
            "asset_tag": r.get::<_, String>(4)?,
            "sha256": r.get::<_, String>(5)?,
            "page_start": page_start,
            "page_end": page_end,
            "citation": citation,
            "snippet": r.get::<_, String>(8)?,
        }))
    };

    let results: Vec<Value> = if let Some(cat) = category_filter {
        stmt.query_map(params![&fts_query, cat, lim], map_row)
            .map_err(|e| format!("query search: {e}"))?
            .flatten()
            .collect()
    } else {
        stmt.query_map(params![&fts_query, lim], map_row)
            .map_err(|e| format!("query search: {e}"))?
            .flatten()
            .collect()
    };

    Ok(results)
}

pub async fn manuals_search_post(Json(body): Json<Value>) -> impl IntoResponse {
    let query = body.get("query").and_then(Value::as_str).unwrap_or("");
    let category = body
        .get("category")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all");
    let limit = body.get("limit").and_then(Value::as_u64).unwrap_or(8) as usize;

    match search_manuals_sync(query, category, limit) {
        Ok(hits) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "query": query,
                "count": hits.len(),
                "hits": hits,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        ),
    }
}

pub async fn manuals_delete(AxumPath(id): AxumPath<String>) -> impl IntoResponse {
    let conn = match open_db() {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": e})),
            );
        }
    };
    let file_path: Option<String> = conn
        .query_row(
            "SELECT file_path FROM manuals WHERE id = ?1",
            params![&id],
            |r| r.get(0),
        )
        .ok();
    if let Err(e) = conn.execute(
        "DELETE FROM manual_chunks_fts WHERE manual_id = ?1",
        params![&id],
    ) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": format!("delete fts: {e}")})),
        );
    }
    let deleted = match conn.execute("DELETE FROM manuals WHERE id = ?1", params![&id]) {
        Ok(n) => n,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": format!("delete manual: {e}")})),
            );
        }
    };
    if let Some(fp) = file_path {
        if Path::new(&fp).is_file() {
            if let Err(err) = std::fs::remove_file(&fp) {
                tracing::warn!(%err, %fp, "failed to remove deleted manual PDF file");
            }
        }
    }
    (
        StatusCode::OK,
        Json(json!({"ok": true, "deleted": deleted > 0, "id": id})),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid 2-page PDF in pure Rust (zero external dependencies)
    /// so `pdftotext` extracts exact page-separated text.
    fn make_two_page_pdf(page1: &str, page2: &str) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut offsets = Vec::new();
        buf.extend_from_slice(b"%PDF-1.4\n");

        let mut add_obj = |id: usize, body: &str| {
            offsets.push(buf.len());
            buf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        };

        let s1 = format!("BT /F1 12 Tf 50 700 Td ({page1}) Tj ET");
        let s2 = format!("BT /F1 12 Tf 50 700 Td ({page2}) Tj ET");

        add_obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        add_obj(2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>");
        add_obj(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> >>",
        );
        add_obj(
            4,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>",
        );
        add_obj(
            5,
            &format!("<< /Length {} >>\nstream\n{s1}\nendstream", s1.len()),
        );
        add_obj(
            6,
            &format!("<< /Length {} >>\nstream\n{s2}\nendstream", s2.len()),
        );
        add_obj(7, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");

        let xref_pos = buf.len();
        buf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
        );
        for off in &offsets {
            buf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        buf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
                offsets.len() + 1
            )
            .as_bytes(),
        );
        buf
    }

    #[tokio::test]
    async fn import_real_multipage_pdf_and_search_exact_page_citation() {
        let tmp =
            std::env::temp_dir().join(format!("buttersauce-manuals-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let prev = std::env::var_os("BUTTERSAUCE_DATA_DIR");
        std::env::set_var("BUTTERSAUCE_DATA_DIR", &tmp);

        let pdf = make_two_page_pdf(
            "Front brake caliper slide pin bolt torque spec is 35 Nm dry.",
            "STM32F4 SPI1 pinout uses PA5 SCK PA6 MISO PA7 MOSI.",
        );

        let imported = import_pdf_bytes(
            "workshop-service.pdf",
            "Workshop Service Manual",
            "car",
            "brake_caliper",
            &pdf,
        )
        .await
        .expect("PDF import should succeed");

        assert_eq!(imported["manual"]["page_count"], 2);
        assert_eq!(imported["manual"]["category"], "car");

        let hits_p1 = search_manuals_sync("brake caliper torque", Some("car"), 5).unwrap();
        assert!(!hits_p1.is_empty(), "expected page 1 hit");
        assert_eq!(hits_p1[0]["page_start"], 1);
        assert_eq!(hits_p1[0]["citation"], "workshop-service.pdf · p. 1");
        assert!(hits_p1[0]["snippet"].as_str().unwrap().contains("35 Nm"));

        let hits_p2 = search_manuals_sync("STM32F4 SPI1", None, 5).unwrap();
        assert!(!hits_p2.is_empty(), "expected page 2 hit");
        assert_eq!(hits_p2[0]["page_start"], 2);
        assert_eq!(hits_p2[0]["citation"], "workshop-service.pdf · p. 2");

        if let Some(p) = prev {
            std::env::set_var("BUTTERSAUCE_DATA_DIR", p);
        } else {
            std::env::remove_var("BUTTERSAUCE_DATA_DIR");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
