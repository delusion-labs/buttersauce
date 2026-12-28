# Buttersauce (`v0.1.0-alpha`)

**Your GPU. Your keys. Your sandbox.**

Your IDE gets acquired. Free tiers vanish. Half the viral desktop agents let a poisoned README or shady marketplace skill leak your auth token and run raw host commands without a sandbox.

**Buttersauce** is a local-first Linux desktop coding agent in Rust + Tauri (`buttersauce-hive` + `buttersauce-deck`) built on consumer GPUs:
- **Contained by default:** Every production subprocess routes through `crates/buttersauce-sandbox` (`bwrap` unprivileged userns/netns, binary allowlist, canonicalized `../` workspace boundary returning HTTP `400`, zero `shell=True`).
- **A real coder loop, not a chat box:** Bounded 18-step tool use (`glob_files`, `grep_content`, `list_dir`, `read_file_range`, `edit_file`, `write_file`, sandboxed `run_command`, `symbols_outline`, `inspect_diagnostics`), atomic `Code Diff` worktree Apply/Reject, and `@Folder` / `@Errors` composer pills.
- **Fail-closed privacy:** `BUTTERSAUCE_LOCAL_ONLY=1` blocks cloud discovery, remote MCP probes, external map tiles, and outbound research with HTTP `403`. Every turn, failed attempt (`ok=0`), latency, and tool call persists to SQLite (`Activity`).
- **Live Screen Sight & Vision Firewall:** Continuous authenticated MJPEG screen capture (X11 + Wayland `grim` / `xdg-desktop-portal`) with anti-mirror non-self window targeting, sensitive-window auto-pause, and `frame_firewall.rs` as the sole outbound vision HTTP client.
- **Measured footprint (2026-12-28):** `57.3 MB` isolated idle RSS on `buttersauce-hive`, `20.2 MB` slim `.deb`, `0` `cargo audit` vulnerabilities, `100/100` module eval.

**Got an 8–12 GB GPU and zero patience for SaaS rug-pulls? Install it, run Burn Test, grab a wrench.**

![Buttersauce Workbench with Live 1-Click Burn Test](docs/assets/burn-test-live.png)

## Quickstart (First 5 Minutes on Ubuntu 24.04)

### Option A — Install the Slim `.deb` (`20.2 MB`, Fastest)

```bash
# 1. Download buttersauce_0.1.0_amd64.deb + SHA256SUMS.txt from GitHub Releases (v0.1.0-alpha):
sha256sum -c SHA256SUMS.txt
sudo apt update && sudo apt install -y ./buttersauce_0.1.0_amd64.deb

# 2. Install Ollama for local chat/coding (CPU-only works with smaller quants like llama3.2:1b/3b, slower):
ollama pull llama3.2:latest
ollama pull nomic-embed-text

# 3. Verify your host environment & run the 4-vector containment Burn Test:
BUTTERSAUCE_LOCAL_ONLY=1 /opt/buttersauce/bin/buttersauce-ctl doctor
BUTTERSAUCE_LOCAL_ONLY=1 /opt/buttersauce/bin/buttersauce-ctl burn-test

# 4. Launch the desktop workbench and click "Run Burn Test":
buttersauce
```

> **Stock Ubuntu `bwrap` note:** Ubuntu 24.04 ships `bubblewrap 0.9.0` (22.04 ships `0.6.1`). `buttersauce-ctl doctor` intentionally prints a loud `WARN` on `bwrap_version` when host `bwrap < 0.12.0` (`CVE-2026-87766`). Normal local coding and `burn-test` still run; security challenge `#7` requires `bwrap >= 0.12.0`. See [`docs/INSTALL_PROOF.md`](docs/INSTALL_PROOF.md) for a verbatim blank `ubuntu:24.04` install log.

### Option B — Clone & Launch Everything in One Command

