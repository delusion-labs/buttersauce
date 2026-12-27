//! Pure native Rust POSIX termios UART / ELM327 serial probe & I/O (`libc` only).
//! Zero Python script (`elm327_probe.py`) or subprocess required.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

fn baud_to_speed(baud: u32) -> libc::speed_t {
    match baud {
        9600 => libc::B9600,
        19200 => libc::B19200,
        38400 => libc::B38400,
        57600 => libc::B57600,
        115200 => libc::B115200,
        230400 => libc::B230400,
        460800 => libc::B460800,
        921600 => libc::B921600,
        _ => libc::B38400,
    }
}

/// Configure raw 8N1 serial termios settings and execute one line-delimited command.
pub fn serial_transact(
    port: &Path,
    baud: u32,
    cmd: &str,
    timeout: Duration,
) -> Result<String, String> {
    if !port.exists() {
        return Err(format!("serial device missing: {}", port.display()));
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(port)
        .map_err(|e| format!("open {}: {e}", port.display()))?;

    let fd = file.as_raw_fd();
    let mut tio: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut tio) } != 0 {
        return Err(format!("tcgetattr failed on {}", port.display()));
    }
    unsafe {
        libc::cfmakeraw(&mut tio);
        let spd = baud_to_speed(baud);
        libc::cfsetispeed(&mut tio, spd);
        libc::cfsetospeed(&mut tio, spd);
        tio.c_cflag |= libc::CLOCAL | libc::CREAD | libc::CS8;
        tio.c_cc[libc::VMIN] = 0;
        tio.c_cc[libc::VTIME] = 1;
        if libc::tcsetattr(fd, libc::TCSANOW, &tio) != 0 {
            return Err(format!("tcsetattr failed on {}", port.display()));
        }
        libc::tcflush(fd, libc::TCIOFLUSH);
    }

    let payload = format!("{}\r\n", cmd.trim());
    file.write_all(payload.as_bytes())
        .map_err(|e| format!("write {}: {e}", port.display()))?;
    file.flush()
        .map_err(|e| format!("flush {}: {e}", port.display()))?;

    let start = Instant::now();
    let mut acc = Vec::with_capacity(512);
    let mut buf = [0u8; 256];
    while start.elapsed() < timeout {
        match file.read(&mut buf) {
            Ok(0) => std::thread::sleep(Duration::from_millis(20)),
            Ok(n) => {
                acc.extend_from_slice(&buf[..n]);
                if acc.contains(&b'>') || acc.len() >= 4096 {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !acc.is_empty() && start.elapsed() > Duration::from_millis(250) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("read {}: {e}", port.display())),
        }
    }

    Ok(String::from_utf8_lossy(&acc)
        .replace('\r', "\n")
        .trim()
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_port_returns_clean_error_without_subprocesses() {
        let res = serial_transact(
            Path::new("/dev/nonexistent_buttersauce_tty_99"),
            115200,
            "ATZ",
            Duration::from_millis(100),
        );
        assert!(res.is_err());
    }
}
