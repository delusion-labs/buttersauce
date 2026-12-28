# Buttersauce Optional Voice Bundle (`buttersauce-voice`)

The core slim `.deb` (`20.2 MB`) intentionally omits the ~873 MB local voice stack so coding-first users get a tiny install. Users who want hands-free voice biometrics, anti-spoofing, local Whisper ASR, and local Piper TTS can install the modular **Voice Bundle** on top of core.

## What Is Included

| Component | Path | Pinned SHA-256 | Role |
| --- | --- | --- | --- |
| `buttersauce-audio` | `bin/buttersauce-audio` | built from source (CUDA 12.x if `nvcc` present, else CPU) | PipeWire PCM floor, Silero VAD, Whisper ASR, ECAPA-TDNN, AASIST, Piper TTS, `AutonomyGate` |
| Silero VAD v5.1.2 | `models/silero_vad.onnx` | `1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3` | Low-latency speech endpointing |
| ECAPA-TDNN 512 | `models/speaker_ecapa.onnx` | `77db011106e63942d0e90a3d67c93438650e9be65b44a75f8730f4477e547394` | Local cosine speaker verification |
| AASIST Anti-Spoof | `models/aasist.onnx` | `130e536266b7c537f9a13029e1612a9f392fd1cc827783683b6d1c062a3db5e1` | Replay / TTS voice-spoofing defense (`BUTTERSAUCE_ANTISPOOF_REQUIRED=1` fails closed) |
| Piper TTS (`en_GB`) | `models/piper/en_GB-alan-medium.onnx` (+ `.json`) | `0a309668932205e762801f1efc2736cd4b0120329622adf62be09e56339d3330` | Offline local speech synthesis |
| Whisper `large-v3-turbo-q5_0` | `models/whisper/ggml-large-v3-turbo-q5_0.bin` | `394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2` | Local ASR (`BUTTERSAUCE_WHISPER_LANG=en` lock + hallucination filter) |

## Quick Install & Verification

```bash
# 1. Fetch & SHA-256 verify all voice model weights (fails closed on any digest mismatch):
./scripts/fetch-voice-models.sh

# 2. Build the audio daemon (CUDA if nvcc is installed, otherwise CPU):
cargo build --release -p buttersauce-audio --features cuda   # NVIDIA CUDA
# or: cargo build --release -p buttersauce-audio             # CPU-only

# 3. Verify the full voice stack (binary, CUDA linkage, all 6 SHA-256 weights, PipeWire mic, voiceprints):
./target/release/buttersauce-ctl voice-doctor

# 4. Optional: build the standalone modular Debian add-on package (`buttersauce-voice_0.1.0_amd64.deb`):
./scripts/package-voice-addon.sh
```

## Operational Hardening Notes

- **Physical mic selection:** `buttersauce-audio` refuses `.monitor` loopback sinks and automatically picks an active physical mic. Override explicitly with `BUTTERSAUCE_AUDIO_DEVICE=<pipewire-source-name>`.
- **Fail-closed anti-spoofing:** Set `BUTTERSAUCE_ANTISPOOF_REQUIRED=1` to refuse voice commands whenever `models/aasist.onnx` is missing or flags spoofed audio.
- **2-word spoken destructive challenge:** Destructive actions require speaking a single-use 2-word randomized challenge (`60 s` TTL, replay blocked).
- **Autonomy enforcement:** `buttersauce-audio` enforces `Standby`, `Observer`, `Ask-First`, `Interactive`, and `Proactive` via `data/autonomy_state.json`, failing safe to `Standby` if Hive's heartbeat goes stale.