```bash
# Ubuntu 24.04 build dependencies (Rust + Node 22 + WebKitGTK + Bubblewrap):
sudo apt update && sudo apt install -y \
  bubblewrap pkg-config libdbus-1-dev libasound2-dev libsqlite3-dev \
  libx11-dev libxtst-dev libxrandr-dev libxi-dev \
  libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev build-essential

# Runs doctor + burn-test, starts an isolated local-only hive, AND opens the desktop workbench:
./scripts/dev-up.sh
```

Want the 5-minute code tour first? Read **[`docs/ARCHITECTURE_MAP.md`](docs/ARCHITECTURE_MAP.md)**.

## Honest Status (No Hype)

| Area | Status | Reality Check |
| --- | --- | --- |
| `bwrap` sandbox & `LOCAL_ONLY=1` | **Working** | Sole `Command::new` site in `crates/buttersauce-sandbox`; `../` escapes return `400`; cloud egress fails closed (`403`). Challenge `#7` requires host `bwrap >= 0.12.0` (`CVE-2026-87766`) |
| Native Rust + Tauri Linux desk | **Working** | `57.3 MB` isolated idle RSS (`buttersauce-hive`, 2026-12-28), `20.2 MB` slim `.deb`, `Graphite` / `Light` / `High Contrast` themes |
| Bounded agent loop & coder tools | **Working** | 18-step cap, promise/duplicate guards, `@Folder` / `@Errors`, GUI Launch cards, sandboxed `run_command` (`--unshare-net`) |
| Live Screen Sight & Vision Firewall | **Working** | X11 + native Wayland (`grim` / `xdg-desktop-portal`), anti-mirror non-self window targeting, authenticated MJPEG stream, `frame_firewall.rs` sole outbound client, sensitive-window auto-pause |
| Sandboxed `SKILL.md` manifests | **Working** | Import fails closed without `permissions`. `network: none` is the default tool path (`--unshare-net`). `network: loopback` is accepted and stored, but it is **not** a loopback-only jail: sandbox `allow_net=true` keeps the host network namespace, so host `127.0.0.1` services stay reachable. Hive API routes still require `BUTTERSAUCE_BUS_SECRET` |
| Local `Code Diff` | **Working** | Atomic worktree Apply/Reject with `409` conflict rollback |
| MCP `2026-07-28` + legacy fallback | **Working** | Settings probe and runtime tool calls try stateless `server/discover`, then `initialize` |
| Grounded research & nearby geo | **Working** | Short research queries require query-token coverage in the spoken answer and source titles; nearby lookup fails closed without a fresh GPS fix and keeps named POIs rather than street labels |
| LAN/HTTPS Phone Relay + QR | **Working** | `buttersauce-phone` ships in the slim `.deb` and binds `0.0.0.0:7856` by default (`BUTTERSAUCE_PHONE_BIND` override) to proxy `/mobile` & `/location` |
| CUDA Voice + `aasist.onnx` + Challenge | **Optional** | Separate full voice bundle (`BUTTERSAUCE_INCLUDE_VOICE=1`): CUDA `ECAPA-TDNN` + `Whisper` + ONNX `AntiSpoofEngine` (`./scripts/fetch-aasist.sh`, SHA-256 `130e536266b7c537f9a13029e1612a9f392fd1cc827783683b6d1c062a3db5e1`; missing weight fail-closed) + 2-word spoken destructive challenge |
| Webcam daemon (`buttersauce-camera`) | **Optional** | Ships in the slim `.deb`; gated by Session On/Off and inactive by default until enabled on a host with a V4L2 device |
| `sqlite-vec` vector search | **Working** | Pinned to `v0.1.9` (`DELETE` chunk reclamation & `#274` regression tested); falls back to FTS5 if absent (`./scripts/build-vec0.sh` for ARM64 / non-Ubuntu) |
| BYOM, Key Vault & MCP | **Working** | Local Ollama / LM Studio / vLLM plus OpenAI, Anthropic (`anthropic-version: 2026-10-21`), Gemini, OpenRouter. API keys go to Linux Secret Service, with an explicit `0600` headless fallback. Optional companion [`buttersauce-vault`](docs/VAULT_INTEGRATION.md) (`bsv`) integrates live in Settings + `doctor` for phantom-token proxying and offline `bsv drill` verification |
| 5-mode Autonomy | **Working** | `Standby`, `Observer`, `Ask-First` (default), `Interactive`, and `Proactive`, with TTL proposal cards. Orthogonal to `LOCAL_ONLY` |
| macOS / Windows native builds | **Not yet** | Linux-first (`bwrap` + WebKitGTK) |

