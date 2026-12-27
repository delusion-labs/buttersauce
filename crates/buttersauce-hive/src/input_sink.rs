//! Native X11 XTest input sink (`move` / `click` / `type` / `key`). No `xdotool`.

use std::thread;
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ConnectionExt, Keycode, Keysym, Window, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT,
    KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::CURRENT_TIME;

const TYPE_DELAY: Duration = Duration::from_millis(10);
const CLICK_HOLD: Duration = Duration::from_millis(15);

const XK_SHIFT_L: Keysym = 0xFFE1;
const XK_CONTROL_L: Keysym = 0xFFE3;
const XK_ALT_L: Keysym = 0xFFE9;
const XK_SUPER_L: Keysym = 0xFFEB;

struct XTestConn {
    conn: RustConnection,
    root: Window,
}

impl XTestConn {
    fn connect() -> Result<Self, String> {
        let (conn, screen_num) = connect_x11()?;
        let root = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| "X11 screen missing".to_string())?
            .root;
        xtest::get_version(&conn, 2, 2)
            .map_err(|e| format!("XTest version request failed: {e}"))?
            .reply()
            .map_err(|e| format!("XTest extension unavailable: {e}"))?;
        Ok(Self { conn, root })
    }

    fn key_event(&self, keycode: Keycode, pressed: bool) -> Result<(), String> {
        let kind = if pressed {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        xtest::fake_input(&self.conn, kind, keycode, CURRENT_TIME, self.root, 0, 0, 0)
            .map_err(|e| format!("XTest key event failed: {e}"))?;
        self.conn
            .flush()
            .map_err(|e| format!("X11 flush failed: {e}"))
    }

    fn press_release_key(&self, keycode: Keycode, shifted: bool) -> Result<(), String> {
        let shift_kc = if shifted {
            Some(find_keysym(&self.conn, XK_SHIFT_L)?.0)
        } else {
            None
        };
        if let Some(sk) = shift_kc {
            self.key_event(sk, true)?;
        }
        let press_res = self.key_event(keycode, true);
        let rel_res = self.key_event(keycode, false);
        if let Some(sk) = shift_kc {
            if let Err(err) = self.key_event(sk, false) {
                tracing::warn!(%err, keycode = sk, "failed releasing Shift key");
            }
        }
        press_res.and(rel_res)
    }

    fn move_to(&self, x: i32, y: i32) -> Result<(), String> {
        let rx = i16::try_from(x).map_err(|_| format!("x coordinate out of i16 range: {x}"))?;
        let ry = i16::try_from(y).map_err(|_| format!("y coordinate out of i16 range: {y}"))?;
        xtest::fake_input(
            &self.conn,
            MOTION_NOTIFY_EVENT,
            0,
            CURRENT_TIME,
            self.root,
            rx,
            ry,
            0,
        )
        .map_err(|e| format!("XTest motion failed: {e}"))?;
        self.conn
            .sync()
            .map_err(|e| format!("X11 sync failed: {e}"))
    }
}

struct TempKeymapGuard<'a> {
    conn: &'a RustConnection,
    keycode: Keycode,
    kpk: u8,
    original: Vec<Keysym>,
}

impl Drop for TempKeymapGuard<'_> {
    fn drop(&mut self) {
        if let Err(err) =
            self.conn
                .change_keyboard_mapping(1, self.keycode, self.kpk, &self.original)
        {
            tracing::warn!(%err, keycode = self.keycode, "failed restoring temporary X11 keymap");
        }
        if let Err(err) = self.conn.sync() {
            tracing::warn!(%err, "X11 sync failed while restoring temporary keymap");
        }
    }
}

