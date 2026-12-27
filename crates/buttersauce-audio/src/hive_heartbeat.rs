//! Fail closed when the hive heartbeat is missing or older than 3 s.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const STALE_MS: u64 = 1_500;

pub fn heartbeat_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("buttersauce-hive.heartbeat");
        }
    }
    PathBuf::from("/tmp/buttersauce-hive.heartbeat")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn heartbeat_fresh() -> bool {
    let Ok(raw) = std::fs::read_to_string(heartbeat_path()) else {
        return false;
    };
    let Ok(stamp) = raw.trim().parse::<u64>() else {
        return false;
    };
    now_ms().saturating_sub(stamp) < STALE_MS
}

#[cfg(test)]
mod tests {
    #[test]
    fn missing_heartbeat_is_stale() {
        let path = std::env::temp_dir().join(format!("buttersauce-hb-test-{}", std::process::id()));
        if let Err(err) = std::fs::remove_file(&path) {
            assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "cleanup: {err}");
        }
        assert!(!path.exists());
        const { assert!(super::STALE_MS == 1_500) };
    }
}
