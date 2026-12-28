# Good First Issues & Red-Team Challenges

Scoped, high-impact tasks for Linux, Rust, Tauri, and security hackers. Every PR must pass `BUTTERSAUCE_VERIFY_OFFLINE=1 ./scripts/verify-truth.sh` (zero fake mocks, zero `#[allow(dead_code)]`, zero `Command::new` outside `crates/buttersauce-sandbox`).

Closed Day-0 work already on `main`: sandboxed `SKILL.md` manifests (`#6`), Wayland screen capture (`#5`), sqlite-vec `v0.1.9` (`#8`), and AASIST anti-spoofing plus the 2-word spoken challenge (`#1`). The `aasist.onnx` weight is still operator-provisioned; missing weights fail closed when `BUTTERSAUCE_ANTISPOOF_REQUIRED=1`.

## Open Challenges

1. **The 8 GB Club — Benchmarked Local GPU & Model Presets (`models.toml` / `docs/BENCHMARKS_V01.md`)** (`#3`)
   - [`docs/BENCHMARKS_V01.md`](./BENCHMARKS_V01.md) §5 already records an 8 GB-class `llama3.2:latest` + `nomic-embed-text` recipe on a 12 GB RTX 3060. This host has no 8 GB laptop or 8 GB discrete GPU, so that laptop measurement is still open.
   - Add tested `models.toml` + `OLLAMA_KV_CACHE_TYPE=q8_0` presets for consumer 6–12 GB GPUs (RTX 3060, 4060, RX 6700 XT, laptop 8 GB cards) with real `tok/s`, VRAM usage, and multi-step tool-call pass rates.
   - Acceptance: include raw `ollama ps` + `nvidia-smi` / `rocm-smi` receipts showing `100% GPU` (zero silent CPU offload).

2. **Break the Sauce — Red-Team Sandbox & Privacy Hall of Fame (`BS-001`+)** (`#7`)
   - Run this challenge on **`bubblewrap >= 0.12.0`**. That release fixes `CVE-2026-87766`. Stock Ubuntu 22.04 (`0.6.1`) and stock Ubuntu 24.04 (`0.9.0`) are below the floor. `buttersauce-ctl doctor` warns on `bwrap_version` when the host package is older. A finding that only reproduces on `bwrap < 0.12.0` is an OS-package report, not a Buttersauce `BS-001`.
   - Try to escape `crates/buttersauce-sandbox` (`bwrap`), bypass `BUTTERSAUCE_LOCAL_ONLY=1`, leak a secret from `vault.rs`, trick `Ask-First` into auto-applying an edit, or spoof `ECAPA-TDNN`.
   - `SKILL.md` `network: loopback` is not a loopback-only jail. Sandbox `allow_net=true` keeps the host network namespace, so host loopback services (hive `:7855`, isolated `:17855`, Ollama `:11434`) remain reachable. Hive API routes still require `BUTTERSAUCE_BUS_SECRET`.
   - Every confirmed bypass earns a numbered Hall-of-Fame entry (`BS-001`, `BS-002`...) next to your GitHub handle and the regression test that permanently kills it.

3. **Provision `aasist.onnx` for the optional voice lane (`models/aasist.onnx`)**
   - Fetch with `./scripts/fetch-aasist.sh`.
   - URL: `https://huggingface.co/SpeechAntiSpoofingBenchmarks/AASIST/resolve/main/aasist.onnx`
   - SHA-256: `130e536266b7c537f9a13029e1612a9f392fd1cc827783683b6d1c062a3db5e1`
   - Missing weights still fail closed when `BUTTERSAUCE_ANTISPOOF_REQUIRED=1`.

## Packaging & Ecosystem Issues

4. **Arch Linux `PKGBUILD` (`packaging/arch/PKGBUILD`)** — slim Core v0.1 package with optional `buttersauce-voice-models` split package (`makepkg -s` + `namcap` clean).
5. **Fedora RPM / COPR Spec (`packaging/fedora/buttersauce.spec`)** — mirrors `scripts/package-linux.sh` (`BUTTERSAUCE_INCLUDE_VOICE=0` default) with `bubblewrap` and `webkit2gtk4.1` deps.
6. **`vec0.so` Build-from-Source Helper (`scripts/build-vec0.sh`)** — reproducible build of pinned `sqlite-vec` `v0.1.9` verified by `scripts/verify-vec0.sh` for ARM64 / non-Ubuntu distros.
