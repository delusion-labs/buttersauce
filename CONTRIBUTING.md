# Contributing to BUTTERSAUCE

Thank you for your interest in contributing to **BUTTERSAUCE**, a local-first Linux desktop agent and Tauri workbench (`buttersauce-hive` + `buttersauce-deck`).

## Quick Local Setup (5 Minutes)

1. **System prerequisites (Ubuntu/Debian):**
   ```bash
   sudo apt-get install -y bubblewrap libwebkit2gtk-4.1-dev libgtk-3-dev \
     libayatana-appindicator3-dev librsvg2-dev pkg-config build-essential
   ```
   Challenge `#7` and security reviews need **`bubblewrap >= 0.12.0`** (`CVE-2026-87766`). Stock Ubuntu 22.04 ships `0.6.1` and stock Ubuntu 24.04 ships `0.9.0`.
2. **Verify your local environment:**
   ```bash
   cargo build --release -p buttersauce-hive --bin buttersauce-ctl
   ./target/release/buttersauce-ctl doctor
   ```
   `buttersauce-ctl doctor` checks Bubblewrap unprivileged userns containment (including Ubuntu AppArmor guidance), warns when `bwrap` is below `0.12.0`, and also checks `buttersauce.toml` / `models.toml`, local Ollama availability, optional `vec0.so` SHA-256, and GTK3/WebKitGTK runtime hints.

## Engineering Standards

- **Zero theater / fail-closed runtime:** No stubbed buttons, no silent error swallowing (`let _ =` / `unwrap_or_default(` on fallible paths), no `#[allow(...)]` lint suppressions in production Rust, and no `Command::new` outside `crates/buttersauce-sandbox`.
- **UI craft:** Follow [`docs/UI_RUBRIC.md`](docs/UI_RUBRIC.md) and the Graphite design token system (`deck/src/styles/tokens.css` + `deck/src/styles/workspace.css`).
- **Workspace profiles:** Keep default new installs focused on `BUTTERSAUCE_PROFILE=core` (`Assistant`, `Missions`, `Code Diff`, `Activity`, `Memory`, `Research`, `Studio`, and `Vision`). Screen sight and the Vision pane stay in core; the optional `buttersauce-camera` webcam daemon is separate. Extra workstation modules (`Sky Hub`, `Geo Map`, `Life Ops`, `Lab Bench`) remain gated under `BUTTERSAUCE_PROFILE=full`.

## Required Verification Floor Before Opening a PR

```bash
BUTTERSAUCE_VERIFY_OFFLINE=1 ./scripts/verify-truth.sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p buttersauce-worldstate --test loom --features loom
cargo clippy --manifest-path deck/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path deck/src-tauri/Cargo.toml
(cd deck && npm run build && npm test)
```

See [`docs/GOOD_FIRST_ISSUES.md`](docs/GOOD_FIRST_ISSUES.md) for scoped starter tasks.

