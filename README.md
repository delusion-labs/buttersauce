# Buttersauce (`v0.1.0-alpha`)

**No VC. No \$200/mo rent. No un-sandboxed cowboy shells. No theater.**

Your IDE gets acquired. Free tiers vanish. Half the viral desktop agents let a poisoned README or shady marketplace skill leak your auth token and run raw host commands without a sandbox.

**Buttersauce** is a local-first Linux desktop agent in Rust + Tauri (`buttersauce-hive` + `buttersauce-deck`) built on consumer GPUs by people paying their own electric bills:
- **Contained by default:** Every production subprocess routes through `crates/buttersauce-sandbox` (`bwrap` unprivileged userns/netns, binary allowlist, canonicalized `../` workspace boundary returning HTTP `400`, zero `shell=True`).
- **A real coder loop, not a chat box:** Bounded 18-step tool use with `glob_files`, `grep_content`, `list_dir`, `read_file_range`, `edit_file`, `write_file`, sandboxed `run_command`, `symbols_outline`, and `inspect_diagnostics`. GUI Python scripts get a Launch card. Attach `@Folder` or `@Errors` from the composer.
- **Fail-closed privacy:** `BUTTERSAUCE_LOCAL_ONLY=1` returns `403` on cloud discovery, remote MCP probes, external map tiles, and outbound research.
- **Zero-theater gate:** Every PR runs `verify-truth.sh` (`0` `#[allow(dead_code)]`, `0` `Command::new` outside sandbox, `clippy -D warnings`) or bounces. All failed attempts (`ok=0`), latencies, and tool calls hit SQLite (`Activity`).
- **Honest footprint (measured 2026-12-28):** `57.3 MB` isolated idle RSS on `buttersauce-hive`, `20.2 MB` slim `.deb` (hive + deck + ctl + camera + phone binaries; CUDA voice daemon omitted), `0` `cargo audit` vulnerabilities, Loom-verified lock-free state.
- **Live Screen Sight & Vision Firewall:** Continuous authenticated multipart MJPEG screen & webcam sight (`Vision` pane) with X11 + native Wayland (`grim` / `xdg-desktop-portal`) capture, sensitive-window auto-pause, and `frame_firewall.rs` enforced as the sole outbound vision HTTP client.
- **Optional CUDA Voice Biometrics + Anti-Spoofing:** Local `ECAPA-TDNN` speaker verification + CUDA `Whisper` ASR + `aasist.onnx` anti-spoofing engine (`BUTTERSAUCE_ANTISPOOF_REQUIRED=1` fail-closed) + single-use 2-word randomized spoken challenges for destructive actions.
- **Sandboxed `SKILL.md` + LAN Phone Relay:** Community `SKILL.md` imports require a declarative permission manifest (`network: none|loopback`, `timeout_secs`, strict root allowlists); native Rust `buttersauce-phone` (`:7856`) pairs your phone over LAN/HTTPS with one QR scan.

**Got an 8–12 GB GPU and zero patience for SaaS rug-pulls? Clone it, try to break it, grab a wrench.**

![Buttersauce Workbench with Live 1-Click Burn Test](docs/assets/burn-test-live.png)

## One-Command Isolated Start

```bash
# Runs doctor, builds core binaries, starts an isolated local-only hive, and verifies bwrap:
./scripts/dev-up.sh
```

Want the 5-minute tour of the codebase first? Read **[`docs/ARCHITECTURE_MAP.md`](docs/ARCHITECTURE_MAP.md)**.

## Honest Status (No Hype)

