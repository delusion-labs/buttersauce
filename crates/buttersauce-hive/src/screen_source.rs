//! Focused-window capture through X11. Frames stay in memory as JPEG bytes.

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ImageBuffer, Rgb, RgbImage};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, ImageFormat, ImageOrder, Window};
use x11rb::rust_connection::RustConnection;

const MAX_WIDTH: u32 = 1280;
const JPEG_QUALITY: u8 = 80;

#[derive(Clone, Debug)]
pub struct FocusedWindow {
    pub id: u32,
    pub title: String,
    pub class: String,
    pub width: u16,
    pub height: u16,
}

pub fn focused_window() -> Result<FocusedWindow, String> {
    let (conn, screen_num) = connect()?;
    read_focused(&conn, screen_num)
}

pub fn list_open_windows() -> Result<Vec<FocusedWindow>, String> {
    let (conn, screen_num) = connect()?;
    let root = conn
        .setup()
        .roots
        .get(screen_num)
        .ok_or_else(|| "X11 screen missing".to_string())?
        .root;
    let mut windows = Vec::new();
    if let Ok(list_atom) = intern(&conn, b"_NET_CLIENT_LIST") {
        if let Ok(cookie) = conn.get_property(false, root, list_atom, AtomEnum::WINDOW, 0, 256) {
            if let Ok(reply) = cookie.reply() {
                if let Some(ids) = reply.value32() {
                    for id in ids {
                        if id == 0 {
                            continue;
                        }
                        if let Ok(geo_cookie) = conn.get_geometry(id) {
                            if let Ok(geo) = geo_cookie.reply() {
                                if geo.width >= 64 && geo.height >= 64 {
                                    let title = window_title(&conn, id).unwrap_or_default();
                                    let class = window_class(&conn, id).unwrap_or_default();
                                    windows.push(FocusedWindow {
                                        id,
                                        title,
                                        class,
                                        width: geo.width,
                                        height: geo.height,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if windows.is_empty() {
        if let Ok(focused) = read_focused(&conn, screen_num) {
            windows.push(focused);
        } else if let Ok(geo_cookie) = conn.get_geometry(root) {
            if let Ok(geo) = geo_cookie.reply() {
                windows.push(FocusedWindow {
                    id: root,
                    title: "X11 Root Display".into(),
                    class: "x11-root".into(),
                    width: geo.width,
                    height: geo.height,
                });
            }
        }
    }
    Ok(windows)
}

pub fn is_wayland_session() -> bool {
    std::env::var("XDG_SESSION_TYPE")
        .map(|v| v.trim().eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
        || std::env::var("WAYLAND_DISPLAY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
}

fn parse_portal_file_uri(output: &str) -> Option<std::path::PathBuf> {
    let idx = output.find("file://")?;
    let rest = &output[idx + "file://".len()..];
    let end = rest
        .find(['\'', '"', ')', '}', ',', '\n', '\r', ' '])
        .unwrap_or(rest.len());
    let raw = &rest[..end];
    if raw.is_empty() {
        return None;
    }
    let decoded = raw.replace("%20", " ");
    Some(std::path::PathBuf::from(decoded))
}

/// Native Wayland screen capture backend (`grim` for Sway/Hyprland/wlroots,
/// falling back to `xdg-desktop-portal` Screenshot over session D-Bus).
pub fn capture_wayland_jpeg() -> Result<(FocusedWindow, Vec<u8>), String> {
    let tmp = std::env::temp_dir().join(format!(
        "buttersauce-wayland-{}.jpg",
        uuid::Uuid::new_v4()
    ));
    let tmp_str = tmp.to_string_lossy().into_owned();
    // 1. wlroots / Sway / Hyprland native fast-path via `grim`
    if let Ok(out) = buttersauce_sandbox::run("grim", &["-t", "jpeg", "-q", "80", &tmp_str]) {
        if out.success && tmp.is_file() {
            let bytes = std::fs::read(&tmp).map_err(|e| format!("read grim capture: {e}"))?;
            if let Err(err) = std::fs::remove_file(&tmp) {
                tracing::warn!(%err, "failed removing temp grim jpeg");
            }
            let img = image::load_from_memory(&bytes)
                .map_err(|e| format!("decode grim jpeg: {e}"))?
                .to_rgb8();
            let (w, h) = (img.width() as u16, img.height() as u16);
            let jpeg = encode_jpeg(&img)?;
            return Ok((
                FocusedWindow {
                    id: 0,
                    title: "Wayland Display (grim)".into(),
                    class: "wayland-grim".into(),
                    width: w,
                    height: h,
                },
                jpeg,
            ));
        }
    }
    // 2. GNOME / KDE xdg-desktop-portal Screenshot D-Bus fallback
    let portal_out = buttersauce_sandbox::run(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Screenshot.Screenshot",
            "",
            "{'interactive': <false>, 'modal': <false>}",
        ],
    );
    if let Ok(out) = portal_out {
        if out.success {
            if let Some(path) = parse_portal_file_uri(&out.stdout) {
                if path.is_file() {
                    let bytes = std::fs::read(&path)
                        .map_err(|e| format!("read portal screenshot: {e}"))?;
                    let img = image::load_from_memory(&bytes)
                        .map_err(|e| format!("decode portal screenshot: {e}"))?
                        .to_rgb8();
                    let (w, h) = (img.width() as u16, img.height() as u16);
                    let jpeg = encode_jpeg(&img)?;
                    return Ok((
                        FocusedWindow {
                            id: 0,
                            title: "Wayland Display (xdg-desktop-portal)".into(),
                            class: "wayland-portal".into(),
                            width: w,
                            height: h,
                        },
                        jpeg,
                    ));
                }
            }
        }
    }
    Err("Wayland capture unavailable (install `grim` on wlroots/Hyprland/Sway or enable xdg-desktop-portal Screenshot)".into())
}

pub fn is_self_window(title: &str, class: &str) -> bool {
    let t = title.trim().to_ascii_lowercase();
    let c = class.trim().to_ascii_lowercase();
    c.contains("buttersauce-deck")
        || c == "buttersauce"
        || c.contains("aiden-deck")
        || t == "buttersauce"
        || t.starts_with("buttersauce ")
        || t.starts_with("buttersauce ·")
        || t.starts_with("buttersauce /")
        || t == "aiden"
        || t.starts_with("aiden ·")
}

fn pick_non_self_window(conn: &RustConnection, screen_num: usize) -> Option<FocusedWindow> {
    let root = conn.setup().roots.get(screen_num)?.root;
    let stacking = intern(conn, b"_NET_CLIENT_LIST_STACKING")
        .ok()
        .and_then(|atom| conn.get_property(false, root, atom, AtomEnum::WINDOW, 0, 256).ok())
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|v| v.collect::<Vec<u32>>()))
        .unwrap_or_default();
    let ids = if !stacking.is_empty() {
        stacking
    } else {
        intern(conn, b"_NET_CLIENT_LIST")
            .ok()
            .and_then(|atom| conn.get_property(false, root, atom, AtomEnum::WINDOW, 0, 256).ok())
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect::<Vec<u32>>()))
            .unwrap_or_default()
    };
    // Iterate top-to-bottom in Z-order (most recently active working window first)
    for id in ids.into_iter().rev() {
        if id == 0 || id == root {
            continue;
        }
        let Ok(geo_cookie) = conn.get_geometry(id) else {
            continue;
        };
        let Ok(geo) = geo_cookie.reply() else {
            continue;
        };
        if geo.width < 64 || geo.height < 64 {
            continue;
        }
        let title = window_title(conn, id).unwrap_or_default();
        let class = window_class(conn, id).unwrap_or_default();
        if is_self_window(&title, &class)
            || crate::screen_session::window_is_sensitive(&title, &class)
        {
            continue;
        }
        // Skip desktop/dock/panel utility windows
        let c_low = class.to_ascii_lowercase();
        if c_low.contains("desktop") || c_low.contains("dock") || c_low.contains("gnome-shell") {
            continue;
        }
        return Some(FocusedWindow {
            id,
            title: if title.is_empty() {
                format!("Window {id}")
            } else {
                title
            },
            class,
            width: geo.width,
            height: geo.height,
        });
    }
    None
}

pub fn capture_window_or_root_jpeg(target_id: Option<u32>) -> Result<(FocusedWindow, Vec<u8>), String> {
    let (conn, screen_num) = match connect() {
        Ok(pair) => pair,
        Err(x11_err) => {
            if is_wayland_session() {
                return capture_wayland_jpeg();
            }
            return Err(x11_err);
        }
    };
    let focus = if let Some(id) = target_id {
        let geo = conn
            .get_geometry(id)
            .map_err(|err| format!("window geometry request failed: {err}"))?
            .reply()
            .map_err(|err| format!("window geometry reply failed: {err}"))?;
        FocusedWindow {
            id,
            title: window_title(&conn, id).unwrap_or_else(|_| format!("Window {id}")),
            class: window_class(&conn, id).unwrap_or_default(),
            width: geo.width,
            height: geo.height,
        }
    } else {
        match read_focused(&conn, screen_num) {
            Ok(f) if f.width >= 64 && f.height >= 64 && !is_self_window(&f.title, &f.class) => f,
            _ => {
                if let Some(other) = pick_non_self_window(&conn, screen_num) {
                    other
                } else {
                    let root = conn
                        .setup()
                        .roots
                        .get(screen_num)
                        .ok_or_else(|| "X11 screen missing".to_string())?
                        .root;
                    let geo = conn
                        .get_geometry(root)
                        .map_err(|err| format!("root geometry request failed: {err}"))?
                        .reply()
                        .map_err(|err| format!("root geometry reply failed: {err}"))?;
                    FocusedWindow {
                        id: root,
                        title: "X11 Desktop Display".into(),
                        class: "x11-root".into(),
                        width: geo.width,
                        height: geo.height,
                    }
                }
            }
        }
    };
    if focus.width < 64 || focus.height < 64 {
        return Err(format!(
            "target window {}x{} is smaller than 64x64",
            focus.width, focus.height
        ));
    }
    let rgb = grab_rgb(&conn, focus.id, focus.width, focus.height)?;
    let jpeg = encode_jpeg(&rgb)?;
    Ok((focus, jpeg))
}

pub fn capture_focused_jpeg() -> Result<(FocusedWindow, Vec<u8>), String> {
    let (conn, screen_num) = match connect() {
        Ok(pair) => pair,
        Err(x11_err) => {
            if is_wayland_session() {
                return capture_wayland_jpeg();
            }
            return Err(x11_err);
        }
    };
    let focus = read_focused(&conn, screen_num)?;
    if focus.width < 64 || focus.height < 64 {
        return Err(format!(
            "focused window {}x{} is smaller than 64x64",
            focus.width, focus.height
        ));
    }
    let rgb = grab_rgb(&conn, focus.id, focus.width, focus.height)?;
    let jpeg = encode_jpeg(&rgb)?;
    Ok((focus, jpeg))
}

fn connect() -> Result<(RustConnection, usize), String> {
    if std::env::var_os("DISPLAY").is_some() {
        return RustConnection::connect(None).map_err(|err| format!("X11 connect failed: {err}"));
    }
    for target in [None, Some(":1"), Some(":0")] {
        if let Ok(pair) = RustConnection::connect(target) {
            return Ok(pair);
        }
    }
    Err("X11 display unavailable".into())
}

fn read_focused(conn: &RustConnection, screen_num: usize) -> Result<FocusedWindow, String> {
    let root = conn
        .setup()
        .roots
        .get(screen_num)
        .ok_or_else(|| "X11 screen missing".to_string())?
        .root;
    let active_atom = intern(conn, b"_NET_ACTIVE_WINDOW")?;
    let reply = conn
        .get_property(false, root, active_atom, AtomEnum::WINDOW, 0, 1)
        .map_err(|err| format!("active window request failed: {err}"))?
        .reply()
        .map_err(|err| format!("active window reply failed: {err}"))?;
    let id = reply
        .value32()
        .and_then(|mut values| values.next())
        .ok_or_else(|| "no focused window".to_string())?;
    if id == 0 {
        return Err("no focused window".into());
    }
    let geo = conn
        .get_geometry(id)
        .map_err(|err| format!("window geometry request failed: {err}"))?
        .reply()
        .map_err(|err| format!("window geometry reply failed: {err}"))?;
    Ok(FocusedWindow {
        id,
        title: window_title(conn, id)?,
        class: window_class(conn, id)?,
        width: geo.width,
        height: geo.height,
    })
}

fn window_title(conn: &RustConnection, window: Window) -> Result<String, String> {
    let net_wm_name = intern(conn, b"_NET_WM_NAME")?;
    let utf8 = intern(conn, b"UTF8_STRING")?;
    if let Ok(cookie) = conn.get_property(false, window, net_wm_name, utf8, 0, 256) {
        if let Ok(reply) = cookie.reply() {
            let title = String::from_utf8_lossy(&reply.value).trim().to_string();
            if !title.is_empty() {
                return Ok(title);
            }
        }
    }
    let reply = conn
        .get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
        .map_err(|err| format!("window title request failed: {err}"))?
        .reply()
        .map_err(|err| format!("window title reply failed: {err}"))?;
    Ok(String::from_utf8_lossy(&reply.value).trim().to_string())
}

fn window_class(conn: &RustConnection, window: Window) -> Result<String, String> {
    let reply = conn
        .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
        .map_err(|err| format!("window class request failed: {err}"))?
        .reply()
        .map_err(|err| format!("window class reply failed: {err}"))?;
    let raw = String::from_utf8_lossy(&reply.value);
    let mut parts = raw.split('\0').filter(|part| !part.is_empty());
    let _instance = parts.next();
    Ok(parts.next().unwrap_or("").to_string())
}

fn intern(conn: &RustConnection, name: &[u8]) -> Result<u32, String> {
    conn.intern_atom(false, name)
        .map_err(|err| format!("atom request failed: {err}"))?
        .reply()
        .map(|reply| reply.atom)
        .map_err(|err| format!("atom reply failed: {err}"))
}

fn grab_rgb(
    conn: &RustConnection,
    window: Window,
    width: u16,
    height: u16,
) -> Result<RgbImage, String> {
    let reply = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            window,
            0,
            0,
            width,
            height,
            u32::MAX,
        )
        .map_err(|err| format!("window image request failed: {err}"))?
        .reply()
        .map_err(|err| format!("window image reply failed: {err}"))?;
    let format = conn
        .setup()
        .pixmap_formats
        .iter()
        .find(|format| format.depth == reply.depth)
        .ok_or_else(|| format!("no pixmap format for depth {}", reply.depth))?;
    zpixmap_to_rgb(
        &reply.data,
        u32::from(width),
        u32::from(height),
        format.bits_per_pixel,
        format.scanline_pad,
        conn.setup().image_byte_order,
    )
}

fn zpixmap_to_rgb(
    data: &[u8],
    width: u32,
    height: u32,
    bits_per_pixel: u8,
    scanline_pad: u8,
    byte_order: ImageOrder,
) -> Result<RgbImage, String> {
    if width == 0 || height == 0 {
        return Err("empty window image".into());
    }
    if scanline_pad == 0 || bits_per_pixel == 0 {
        return Err("invalid X11 pixmap format".into());
    }
    let bytes_per_pixel = usize::from(bits_per_pixel / 8);
    if !matches!(bytes_per_pixel, 3 | 4) {
        return Err(format!(
            "unsupported X11 bits per pixel {bits_per_pixel}"
        ));
    }
    let stride = scanline_stride(width, bits_per_pixel, scanline_pad)?;
    let needed = stride
        .checked_mul(height as usize)
        .ok_or_else(|| "window image size overflow".to_string())?;
    if data.len() < needed {
        return Err(format!(
            "window image truncated: got {} bytes, need {needed}",
            data.len()
        ));
    }
    let lsb = matches!(byte_order, ImageOrder::LSB_FIRST);
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for y in 0..height as usize {
        let row = y * stride;
        for x in 0..width as usize {
            let offset = row + x * bytes_per_pixel;
            let pixel = data
                .get(offset..offset + bytes_per_pixel)
                .ok_or_else(|| "window image pixel out of range".to_string())?;
            let (r, g, b) = if bytes_per_pixel == 4 {
                if lsb {
                    (pixel[2], pixel[1], pixel[0])
                } else {
                    (pixel[1], pixel[2], pixel[3])
                }
            } else if lsb {
                (pixel[2], pixel[1], pixel[0])
            } else {
                (pixel[0], pixel[1], pixel[2])
            };
            rgb.extend_from_slice(&[r, g, b]);
        }
    }
    ImageBuffer::<Rgb<u8>, Vec<u8>>::from_raw(width, height, rgb)
        .ok_or_else(|| "window image RGB buffer rejected".to_string())
}

fn scanline_stride(width: u32, bits_per_pixel: u8, scanline_pad: u8) -> Result<usize, String> {
    let bits = u64::from(width)
        .checked_mul(u64::from(bits_per_pixel))
        .ok_or_else(|| "scanline width overflow".to_string())?;
    let pad = u64::from(scanline_pad);
    let padded = bits
        .checked_add(pad - 1)
        .ok_or_else(|| "scanline pad overflow".to_string())?
        / pad
        * pad;
    usize::try_from(padded / 8).map_err(|_| "scanline stride overflow".to_string())
}

fn encode_jpeg(rgb: &RgbImage) -> Result<Vec<u8>, String> {
    let scaled = if rgb.width() > MAX_WIDTH {
        let height = ((u64::from(rgb.height()) * u64::from(MAX_WIDTH)) / u64::from(rgb.width()))
            .max(1) as u32;
        image::imageops::resize(rgb, MAX_WIDTH, height, FilterType::Triangle)
    } else {
        rgb.clone()
    };
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
    encoder
        .encode_image(&scaled)
        .map_err(|err| format!("JPEG encode failed: {err}"))?;
    if out.len() < 4 || out[0] != 0xFF || out[1] != 0xD8 {
        return Err("JPEG encode produced no image".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsb_32bpp_pixel_becomes_rgb() {
        // One blue pixel in BGRA little-endian, padded to 32-bit scanline.
        let data = [0xFF, 0x00, 0x00, 0x00];
        let rgb = zpixmap_to_rgb(&data, 1, 1, 32, 32, ImageOrder::LSB_FIRST).expect("rgb");
        assert_eq!(rgb.get_pixel(0, 0).0, [0x00, 0x00, 0xFF]);
    }

    #[test]
    fn jpeg_encode_starts_with_soi() {
        let mut img = RgbImage::new(64, 64);
        for pixel in img.pixels_mut() {
            *pixel = Rgb([20, 40, 60]);
        }
        let jpeg = encode_jpeg(&img).expect("jpeg");
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn live_focused_window_jpeg_when_display_present() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let (focus, jpeg) = capture_focused_jpeg().expect("live focused capture");
        assert!(focus.width >= 64 && focus.height >= 64);
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        assert!(jpeg.len() > 100);
    }

    #[test]
    fn wayland_portal_file_uri_parses_cleanly() {
        let sample = "('file:///tmp/Screenshot%20from%202026.png',)";
        let parsed = parse_portal_file_uri(sample).expect("uri");
        assert_eq!(
            parsed,
            std::path::PathBuf::from("/tmp/Screenshot from 2026.png")
        );
        assert!(parse_portal_file_uri("no uri here").is_none());
    }

    #[test]
    fn self_window_filter_blocks_recursive_mirror() {
        assert!(is_self_window("Buttersauce", "buttersauce-deck"));
        assert!(is_self_window("Buttersauce / Vision", "WebKitGTK"));
        assert!(is_self_window("BUTTERSAUCE · VISION", ""));
        assert!(!is_self_window("aiden - Antigravity IDE", "antigravity"));
        assert!(!is_self_window("Terminal — cargo test", "gnome-terminal"));
    }
}