fn connect_x11() -> Result<(RustConnection, usize), String> {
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

fn get_mapping(conn: &RustConnection) -> Result<(u8, u8, Vec<Keysym>), String> {
    let min_kc = conn.setup().min_keycode;
    let max_kc = conn.setup().max_keycode;
    let count = max_kc.saturating_sub(min_kc).saturating_add(1);
    let reply = conn
        .get_keyboard_mapping(min_kc, count)
        .map_err(|e| format!("get_keyboard_mapping request failed: {e}"))?
        .reply()
        .map_err(|e| format!("get_keyboard_mapping reply failed: {e}"))?;
    Ok((min_kc, reply.keysyms_per_keycode, reply.keysyms))
}

fn find_keysym(conn: &RustConnection, target: Keysym) -> Result<(Keycode, bool), String> {
    let (min_kc, kpk, syms) = get_mapping(conn)?;
    let step = usize::from(kpk);
    if step == 0 {
        return Err("X11 keyboard mapping reports 0 keysyms per keycode".into());
    }
    for (idx, chunk) in syms.chunks(step).enumerate() {
        let kc = min_kc.saturating_add(idx as u8);
        if chunk.first().copied() == Some(target) {
            return Ok((kc, false));
        }
        if chunk.get(1).copied() == Some(target) {
            return Ok((kc, true));
        }
    }
    Err(format!("keysym 0x{target:x} not mapped on active keyboard"))
}

fn find_unused_keycode(conn: &RustConnection) -> Result<(Keycode, u8, Vec<Keysym>), String> {
    let (min_kc, kpk, syms) = get_mapping(conn)?;
    let step = usize::from(kpk);
    if step == 0 {
        return Err("X11 keyboard mapping reports 0 keysyms per keycode".into());
    }
    for (idx, chunk) in syms.chunks(step).enumerate().rev() {
        if chunk.iter().all(|&s| s == 0) {
            let kc = min_kc.saturating_add(idx as u8);
            return Ok((kc, kpk, chunk.to_vec()));
        }
    }
    Err("no unused X11 keycode slot available for Unicode remap".into())
}

pub fn char_to_keysym(ch: char) -> Result<Keysym, String> {
    match ch {
        '\n' | '\r' => Ok(0xFF0D),
        '\t' => Ok(0xFF09),
        '\x08' => Ok(0xFF08),
        c if ('\x20'..='\u{00FF}').contains(&c) => Ok(c as u32),
        c if (c as u32) >= 0x100 && (c as u32) <= 0x0010_FFFF => Ok(0x0100_0000 | (c as u32)),
        other => Err(format!(
            "unsupported control character U+{:04X}",
            other as u32
        )),
    }
}

fn parse_key_name(name: &str) -> Result<Keysym, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("empty key name".into());
    }
    if trimmed.chars().count() == 1 {
        let ch = trimmed.chars().next().unwrap_or(' ');
        return char_to_keysym(ch);
    }
    let sym = match trimmed.to_ascii_lowercase().as_str() {
        "return" | "enter" => 0xFF0D,
        "escape" | "esc" => 0xFF1B,
        "tab" => 0xFF09,
        "backspace" => 0xFF08,
        "delete" | "del" => 0xFFFF,
        "space" => 0x0020,
        "home" => 0xFF50,
        "left" => 0xFF51,
        "up" => 0xFF52,
        "right" => 0xFF53,
        "down" => 0xFF54,
        "page_up" | "prior" | "pgup" => 0xFF55,
        "page_down" | "next" | "pgdn" => 0xFF56,
        "end" => 0xFF57,
        "insert" => 0xFF63,
        "f1" => 0xFFBE,
        "f2" => 0xFFBF,
        "f3" => 0xFFC0,
        "f4" => 0xFFC1,
        "f5" => 0xFFC2,
        "f6" => 0xFFC3,
        "f7" => 0xFFC4,
        "f8" => 0xFFC5,
        "f9" => 0xFFC6,
        "f10" => 0xFFC7,
        "f11" => 0xFFC8,
        "f12" => 0xFFC9,
        other => return Err(format!("unsupported key name: {other}")),
    };
    Ok(sym)
}

pub fn parse_key_combo(spec: &str) -> Result<(Vec<Keysym>, Keysym), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty()
        || trimmed.len() > 40
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '_' | '-'))
    {
        return Err("key must be a name such as Return or ctrl+s".into());
    }
    let parts: Vec<&str> = trimmed.split('+').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Err("empty key combo".into());
    }
    let mut mods = Vec::new();
    for mod_name in &parts[..parts.len() - 1] {
        let sym = match mod_name.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => XK_CONTROL_L,
            "alt" => XK_ALT_L,
            "shift" => XK_SHIFT_L,
            "super" | "meta" | "win" => XK_SUPER_L,
            other => return Err(format!("unsupported modifier: {other}")),
        };
        mods.push(sym);
    }
    let main_sym = parse_key_name(parts[parts.len() - 1])?;
    Ok((mods, main_sym))
}

pub fn move_pointer(x: i32, y: i32) -> Result<(), String> {
    let xt = XTestConn::connect()?;
    xt.move_to(x, y)
}

pub fn click_button(x: i32, y: i32, button: u8) -> Result<(), String> {
    let xt = XTestConn::connect()?;
    xt.move_to(x, y)?;
    xtest::fake_input(
        &xt.conn,
        BUTTON_PRESS_EVENT,
        button,
        CURRENT_TIME,
        xt.root,
        0,
        0,
        0,
    )
    .map_err(|e| format!("XTest button press failed: {e}"))?;
    xt.conn
        .flush()
        .map_err(|e| format!("X11 flush failed: {e}"))?;
    thread::sleep(CLICK_HOLD);
    xtest::fake_input(
        &xt.conn,
        BUTTON_RELEASE_EVENT,
        button,
        CURRENT_TIME,
        xt.root,
        0,
        0,
        0,
    )
    .map_err(|e| format!("XTest button release failed: {e}"))?;
    xt.conn.sync().map_err(|e| format!("X11 sync failed: {e}"))
}