| Area | Status | Reality Check |
| --- | --- | --- |
| `bwrap` sandbox & `LOCAL_ONLY=1` | **Working** | Sole `Command::new` site in `crates/buttersauce-sandbox`; `../` escapes return `400`; cloud egress fails closed (`403`). Challenge `#7` requires host `bwrap >= 0.12.0` (`CVE-2026-87766`) |
| Native Rust + Tauri Linux desk | **Working** | `57.3 MB` isolated idle RSS (`buttersauce-hive`, 2026-12-28), `20.2 MB` slim `.deb`, `Graphite` / `Light` / `High Contrast` themes |
| Bounded agent loop & coder tools | **Working** | 18-step cap, promise/duplicate guards, `@Folder` / `@Errors`, GUI Launch cards, sandboxed `run_command` (`--unshare-net`) |
| Live Screen Sight & Vision Firewall | **Working** | X11 + native Wayland (`grim` / `xdg-desktop-portal`), authenticated MJPEG stream, `frame_firewall.rs` sole outbound client, sensitive-window auto-pause |
| Sandboxed `SKILL.md` manifests | **Working** | Import fails closed without `permissions`. `network: none` is the default tool path (`--unshare-net`). `network: loopback` is accepted and stored, but it is **not** a loopback-only jail: sandbox `allow_net=true` keeps the host network namespace, so host `127.0.0.1` services stay reachable. Hive API routes still require `BUTTERSAUCE_BUS_SECRET` |
| Local `Code Diff` | **Working** | Atomic worktree Apply/Reject with `409` conflict rollback |
| MCP `2026-07-28` + legacy fallback | **Working** | Settings probe and runtime tool calls try stateless `server/discover`, then `initialize` |
| Grounded research & nearby geo | **Working** | Short research queries require query-token coverage in the spoken answer and source titles; nearby lookup fails closed without a fresh GPS fix and keeps named POIs rather than street labels |
| LAN/HTTPS Phone Relay + QR | **Working** | `buttersauce-phone` ships in the slim `.deb` and proxies `/mobile` & `/location` on `:7856`. `BUTTERSAUCE_PROFILE=core\|full` gates workstation panes, not whether the phone binary is packaged |
| CUDA Voice + `aasist.onnx` + Challenge | **Optional** | Voice bundle: CUDA `ECAPA-TDNN` + `Whisper` + ONNX `AntiSpoofEngine` (`./scripts/fetch-aasist.sh`, SHA-256 `130e536266b7c537f9a13029e1612a9f392fd1cc827783683b6d1c062a3db5e1`; missing weight fail-closed) + 2-word spoken destructive challenge |
| `sqlite-vec` vector search | **Working** | Pinned to `v0.1.9` (`DELETE` chunk reclamation & `#274` regression tested); falls back to FTS5 if absent |
| BYOM, Key Vault & MCP | **Working** | Local Ollama / LM Studio / vLLM plus OpenAI, Anthropic (`anthropic-version: 2026-10-21`), Gemini, OpenRouter. API keys go to Linux Secret Service, with an explicit `0600` headless fallback. A separate phantom-token broker (`buttersauce-vault`) is still a private companion and is not a public download |
| 5-mode Autonomy | **Working** | `Standby`, `Observer`, `Ask-First` (default), `Interactive`, and `Proactive`, with TTL proposal cards. Orthogonal to `LOCAL_ONLY` |
| macOS / Windows native builds | **Not yet** | Linux-first (`bwrap` + WebKitGTK) |

## Two Open Community Challenges (Grab a Wrench)

1. **The 8 GB Club (`#3`):** [`docs/BENCHMARKS_V01.md`](docs/BENCHMARKS_V01.md) §5 records an 8 GB-class recipe on this 12 GB RTX 3060. An actual 8 GB laptop measurement is still open. Drop a benchmarked `models.toml` + `OLLAMA_KV_CACHE_TYPE=q8_0` recipe for your 6–12 GB GPU with real `tok/s` and tool-call pass rates.
2. **Break the Sauce (`#7`):** Try to escape `bwrap`, bypass `BUTTERSAUCE_LOCAL_ONLY=1`, trick `Ask-First`, or spoof `ECAPA-TDNN`. Run this challenge on **`bubblewrap >= 0.12.0`**. That release fixes `CVE-2026-87766` (setup-time symlink traversal via `/oldroot`). Stock Ubuntu 22.04 ships `0.6.1` and stock Ubuntu 24.04 ships `0.9.0`; both are below that floor. `buttersauce-ctl doctor` prints a loud `WARN` on `bwrap_version` when the host package is older. A report that only reproduces on `bwrap < 0.12.0` is an OS-package finding, not a Buttersauce `BS-001`. Every confirmed bypass on a patched host gets a numbered Hall-of-Fame entry (`BS-001`+) and a permanent regression test.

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