## Two Open Community Challenges (Grab a Wrench)

1. **The 8 GB Club ([Issue `#3`](https://github.com/delusion-labs/buttersauce/issues/3) · [Submit Recipe](https://github.com/delusion-labs/buttersauce/issues/new?template=8gb_club_recipe.yml)):** [`docs/BENCHMARKS_V01.md`](docs/BENCHMARKS_V01.md) §5 records an 8 GB-class recipe on a 12 GB RTX 3060; a real 8 GB laptop measurement is still open. Drop a benchmarked `models.toml` + `OLLAMA_KV_CACHE_TYPE=q8_0` recipe for your 6–12 GB GPU with real `tok/s` and `ollama ps` / `nvidia-smi` output.
2. **Break the Sauce ([Issue `#7`](https://github.com/delusion-labs/buttersauce/issues/7) · [Submit Report](https://github.com/delusion-labs/buttersauce/issues/new?template=break_the_sauce.yml)):** Try to escape `bwrap`, bypass `BUTTERSAUCE_LOCAL_ONLY=1`, trick `Ask-First`, or spoof `ECAPA-TDNN`. Start with `BUTTERSAUCE_LOCAL_ONLY=1 ./target/release/buttersauce-ctl burn-test` on **`bubblewrap >= 0.12.0`** (fixes `CVE-2026-87766`). A report that only reproduces on `bwrap < 0.12.0` is an OS-package finding, not a Buttersauce `BS-001`.
   - **Hall of Fame:** `BS-001` — *open (first confirmed bypass on `bwrap >= 0.12.0` gets credited here + a permanent regression test).*

See **[`docs/GOOD_FIRST_ISSUES.md`](docs/GOOD_FIRST_ISSUES.md)** for the full starter list.

| Vision Firewall (`LOCAL_ONLY` + Session Privacy Guard) | Semantic Memory Graph (`FTS5 + sqlite-vec v0.1.9`) |
| --- | --- |
| ![Vision Firewall](docs/assets/vision-firewall.png) | ![Memory Graph](docs/assets/memory-graph.png) |

| Settings — BYOM, Key Vault & Per-Role Routing | Code Diff Workbench (Light Theme) |
| --- | --- |
| ![Settings Models and Key Vault](docs/assets/settings-models-graphite.png) | ![Code Diff Light Theme](docs/assets/codediff-light.png) |

| Buttersauce Workbench (Light Theme — Ask-First Mode) |
| --- |
| ![Buttersauce Light Theme](docs/assets/autonomy-ask-first.png) |

## Workspace Profiles (`BUTTERSAUCE_PROFILE=core|full`)

New installs default to **`BUTTERSAUCE_PROFILE=core`**: **`Assistant`, `Missions`, `Code Diff`, `Activity`, `Memory`, `Research`, `Studio`, and `Vision`** (plus `Settings` and `Ctrl+K` command palette). **Vision in core is the live screen-sight pane**; the optional `buttersauce-camera` webcam daemon is a separate sidecar.

Power users can enable the extra workstation modules (**`Sky Hub`, `Geo Map`, `Life Ops`, `Lab Bench`**) anytime with `BUTTERSAUCE_PROFILE=full` or `[ui] profile = "full"` in `buttersauce.toml`.

## Scope Split

### Core v0.1 (Linux)

| Component | Path | Role |
| --- | --- | --- |
| `buttersauce-hive` | `crates/buttersauce-hive` | Supervisor, ReAct/tool loop, Mission DAG engine, Key Vault, MCP manager, HTTP/SSE gateway, Unix blackboard host |
| `buttersauce-deck` | `deck/` (`deck/src`, `deck/src-tauri`) | Native Tauri 2 + WebKitGTK desktop workbench (`Graphite`, `Light`, `High Contrast`, pop-out windows) |
| `buttersauce-sandbox` | `crates/buttersauce-sandbox` | Allowlisted subprocess & Bubblewrap (`bwrap`) containment boundary (sole production `Command::new` site) |
| `buttersauce-blackboard` | `crates/buttersauce-blackboard` | Authenticated Unix-socket pub/sub, leases, and rolling per-minute budgets |
| `buttersauce-events` | `crates/buttersauce-events` | Versioned typed event and bus protocol schemas |
| `buttersauce-worldstate` | `crates/buttersauce-worldstate` | Lock-free zero-`unsafe` SeqLock snapshot state (Loom-checked under `--features loom`; 30-round Criterion study) |
| `buttersauce-omniscience` | `crates/buttersauce-omniscience` | SQLite WAL + FTS5 + optional `vec0` semantic graph and codebase twin |
| `buttersauce-ctl` | `crates/buttersauce-hive/src/bin/buttersauce-ctl.rs` | Operator CLI (`doctor`, `voice-doctor`, `burn-test`, daemon control) |

### Experimental / Opt-In Modules

- **`buttersauce-audio` (`crates/buttersauce-audio`):** Optional voice lane (Silero VAD, Whisper/Parakeet ASR, ECAPA-TDNN speaker ID, `aasist.onnx` anti-spoofing engine, Piper TTS) with `AutonomyGate` enforcement. Slim Core packages omit this CUDA daemon; install separately via the modular [`buttersauce-voice` add-on](docs/VOICE_BUNDLE.md) (`./scripts/fetch-voice-models.sh` + `./scripts/package-voice-addon.sh` + `buttersauce-ctl voice-doctor`).
- **`buttersauce-camera` (`crates/buttersauce-camera`):** Optional V4L2 webcam streamer daemon (inactive by default; auto-stopped when desktop session is off).
- **`buttersauce-phone` (`crates/buttersauce-hive/src/bin/buttersauce-phone.rs`):** Optional LAN/HTTPS phone relay on `:7856` (`0.0.0.0:7856` default; start manually when you want the QR relay).
- **Auxiliary workstation integrations:** `home_twin`, `auto_obd`, `lab_bench`, `sky`, and `geo` stay behind `BUTTERSAUCE_PROFILE=full`.

## Benchmarks & Verification

Full tier-split numbers live in **[`docs/BENCHMARKS_V01.md`](docs/BENCHMARKS_V01.md)** and **[`docs/EVAL_V1_MODULES.md`](docs/EVAL_V1_MODULES.md)**:

- **100-task automated module eval (`scripts/eval-modules-v1.mjs`, measured 2026-12-28):** `100 / 100 PASS` (`0 FAIL`, `0 TIMEOUT`, `0 SKIPPED`; `19/19` live local 3B/8B/VLM Ollama tasks on RTX 3060, p50 `1175 ms` / p95 `5359 ms`).
- **Concurrency:** `buttersauce-worldstate` Loom model clean + `383,589,530` reads / `60 s` / `0` torn reads.
- **Documentation map:** [`docs/INDEX.md`](docs/INDEX.md) · [`docs/ARCHITECTURE_MAP.md`](docs/ARCHITECTURE_MAP.md) · [`docs/BENCHMARKS_V01.md`](docs/BENCHMARKS_V01.md) · [`docs/EVAL_V1_MODULES.md`](docs/EVAL_V1_MODULES.md) · [`docs/INSTALL_PROOF.md`](docs/INSTALL_PROOF.md) · [`docs/VOICE_BUNDLE.md`](docs/VOICE_BUNDLE.md) · [`docs/VAULT_INTEGRATION.md`](docs/VAULT_INTEGRATION.md) · [`docs/UI_RUBRIC.md`](docs/UI_RUBRIC.md) · [`docs/GOOD_FIRST_ISSUES.md`](docs/GOOD_FIRST_ISSUES.md)

## Developer / Maintainer Checks

### 1. Offline verification floor & `vec0.so` provenance

```bash
./scripts/verify-vec0.sh
BUTTERSAUCE_VERIFY_OFFLINE=1 ./scripts/verify-truth.sh
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo clippy --manifest-path deck/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path deck/src-tauri/Cargo.toml
(cd deck && npm ci && npm run build && npm test)
```

> **Note on `vendor/vec0.so`:** Optional `sqlite-vec` (`v0.1.9`, `x86_64-linux-gnu`) verified against SHA-256 `5923730861b86c707cca5602b5f91092f9e52a46706dbc6e269fd4bb9c4498e8`. Run `./scripts/build-vec0.sh` on ARM64 or non-Ubuntu distros; if absent, `buttersauce-omniscience` degrades cleanly to SQLite FTS5.

### 2. Concurrency proofs (Loom)

```bash
cargo test -p buttersauce-worldstate --test loom --features loom
cargo test -p buttersauce-hive --test seqlock_loom --features loom
```

### 3. Release build & slim `.deb` packaging

```bash
cargo build --release --workspace --bins
cargo build --release --manifest-path deck/src-tauri/Cargo.toml

# Slim Core v0.1 package (default BUTTERSAUCE_INCLUDE_VOICE=0 -> 20.2 MB .deb):
BUTTERSAUCE_PACKAGE_SKIP_BUILD=1 BUTTERSAUCE_DIST_DIR=/tmp/buttersauce-pkg-test ./scripts/package-linux.sh

# Optional modular Voice Add-On package (`buttersauce-voice`, requires slim Core):
./scripts/fetch-voice-models.sh
BUTTERSAUCE_PACKAGE_SKIP_BUILD=1 ./scripts/package-voice-addon.sh

# Optional all-in-one bundle including local voice weights (Whisper/Piper/ECAPA/Silero/AASIST):
BUTTERSAUCE_PACKAGE_SKIP_BUILD=1 BUTTERSAUCE_INCLUDE_VOICE=1 BUTTERSAUCE_DIST_DIR=/tmp/buttersauce-pkg-test ./scripts/package-linux.sh
```

### Known Upstream Dependency Disclosures

- **Root workspace (`Cargo.lock`):** `cargo audit` reports **`0` vulnerabilities** and `1` allowed warning (`RUSTSEC-2026-0706` on `git2@0.21.0` `DiffBinaryFile::data()`, which Buttersauce does not call); `cargo deny check` passes (`advisories ok, bans ok, licenses ok, sources ok`).
- **Desktop Tauri shell (`deck/src-tauri/Cargo.lock`):** `cargo audit` reports **`0` vulnerabilities** and `3` upstream Tauri transitive warnings (`RUSTSEC-2026-0371` `zbus_names@4.3.5`, `RUSTSEC-2026-0370` `zvariant@5.15.1`, `RUSTSEC-2026-0372` `zvariant_derive@5.15.1`). The lock pins `glib@0.22.11`.
- **Host Bubblewrap:** Challenge `#7` and packaged security reviews use **`bubblewrap >= 0.12.0`**. `buttersauce-ctl doctor` warns when the host package is older.

## License & Security

Dual-licensed under **`MIT OR Apache-2.0`** — Copyright © 2026 Frederico Fernando Murino Nogueira. Nobody can relicense or close this out from under contributors.

See [`LICENSE-MIT`](LICENSE-MIT), [`LICENSE-APACHE`](LICENSE-APACHE), [`NOTICE`](NOTICE), [`CONTRIBUTING.md`](CONTRIBUTING.md), and [`SECURITY.md`](SECURITY.md).