pub fn send_key_combo(spec: &str) -> Result<(), String> {
    let (mods, main_sym) = parse_key_combo(spec)?;
    let xt = XTestConn::connect()?;
    let mut mod_kcs = Vec::with_capacity(mods.len());
    for sym in mods {
        mod_kcs.push(find_keysym(&xt.conn, sym)?.0);
    }
    let (main_kc, needs_shift) = find_keysym(&xt.conn, main_sym)?;
    for &kc in &mod_kcs {
        xt.key_event(kc, true)?;
    }
    let res = xt.press_release_key(main_kc, needs_shift);
    for &kc in mod_kcs.iter().rev() {
        if let Err(err) = xt.key_event(kc, false) {
            tracing::warn!(%err, keycode = kc, "failed releasing modifier key");
        }
    }
    res
}

pub fn type_text(text: &str) -> Result<usize, String> {
    let xt = XTestConn::connect()?;
    let mut sent = 0usize;
    for ch in text.chars() {
        let sym = char_to_keysym(ch)?;
        match find_keysym(&xt.conn, sym) {
            Ok((kc, shifted)) => xt.press_release_key(kc, shifted)?,
            Err(_) => {
                let (kc, kpk, original) = find_unused_keycode(&xt.conn)?;
                let mut patched = vec![0u32; usize::from(kpk)];
                patched[0] = sym;
                let _guard = TempKeymapGuard {
                    conn: &xt.conn,
                    keycode: kc,
                    kpk,
                    original,
                };
                xt.conn
                    .change_keyboard_mapping(1, kc, kpk, &patched)
                    .map_err(|e| format!("remap keycode {kc} failed: {e}"))?;
                xt.conn
                    .sync()
                    .map_err(|e| format!("X11 sync after remap failed: {e}"))?;
                xt.press_release_key(kc, false)?;
                xt.conn
                    .sync()
                    .map_err(|e| format!("X11 sync after Unicode key failed: {e}"))?;
            }
        }
        sent += 1;
        thread::sleep(TYPE_DELAY);
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_to_keysym_covers_ascii_latin1_and_unicode() {
        assert_eq!(char_to_keysym('a').expect("ascii"), 0x61);
        assert_eq!(char_to_keysym('é').expect("latin1"), 0xE9);
        assert_eq!(char_to_keysym('ç').expect("pt-br"), 0xE7);
        assert_eq!(char_to_keysym('ã').expect("pt-br tilde"), 0xE3);
        assert_eq!(char_to_keysym('€').expect("euro"), 0x0100_20AC);
        assert_eq!(char_to_keysym('\n').expect("newline"), 0xFF0D);
        assert!(char_to_keysym('\x07').is_err());
    }

    #[test]
    fn parse_key_combo_accepts_modifiers_and_rejects_garbage() {
        let (mods, key) = parse_key_combo("ctrl+shift+s").expect("combo");
        assert_eq!(mods, vec![XK_CONTROL_L, XK_SHIFT_L]);
        assert_eq!(key, b's' as u32);
        let (mods2, key2) = parse_key_combo("Return").expect("return");
        assert!(mods2.is_empty());
        assert_eq!(key2, 0xFF0D);
        assert!(parse_key_combo("").is_err());
        assert!(parse_key_combo("ctrl+rm -rf").is_err());
        assert!(parse_key_combo("bogusmod+a").is_err());
        assert!(parse_key_combo("NotAKey").is_err());
    }

    #[test]
    #[ignore = "moves the live X11 pointer across 20 points; run manually on DISPLAY=:1"]
    fn live_xtest_pointer_accuracy_n20() {
        let xt = XTestConn::connect().expect("XTest connect");
        let orig = xt
            .conn
            .query_pointer(xt.root)
            .expect("query orig")
            .reply()
            .expect("reply orig");
        let mut max_err = 0i32;
        for i in 0..20 {
            let tx = 200 + (i % 5) * 80;
            let ty = 200 + (i / 5) * 60;
            xt.move_to(tx, ty).expect("move_to");
            let cur = xt
                .conn
                .query_pointer(xt.root)
                .expect("query")
                .reply()
                .expect("reply");
            let err = (i32::from(cur.root_x) - tx)
                .abs()
                .max((i32::from(cur.root_y) - ty).abs());
            max_err = max_err.max(err);
            assert!(
                err <= 3,
                "point {i} ({tx},{ty}) got ({},{}) err={err}",
                cur.root_x,
                cur.root_y
            );
        }
        if let Err(err) = xt.move_to(i32::from(orig.root_x), i32::from(orig.root_y)) {
            eprintln!("restore pointer position warning: {err}");
        }
        assert!(max_err <= 3);
    }
}