Buttersauce is built as a modular Linux workstation daemon. **New installs default to `BUTTERSAUCE_PROFILE=core`**, which shows the focused local workbench: **`Assistant`, `Missions`, `Code Diff`, `Activity`, `Memory`, `Research`, `Studio`, and `Vision`** (plus `Settings` and `Ctrl+K` command palette). **Vision in core is the live screen-sight pane** (X11 + native Wayland `grim` / `xdg-desktop-portal` capture, with sensitive-window auto-pause and `frame_firewall.rs` containment). The optional `buttersauce-camera` webcam daemon is a separate sidecar, not a requirement for screen sight.

Power users who want the extra workstation modules (**`Sky Hub`, `Geo Map`, `Life Ops`, `Lab Bench`**) can opt in anytime with `BUTTERSAUCE_PROFILE=full` or `[ui] profile = "full"` in `buttersauce.toml`.

## Scope Split

### Core v0.1 (Linux, verified at component + isolated `--release` runtime level)

| Component | Path | Role |
| --- | --- | --- |
| `buttersauce-hive` | `crates/buttersauce-hive` | Supervisor, ReAct/tool loop, Mission DAG engine, Key Vault, MCP manager, HTTP/SSE gateway, Unix blackboard host |
| `buttersauce-deck` | `deck/` (`deck/src`, `deck/src-tauri`) | Native Tauri 2 + WebKitGTK desktop workbench (`Graphite`, `Light`, `High Contrast`, pop-out windows) |
| `buttersauce-sandbox` | `crates/buttersauce-sandbox` | Allowlisted subprocess & Bubblewrap (`bwrap`) containment boundary (sole production `Command::new` site) |
| `buttersauce-blackboard` | `crates/buttersauce-blackboard` | Authenticated Unix-socket pub/sub, leases, and rolling per-minute budgets |
| `buttersauce-events` | `crates/buttersauce-events` | Versioned typed event and bus protocol schemas |
| `buttersauce-worldstate` | `crates/buttersauce-worldstate` | Lock-free zero-`unsafe` SeqLock snapshot state (Loom-checked under `--features loom`; 30-round Criterion study) |
| `buttersauce-omniscience` | `crates/buttersauce-omniscience` | SQLite WAL + FTS5 + optional `vec0` semantic graph and codebase twin |
| `buttersauce-ctl` | `crates/buttersauce-hive/src/bin/buttersauce-ctl.rs` | Operator CLI (`buttersauce-ctl doctor` environment diagnostics & daemon control) |

### Experimental / Opt-In Modules

- **`buttersauce-audio` (`crates/buttersauce-audio`):** Optional voice lane (Silero VAD, Whisper/Parakeet ASR, ECAPA-TDNN speaker ID, `aasist.onnx` anti-spoofing engine, Piper TTS) with `AutonomyGate` enforcement. Unit-tested offline (`35` tests); corpus eval (`silero_1a_corpus_eval`) requires an external WAV corpus; slim Core packages omit this CUDA daemon.
- **`buttersauce-camera` (`crates/buttersauce-camera`):** Optional webcam streamer daemon with heartbeat gating and exponential USB hot-replug backoff (auto-stopped when desktop session is off). Screen sight and the `Vision` pane stay available in `core`. The slim `.deb` includes the camera binary; live capture still depends on the host device and service.
- **`buttersauce-phone` (`crates/buttersauce-hive/src/bin/buttersauce-phone.rs`):** Native LAN/HTTPS relay on `:7856`. The slim `.deb` ships the binary (`docs/INSTALL_PROOF.md`). It is a separate optional daemon, not a `BUTTERSAUCE_PROFILE=full` compile flag. Default `install.sh` enables hive/deck (and audio/camera when those binaries exist); start phone yourself when you want the QR relay.
- **Auxiliary workstation integrations:** `home_twin`, `auto_obd`, `lab_bench`, `sky`, and `geo` stay behind `BUTTERSAUCE_PROFILE=full` and remain optional.

