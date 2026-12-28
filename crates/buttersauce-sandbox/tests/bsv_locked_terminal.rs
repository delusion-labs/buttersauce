//! Real-daemon + real-terminal verification for `buttersauce-vault` (`e0cd752`) IDE rules:
//! 1. Packaged mode (`BSV_SYSTEM=1`) resolves ONLY `/usr/bin/bsv`, never PATH or sibling dev dirs.
//! 2. With a locked vault, `BSV_PASSPHRASE` set to the vault's real passphrase in the parent
//!    environment, and the parent process attached to a controlling terminal (`/dev/tty`),
//!    spawning `bsv drill` through `buttersauce-sandbox` must refuse immediately with no prompt
//!    and no unlock.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct DaemonGuard {
    child: Child,
    root: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn sibling_vault_bins() -> Option<(PathBuf, PathBuf)> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let dir = home.join("buttersauce-vault/target/release");
    let bsv = dir.join("bsv");
    let daemon = dir.join("buttersauce-vaultd");
    if bsv.is_file() && daemon.is_file() {
        Some((bsv, daemon))
    } else {
        None
    }
}

#[tokio::test]
async fn packaged_mode_rejects_non_usr_bin_bsv() {
    // Save and restore env strictly within this single-threaded test.
    let prev_sys = std::env::var_os("BSV_SYSTEM");
    let prev_home = std::env::var_os("BSV_HOME");
    std::env::remove_var("BSV_HOME");
    std::env::set_var("BSV_SYSTEM", "1");

    assert!(buttersauce_sandbox::is_bsv_packaged_mode());
    let resolved = buttersauce_sandbox::resolve_allowed_bin("bsv");
    if Path::new("/usr/bin/bsv").is_file() {
        let path = resolved.expect("/usr/bin/bsv exists so resolve must succeed");
        assert_eq!(path, Path::new("/usr/bin/bsv"));
    } else {
        assert!(
            resolved.is_err(),
            "packaged mode without /usr/bin/bsv must fail instead of using PATH or dev builds, got {resolved:?}"
        );
    }

    match prev_sys {
        Some(v) => std::env::set_var("BSV_SYSTEM", v),
        None => std::env::remove_var("BSV_SYSTEM"),
    }
    match prev_home {
        Some(v) => std::env::set_var("BSV_HOME", v),
        None => std::env::remove_var("BSV_HOME"),
    }
}

