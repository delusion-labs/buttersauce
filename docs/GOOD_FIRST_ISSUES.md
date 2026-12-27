# Good First Issues & Red-Team Challenges

Scoped, high-impact tasks for Linux, Rust, Tauri, and security hackers. Every PR must pass `BUTTERSAUCE_VERIFY_OFFLINE=1 ./scripts/verify-truth.sh` (zero fake mocks, zero `#[allow(dead_code)]`, zero `Command::new` outside `crates/buttersauce-sandbox`).

## Priority Day-0 Issues

1. **Voice Anti-Spoofing (`aasist.onnx`) + Destructive-Action Spoken Challenge (`crates/buttersauce-audio/src/speaker.rs`)**
   - `v0.1` verifies speaker identity with CUDA `ECAPA-TDNN`, which alone does not defeat recorded replays or modern voice clones.
   - Integrate `aasist.onnx` (~1.62 MB) alongside `speaker_ecapa.onnx` in `buttersauce-audio` and require a 2-word randomized spoken challenge for destructive actions.
   - Acceptance: offline unit test distinguishing clean speech vs. synthetic/replayed fixture + real latency benchmark on CPU/GPU.

2. **The 8 GB Club — Benchmarked Local GPU & Model Presets (`models.toml` / `docs/BENCHMARKS_V01.md`)**
   - Add tested `models.toml` + `OLLAMA_KV_CACHE_TYPE=q8_0` presets for consumer 6–12 GB GPUs (RTX 3060, 4060, RX 6700 XT, laptop 8 GB cards) with real `tok/s`, VRAM usage, and multi-step tool-call pass rates.
   - Acceptance: include raw `ollama ps` + `nvidia-smi` / `rocm-smi` receipts showing `100% GPU` (zero silent CPU offload).

3. **Wayland Native Screen Capture Backend (`crates/buttersauce-hive/src/screen_source.rs`)**
   - Add an `xdg-desktop-portal` / PipeWire screenshot capture backend alongside the existing X11 path so `Vision` works natively on GNOME Wayland, KDE Plasma, Hyprland, and Sway.
   - Acceptance: runtime compositor detection without breaking headless Xvfb tests.

4. **Sandboxed `SKILL.md` Importer with Mandatory `bwrap` Permission Manifest (`crates/buttersauce-hive/src/skills.rs`)**
   - Support importing community `SKILL.md` skills while requiring a declarative permission header (allowed read/write roots, `network: none | loopback`, timeout) enforced by `crates/buttersauce-sandbox`.
   - Acceptance: skill without manifest fails closed; skill attempting to read `~/.ssh` or open outbound sockets is blocked inside `bwrap`.

5. **Break the Sauce — Red-Team Sandbox & Privacy Hall of Fame (`BS-001`+)**
   - Try to escape `crates/buttersauce-sandbox` (`bwrap`), bypass `BUTTERSAUCE_LOCAL_ONLY=1`, leak a secret from `vault.rs`, trick `Ask-First` into auto-applying an edit, or spoof `ECAPA-TDNN`.
   - Every confirmed bypass earns a numbered Hall-of-Fame entry (`BS-001`, `BS-002`...) next to your GitHub handle and the regression test that permanently kills it.

6. **Bump Pinned `sqlite-vec` (`v0.1.6` → `v0.1.9`) for `DELETE` Chunk Reclamation & `#274` Fix (`scripts/verify-vec0.sh`)**
   - Update `vendor/vec0.so` provenance check in `scripts/verify-vec0.sh`, re-pin SHA-256 against the official upstream `v0.1.9` release assets, and add a `DELETE` regression test in `crates/buttersauce-omniscience` covering metadata text columns `> 12` chars.

## Packaging & Ecosystem Issues

7. **Arch Linux `PKGBUILD` (`packaging/arch/PKGBUILD`)** — slim Core v0.1 package with optional `buttersauce-voice-models` split package (`makepkg -s` + `namcap` clean).
8. **Fedora RPM / COPR Spec (`packaging/fedora/buttersauce.spec`)** — mirrors `scripts/package-linux.sh` (`BUTTERSAUCE_INCLUDE_VOICE=0` default) with `bubblewrap` and `webkit2gtk4.1` deps.
9. **`vec0.so` Build-from-Source Helper (`scripts/build-vec0.sh`)** — reproducible build of pinned `sqlite-vec` verified by `scripts/verify-vec0.sh` for ARM64 / non-Ubuntu distros.