## Benchmarks & Verification

Full tier-split numbers (never mixing fast unit checks with local LLM inference times) live in **[`docs/BENCHMARKS_V01.md`](docs/BENCHMARKS_V01.md)** and **[`docs/EVAL_V1_MODULES.md`](docs/EVAL_V1_MODULES.md)**:

- **100-task automated module eval (`scripts/eval-modules-v1.mjs`, measured 2026-12-28):** `100 / 100 PASS` (`0 FAIL`, `0 TIMEOUT`, `0 SKIPPED`; `19/19` live local 3B/8B/VLM Ollama tasks on RTX 3060, p50 `1175 ms` / p95 `5359 ms`). The earlier `96 / 100` (`2026-12-26`) and discarded `87 / 100` runs stay documented in [`docs/EVAL_V1_MODULES.md`](docs/EVAL_V1_MODULES.md).
- **Concurrency:** `buttersauce-worldstate` Loom model clean + `383,589,530` reads / `60 s` / `0` torn reads.
- **Documentation map:** [`docs/INDEX.md`](docs/INDEX.md) · [`docs/ARCHITECTURE_MAP.md`](docs/ARCHITECTURE_MAP.md) · [`docs/BENCHMARKS_V01.md`](docs/BENCHMARKS_V01.md) · [`docs/EVAL_V1_MODULES.md`](docs/EVAL_V1_MODULES.md) · [`docs/INSTALL_PROOF.md`](docs/INSTALL_PROOF.md) · [`docs/UI_RUBRIC.md`](docs/UI_RUBRIC.md) · [`docs/GOOD_FIRST_ISSUES.md`](docs/GOOD_FIRST_ISSUES.md)

## Quickstart (Linux)

### 1. Five-minute environment check (`buttersauce-ctl doctor`) & `vec0.so` provenance

```bash
# Human-readable environment diagnostics (checks bwrap userns, bwrap >= 0.12.0, AppArmor, Ollama, config, vec0.so):
./target/release/buttersauce-ctl doctor

# Machine-readable JSON output:
./target/release/buttersauce-ctl doctor --json

# Verify optional vendor/vec0.so against pinned sqlite-vec v0.1.9 SHA-256:
./scripts/verify-vec0.sh
```

> **Note on `vendor/vec0.so`:** `vec0.so` is an optional `sqlite-vec` (`v0.1.9`, `x86_64-linux-gnu`) extension verified by `scripts/verify-vec0.sh` against SHA-256 `5923730861b86c707cca5602b5f91092f9e52a46706dbc6e269fd4bb9c4498e8`. If absent, `buttersauce-omniscience` degrades cleanly to SQLite FTS5 full-text search.

### 2. Build & offline verification floor

```bash
BUTTERSAUCE_VERIFY_OFFLINE=1 ./scripts/verify-truth.sh
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo clippy --manifest-path deck/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path deck/src-tauri/Cargo.toml
(cd deck && npm ci && npm run build && npm test)
```

### 3. Concurrency proofs (Loom)

```bash
cargo test -p buttersauce-worldstate --test loom --features loom
cargo test -p buttersauce-hive --test seqlock_loom --features loom
```

### 4. Release build & slim `.deb` packaging

```bash
cargo build --release --workspace --bins
cargo build --release --manifest-path deck/src-tauri/Cargo.toml

# Slim Core v0.1 package (default BUTTERSAUCE_INCLUDE_VOICE=0 -> 20.2 MB .deb measured 2026-12-28; omits the CUDA voice daemon):
BUTTERSAUCE_PACKAGE_SKIP_BUILD=1 BUTTERSAUCE_DIST_DIR=/tmp/buttersauce-pkg-test ./scripts/package-linux.sh

# Optional full bundle including local voice weights (Whisper/Piper/ECAPA/Silero):
BUTTERSAUCE_PACKAGE_SKIP_BUILD=1 BUTTERSAUCE_INCLUDE_VOICE=1 BUTTERSAUCE_DIST_DIR=/tmp/buttersauce-pkg-test ./scripts/package-linux.sh
```