#[tokio::test]
async fn locked_vault_with_bsv_passphrase_and_tty_refuses_drill_without_prompt_or_unlock() {
    let Some((bsv_bin, daemon_bin)) = sibling_vault_bins() else {
        eprintln!("SKIP: sibling ~/buttersauce-vault/target/release/{{bsv,buttersauce-vaultd}} not present");
        return;
    };

    let root = std::env::temp_dir().join(format!("bs-vault-lock-test-{}", std::process::id()));
    let home = root.join("home");
    let runtime = root.join("run");
    let sock = runtime.join("vaultd.sock");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&home).expect("create temp vault home");
    std::fs::create_dir_all(&runtime).expect("create temp vault runtime");

    // 1. Start an isolated real `buttersauce-vaultd` (external test fixture outside the IDE)
    #[expect(clippy::disallowed_methods)]
    let child = Command::new(&daemon_bin)
        .env("BSV_HOME", &home)
        .env("BSV_RUNTIME_DIR", &runtime)
        .env("BSV_SOCKET", &sock)
        .env("BSV_KDF_FAST", "1")
        .env_remove("BSV_SYSTEM")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn isolated buttersauce-vaultd");
    let _guard = DaemonGuard {
        child,
        root: root.clone(),
    };

    // Wait for daemon socket
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sock.exists() {
        assert!(
            Instant::now() < deadline,
            "isolated buttersauce-vaultd did not create {}",
            sock.display()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 2. Initialize and immediately lock the vault outside the IDE (using the real passphrase)
    let pass = "real-vault-passphrase-for-lock-test";
    #[expect(clippy::disallowed_methods)]
    let init_out = Command::new(&bsv_bin)
        .arg("init")
        .env("BSV_HOME", &home)
        .env("BSV_RUNTIME_DIR", &runtime)
        .env("BSV_SOCKET", &sock)
        .env("BSV_KDF_FAST", "1")
        .env("BSV_PASSPHRASE", pass)
        .output()
        .expect("run bsv init");
    assert!(
        init_out.status.success(),
        "bsv init failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    #[expect(clippy::disallowed_methods)]
    let lock_out = Command::new(&bsv_bin)
        .arg("lock")
        .env("BSV_HOME", &home)
        .env("BSV_RUNTIME_DIR", &runtime)
        .env("BSV_SOCKET", &sock)
        .output()
        .expect("run bsv lock");
    assert!(
        lock_out.status.success(),
        "bsv lock failed: {}",
        String::from_utf8_lossy(&lock_out.stderr)
    );

    // Confirm vault is initialized=true, unlocked=false BEFORE drill
    #[expect(clippy::disallowed_methods)]
    let st_before = Command::new(&bsv_bin)
        .args(["status", "--json"])
        .env("BSV_HOME", &home)
        .env("BSV_RUNTIME_DIR", &runtime)
        .env("BSV_SOCKET", &sock)
        .output()
        .expect("status before");
    let before_json: serde_json::Value =
        serde_json::from_slice(&st_before.stdout).expect("parse status before");
    assert_eq!(before_json["initialized"], true);
    assert_eq!(before_json["unlocked"], false);

    // 3. Simulate IDE started from a terminal with BSV_PASSPHRASE set in the parent process
    //    and invoke `bsv drill` in packaged mode (BSV_SYSTEM=1, BSV_HOME unset, pointing at the
    //    locked daemon socket) through `buttersauce_sandbox`.
    let prev_pass = std::env::var_os("BSV_PASSPHRASE");
    let prev_home = std::env::var_os("BSV_HOME");
    let prev_sys = std::env::var_os("BSV_SYSTEM");
    std::env::set_var("BSV_PASSPHRASE", pass);
    std::env::remove_var("BSV_HOME");
    std::env::remove_var("BSV_SYSTEM");

    let sock_str = sock.display().to_string();
    let runtime_str = runtime.display().to_string();
    let started = Instant::now();
    let drill_res = tokio::time::timeout(
        Duration::from_secs(5),
        buttersauce_sandbox::run_async_in_env(
            "bsv",
            &["drill"],
            None,
            &[
                ("BSV_SYSTEM", "1"),
                ("BSV_SOCKET", sock_str.as_str()),
                ("BSV_RUNTIME_DIR", runtime_str.as_str()),
            ],
        ),
    )
    .await
    .expect("bsv drill MUST NOT hang waiting for a terminal passphrase prompt");

    // Restore parent env
    match prev_pass {
        Some(v) => std::env::set_var("BSV_PASSPHRASE", v),
        None => std::env::remove_var("BSV_PASSPHRASE"),
    }
    match prev_home {
        Some(v) => std::env::set_var("BSV_HOME", v),
        None => std::env::remove_var("BSV_HOME"),
    }
    match prev_sys {
        Some(v) => std::env::set_var("BSV_SYSTEM", v),
        None => std::env::remove_var("BSV_SYSTEM"),
    }

    let out = drill_res.expect("sandbox should spawn bsv drill");
    let elapsed_ms = started.elapsed().as_millis();
    eprintln!(
        "LOCKED_DRILL_RECEIPT elapsed_ms={elapsed_ms} exit_code={} stdout={:?} stderr={:?}",
        out.code,
        out.stdout.trim(),
        out.stderr.trim()
    );

    // Must refuse immediately with non-zero exit code
    assert!(
        !out.success,
        "packaged bsv drill against locked vault MUST refuse even with BSV_PASSPHRASE set and controlling TTY; stdout={} stderr={}",
        out.stdout,
        out.stderr
    );

    // 4. Confirm the vault stayed strictly LOCKED afterward
    #[expect(clippy::disallowed_methods)]
    let st_after = Command::new(&bsv_bin)
        .args(["status", "--json"])
        .env("BSV_HOME", &home)
        .env("BSV_RUNTIME_DIR", &runtime)
        .env("BSV_SOCKET", &sock)
        .output()
        .expect("status after");
    let after_json: serde_json::Value =
        serde_json::from_slice(&st_after.stdout).expect("parse status after");
    assert_eq!(after_json["initialized"], true);
    assert_eq!(
        after_json["unlocked"], false,
        "vault MUST remain locked after refused drill; status={after_json}"
    );
}
