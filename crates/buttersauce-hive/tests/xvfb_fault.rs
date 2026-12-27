//! Real Xvfb kill/restart fault test for WorldState v2 X11 window sensor.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use buttersauce_hive::world::{self, SensorHealth, WorldState};

struct XvfbGuard {
    display_num: u32,
    child: Option<Child>,
}

impl XvfbGuard {
    fn spawn(display_num: u32) -> Self {
        let display = format!(":{display_num}");
        #[expect(
            clippy::disallowed_methods,
            reason = "integration fault test spawns real /usr/bin/Xvfb to verify X11 sensor reconnect"
        )]
        let child = match Command::new("/usr/bin/Xvfb")
            .args([&display, "-screen", "0", "640x480x24", "-nolisten", "tcp"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(err) => panic!("FAIL: failed to spawn /usr/bin/Xvfb on {display}: {err}"),
        };
        Self {
            display_num,
            child: Some(child),
        }
    }

    fn kill_and_wait(&mut self) {
        if let Some(mut c) = self.child.take() {
            if let Err(err) = c.kill() {
                if err.kind() != std::io::ErrorKind::InvalidInput {
                    eprintln!("xvfb kill warning: {err}");
                }
            }
            if let Err(err) = c.wait() {
                eprintln!("xvfb wait warning: {err}");
            }
            remove_display_files(self.display_num);
        }
    }
}

impl Drop for XvfbGuard {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

fn display_lock_path(d: u32) -> String {
    format!("/tmp/.X{d}-lock")
}

fn display_sock_path(d: u32) -> String {
    format!("/tmp/.X11-unix/X{d}")
}

fn remove_display_files(d: u32) {
    for path in [display_lock_path(d), display_sock_path(d)] {
        if let Err(err) = std::fs::remove_file(&path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("xvfb cleanup warning ({path}): {err}");
            }
        }
    }
}

fn is_stale_lock_file(lock_path: &str) -> bool {
    let raw = match std::fs::read_to_string(lock_path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("xvfb lock read warning ({lock_path}): {err}");
            return false;
        }
    };
    let pid: u32 = match raw.trim().parse() {
        Ok(p) if p > 0 => p,
        _ => return false,
    };
    !std::path::Path::new(&format!("/proc/{pid}")).exists()
}

fn pick_free_display() -> u32 {
    for d in 95..=120 {
        let lock = display_lock_path(d);
        let sock = display_sock_path(d);
        if !std::path::Path::new(&lock).exists() && !std::path::Path::new(&sock).exists() {
            return d;
        }
    }
    // Reclaim only genuinely stale dead-PID locks inside the test range :95..=:120.
    for d in 95..=120 {
        let lock = display_lock_path(d);
        if std::path::Path::new(&lock).exists() && is_stale_lock_file(&lock) {
            remove_display_files(d);
            return d;
        }
    }
    panic!("FAIL: no free or stale X11 display in :95..=:120");
}

#[test]
fn fault_test_xvfb_kill_and_recover() {
    let xvfb_bin = "/usr/bin/Xvfb";
    assert!(
        std::path::Path::new(xvfb_bin).exists(),
        "FAIL: /usr/bin/Xvfb not installed"
    );

    let display_num = pick_free_display();
    let display = format!(":{display_num}");
    std::env::set_var("DISPLAY", &display);

    let mut srv1 = XvfbGuard::spawn(display_num);
    let ws = WorldState::start(world::repo_root());

    // 1. Wait for win_health == Ok
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && ws.snapshot().win_health() != SensorHealth::Ok {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        ws.snapshot().win_health(),
        SensorHealth::Ok,
        "window sensor must reach Ok on live Xvfb"
    );

    // 2. Kill Xvfb -> assert win_health degrades to Unavailable
    srv1.kill_and_wait();
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && ws.snapshot().win_health() == SensorHealth::Ok {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        ws.snapshot().win_health(),
        SensorHealth::Unavailable,
        "window sensor must degrade to Unavailable after Xvfb kill"
    );

    // 3. Restart Xvfb -> assert window sensor auto-reconnects and recovers to Ok
    let mut srv2 = XvfbGuard::spawn(display_num);
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && ws.snapshot().win_health() != SensorHealth::Ok {
        std::thread::sleep(Duration::from_millis(50));
    }
    let recovered = ws.snapshot().win_health();
    srv2.kill_and_wait();
    assert_eq!(
        recovered,
        SensorHealth::Ok,
        "window sensor must auto-reconnect and recover to Ok after Xvfb restart"
    );
    eprintln!("XVFB_FAULT_TEST ({display}): Ok -> kill(Unavailable) -> restart(Ok) PASSED");
}