### 5. Isolated local run (zero cloud keys, zero host mutation)

```bash
TMP_ROOT="$(mktemp -d /tmp/buttersauce-run-XXXXXX)"
mkdir -p "$TMP_ROOT/data" "$TMP_ROOT/run" "$TMP_ROOT/worktrees" "$TMP_ROOT/home"
printf '{"mcpServers":{}}\n' > "$TMP_ROOT/mcp.json"
cp packaging/buttersauce.toml "$TMP_ROOT/buttersauce.toml"
cp models.toml "$TMP_ROOT/models.toml"
BUS_SECRET="$(openssl rand -hex 32)"

HOME="$TMP_ROOT/home" \
BUTTERSAUCE_ROOT="$TMP_ROOT" \
BUTTERSAUCE_REPO="$TMP_ROOT" \
BUTTERSAUCE_DATA_DIR="$TMP_ROOT/data" \
BUTTERSAUCE_SEMANTIC_DB="$TMP_ROOT/data/buttersauce_semantic.db" \
BUTTERSAUCE_SOCK="$TMP_ROOT/run/buttersauce.sock" \
BUTTERSAUCE_SSE_BIND="127.0.0.1:17855" \
BUTTERSAUCE_BUS_SECRET="$BUS_SECRET" \
BUTTERSAUCE_MCP_CONFIG="$TMP_ROOT/mcp.json" \
BUTTERSAUCE_MODELS_TOML="$TMP_ROOT/models.toml" \
BUTTERSAUCE_CONFIG="$TMP_ROOT/buttersauce.toml" \
BUTTERSAUCE_WORKTREE_ROOT="$TMP_ROOT/worktrees" \
BUTTERSAUCE_LOCAL_ONLY=1 \
  ./target/release/buttersauce-hive
```

Point `buttersauce-deck` at the same isolated instance with `BUTTERSAUCE_HIVE_HTTP="http://127.0.0.1:17855"`, `BUTTERSAUCE_SOCK="$TMP_ROOT/run/buttersauce.sock"`, and the same `BUTTERSAUCE_BUS_SECRET="$BUS_SECRET"`.

### Known Upstream Dependency Disclosures

- **Root workspace (`Cargo.lock`):** `cargo audit` reports **`0` vulnerabilities** and `1` allowed warning (`RUSTSEC-2026-0706` on `git2@0.21.0` `DiffBinaryFile::data()`, which Buttersauce does not call); `cargo deny check` passes (`advisories ok, bans ok, licenses ok, sources ok`).
- **Desktop Tauri shell (`deck/src-tauri/Cargo.lock`):** `cargo audit` reports **`0` vulnerabilities** and `3` upstream Tauri transitive warnings (`RUSTSEC-2026-0371` `zbus_names@4.3.5`, `RUSTSEC-2026-0370` `zvariant@5.15.1`, `RUSTSEC-2026-0372` `zvariant_derive@5.15.1`). The lock now pins `glib@0.22.11`.
- **Host Bubblewrap:** Challenge `#7` and packaged security reviews use **`bubblewrap >= 0.12.0`**. `buttersauce-ctl doctor` warns when the host package is older.

## License & Security

Dual-licensed under **`MIT OR Apache-2.0`** — Copyright © 2026 Frederico Fernando Murino Nogueira. Nobody can relicense or close this out from under contributors.

See [`LICENSE-MIT`](LICENSE-MIT), [`LICENSE-APACHE`](LICENSE-APACHE), [`NOTICE`](NOTICE), [`CONTRIBUTING.md`](CONTRIBUTING.md), and [`SECURITY.md`](SECURITY.md).
