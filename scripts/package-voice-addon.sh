#!/usr/bin/env bash
# Modular optional Voice Bundle add-on packager for Buttersauce.
# Builds a standalone `buttersauce-voice_<ver>_amd64.deb` + tarball + VOICE_SHA256SUMS.txt
# containing ONLY `buttersauce-audio` (CUDA when nvcc is available, else CPU) and SHA-256-verified
# local voice weights, keeping the core 20.2 MB `buttersauce` .deb completely untouched.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="${BUTTERSAUCE_VERSION:-0.1.0}"
DIST="${BUTTERSAUCE_DIST_DIR:-$ROOT/dist}"
STAGE="$DIST/stage_voice/buttersauce-voice"
DEB_STAGE="$DIST/deb_stage_voice"

# 1. Verify all required voice weights against pinned SHA-256 before staging
printf '==> Verifying voice model weights against pinned SHA-256...\n'
"$ROOT/scripts/fetch-voice-models.sh" --verify-only

# 2. Build buttersauce-audio release binary unless skipped
if [[ "${BUTTERSAUCE_PACKAGE_SKIP_BUILD:-0}" != "1" ]]; then
  if command -v nvcc >/dev/null 2>&1; then
    printf '==> Building buttersauce-audio (--release --features cuda)...\n'
    cargo build --release -p buttersauce-audio --features cuda
  else
    printf '==> Building buttersauce-audio (--release, CPU)...\n'
    cargo build --release -p buttersauce-audio
  fi
fi

AUDIO_BIN="$ROOT/target/release/buttersauce-audio"
if [[ ! -x "$AUDIO_BIN" ]]; then
  printf 'ERROR: missing release binary: %s\n' "$AUDIO_BIN" >&2
  exit 1
fi

# 3. Stage standalone voice add-on layout (merges cleanly into /opt/buttersauce/)
rm -rf "$STAGE" "$DEB_STAGE"
mkdir -p "$STAGE/bin" "$STAGE/models/piper" "$STAGE/models/whisper" "$STAGE/packaging/systemd"

install -m 755 "$AUDIO_BIN" "$STAGE/bin/buttersauce-audio"
install -m 644 "$ROOT/models/silero_vad.onnx" "$STAGE/models/silero_vad.onnx"
install -m 644 "$ROOT/models/speaker_ecapa.onnx" "$STAGE/models/speaker_ecapa.onnx"
install -m 644 "$ROOT/models/aasist.onnx" "$STAGE/models/aasist.onnx"
install -m 644 "$ROOT"/models/piper/*.onnx "$STAGE/models/piper/"
install -m 644 "$ROOT"/models/piper/*.onnx.json "$STAGE/models/piper/"
install -m 644 "$ROOT"/models/whisper/*.bin "$STAGE/models/whisper/"
if [[ -f "$ROOT/packaging/systemd/buttersauce-audio.service" ]]; then
  install -m 644 "$ROOT/packaging/systemd/buttersauce-audio.service" "$STAGE/packaging/systemd/buttersauce-audio.service"
fi

mkdir -p "$DIST"
TARBALL="$DIST/buttersauce-voice-linux-x86_64.tar.gz"
tar -C "$DIST/stage_voice" -czf "$TARBALL" buttersauce-voice
printf '==> Created %s\n' "$TARBALL"

DEB_OUT=""
if command -v dpkg-deb >/dev/null 2>&1; then
  mkdir -p "$DEB_STAGE/DEBIAN" "$DEB_STAGE/opt/buttersauce"
  cp -a "$STAGE"/. "$DEB_STAGE/opt/buttersauce/"
  cat >"$DEB_STAGE/DEBIAN/control" <<CTRLEOF
Package: buttersauce-voice
Version: $VERSION
Section: sound
Priority: optional
Architecture: amd64
Depends: buttersauce (>= $VERSION), libasound2 | libasound2t64
Recommends: pipewire, pipewire-pulse
Maintainer: BUTTERSAUCE Project <noreply@example.invalid>
Description: Optional local voice daemon and weights for Buttersauce
 Installs buttersauce-audio (Silero VAD, Whisper ASR, ECAPA-TDNN speaker
 verification, AASIST anti-spoofing, and Piper TTS) plus SHA-256-verified
 local model weights into /opt/buttersauce.
CTRLEOF
  chmod 755 "$DEB_STAGE" "$DEB_STAGE/DEBIAN" "$DEB_STAGE/opt" "$DEB_STAGE/opt/buttersauce"
  chmod 644 "$DEB_STAGE/DEBIAN/control"
  chmod -R go-w "$DEB_STAGE"
  DEB_OUT="$DIST/buttersauce-voice_${VERSION}_amd64.deb"
  dpkg-deb --build --root-owner-group "$DEB_STAGE" "$DEB_OUT"
  printf '==> Created %s\n' "$DEB_OUT"
fi

(
  cd "$DIST"
  if [[ -n "$DEB_OUT" ]]; then
    sha256sum "$(basename "$DEB_OUT")" "$(basename "$TARBALL")" > VOICE_SHA256SUMS.txt
  else
    sha256sum "$(basename "$TARBALL")" > VOICE_SHA256SUMS.txt
  fi
  cat VOICE_SHA256SUMS.txt
)

rm -rf "$DIST/stage_voice" "$DEB_STAGE"
ls -lh "$TARBALL" ${DEB_OUT:+"$DEB_OUT"}
