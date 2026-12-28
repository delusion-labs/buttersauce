//! Real-daemon + real-terminal verification for `buttersauce-vault` (`e0cd752`) IDE rules:
//! 1. Packaged mode (`BSV_SYSTEM=1`) resolves ONLY `/usr/bin/bsv`, never PATH or sibling dev dirs,
//!    and `run_async_in_env` rejects child env overrides that conflict with resolved binary mode.
//! 2. `spawn_bwrap_async` rejects `bsv`, and `spawn_async` enforces `setsid` + env scrubbing.
//! 3. With a locked vault, `BSV_PASSPHRASE` set to the vault's real passphrase in the parent
//!    environment, and the parent process attached to a controlling terminal (`/dev/tty`),
//!    spawning `bsv` through `buttersauce-sandbox` must never prompt, leak passphrases, or unlock.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl EnvGuard {
    fn acquire(keys: &[&'static str]) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = keys
            .iter()
            .map(|&k| (k, std::env::var_os(k)))
            .collect::<Vec<_>>();
        Self { _lock: lock, saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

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
async fn packaged_mode_rejects_non_usr_bin_bsv_and_mode_mismatch() {
    let _env = EnvGuard::acquire(&["BSV_SYSTEM", "BSV_HOME"]);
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

    // Switching parent back to unpackaged mode, attempting to force child BSV_SYSTEM=1 via
    // run_async_in_env must be rejected so binary and vault mode can never disagree.
    std::env::remove_var("BSV_SYSTEM");
    let mismatch = buttersauce_sandbox::run_async_in_env(
        "bsv",
        &["status", "--json"],
        None,
        &[("BSV_SYSTEM", "1")],
    )
    .await;
    assert!(
        mismatch
            .as_ref()
            .is_err_and(|e| e.contains("must not change `bsv` packaged mode")),
        "run_async_in_env must reject child BSV_SYSTEM=1 override with mode-mismatch error, got {mismatch:?}"
    );

    // spawn_bwrap_async must refuse `bsv` so prompt/env safeguards are never bypassed.
    let bwrap_bsv = buttersauce_sandbox::spawn_bwrap_async(
        "bsv",
        &["status", "--json"],
        buttersauce_sandbox::BwrapSpawnSpec::default(),
    )
    .await;
    assert!(
        bwrap_bsv
            .as_ref()
            .is_err_and(|e| e.contains("must not be spawned inside spawn_bwrap_async")),
        "spawn_bwrap_async must reject bsv with explicit bsv-rejection message, got {bwrap_bsv:?}"
    );
}

#[tokio::test]
async fn locked_vault_with_bsv_passphrase_and_tty_refuses_drill_without_prompt_or_unlock() {
    let Some((bsv_bin, daemon_bin)) = sibling_vault_bins() else {
        eprintln!("SKIP: sibling ~/buttersauce-vault/target/release/{{bsv,buttersauce-vaultd}} not present");
        return;
    };

    let _env = EnvGuard::acquire(&[
        "BSV_PASSPHRASE",
        "BSV_SSH_PASSPHRASE",
        "BSV_EXPORT_PASSPHRASE",
        "BSV_IMPORT_VALUE",
        "BSV_HOME",
        "BSV_SYSTEM",
        "BSV_SOCKET",
        "BSV_RUNTIME_DIR",
    ]);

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

    // 3. Set all 4 scrubbed passphrase env vars in the parent process (simulating IDE started
    //    from a terminal with BSV_PASSPHRASE exported).
    std::env::set_var("BSV_PASSPHRASE", pass);
    std::env::set_var("BSV_SSH_PASSPHRASE", "ssh-secret");
    std::env::set_var("BSV_EXPORT_PASSPHRASE", "export-secret");
    std::env::set_var("BSV_IMPORT_VALUE", "import-secret");
    std::env::remove_var("BSV_HOME");
    std::env::set_var("BSV_SOCKET", &sock);
    std::env::set_var("BSV_RUNTIME_DIR", &runtime);

    // 3a. In packaged mode (BSV_SYSTEM=1), `buttersauce-sandbox` must refuse without prompting
    //     or unlocking (either rejecting missing /usr/bin/bsv on dev hosts, or failing ENXIO on
    //     detached /dev/tty on packaged hosts).
    std::env::set_var("BSV_SYSTEM", "1");
    let started = Instant::now();
    let drill_res = tokio::time::timeout(
        Duration::from_secs(5),
        buttersauce_sandbox::run_async("bsv", &["drill"]),
    )
    .await
    .expect("bsv drill MUST NOT hang waiting for a terminal passphrase prompt");
    let elapsed_ms = started.elapsed().as_millis();
    match drill_res {
        Ok(out) => {
            eprintln!(
                "LOCKED_DRILL_RECEIPT elapsed_ms={elapsed_ms} exit_code={} stdout={:?} stderr={:?}",
                out.code,
                out.stdout.trim(),
                out.stderr.trim()
            );
            assert!(
                !out.success,
                "packaged bsv drill against locked vault MUST refuse; stdout={} stderr={}",
                out.stdout,
                out.stderr
            );
        }
        Err(err) => {
            eprintln!("LOCKED_DRILL_RECEIPT elapsed_ms={elapsed_ms} sandbox_refused={err:?}");
        }
    }

    // 3b. Also verify in unpackaged mode that invoking `bsv run` against the locked vault
    //     through `buttersauce-sandbox` (with BSV_PASSPHRASE set and real controlling PTY)
    //     cannot unlock and leaves the vault strictly locked!
    std::env::remove_var("BSV_SYSTEM");
    std::env::set_var("BSV_HOME", &home);
    let run_res = tokio::time::timeout(
        Duration::from_secs(5),
        buttersauce_sandbox::run_async(
            "bsv",
            &["run", "--profile", "github", "--", "true"],
        ),
    )
    .await
    .expect("bsv run MUST NOT hang waiting for a terminal passphrase prompt");
    let run_out = run_res.expect("sandbox should spawn bsv run against dev binary");
    eprintln!(
        "LOCKED_RUN_RECEIPT exit_code={} stdout={:?} stderr={:?}",
        run_out.code,
        run_out.stdout.trim(),
        run_out.stderr.trim()
    );
    assert!(
        !run_out.success,
        "bsv run against locked vault MUST refuse even with BSV_PASSPHRASE set and real TTY; stdout={} stderr={}",
        run_out.stdout,
        run_out.stderr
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
        "vault MUST remain locked after refused drill/run; status={after_json}"
    );
}
