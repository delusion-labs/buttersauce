#!/usr/bin/env bash
# Modular optional Voice Bundle add-on packager for Buttersauce.
# Builds a standalone `buttersauce-voice_<ver>_amd64.deb` + tarball + VOICE_SHA256SUMS.txt
# containing ONLY `buttersauce-audio` (CUDA when nvcc is available, else CPU),
# `buttersauce-voice-activate`, and SHA-256-verified local voice weights, keeping the
# core 20.2 MB `buttersauce` .deb completely untouched.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="${BUTTERSAUCE_VERSION:-0.1.0}"
DIST="${BUTTERSAUCE_DIST_DIR:-$ROOT/dist}"
MODELS_DIR="${BUTTERSAUCE_MODELS_DIR:-$ROOT/models}"
mkdir -p "$DIST"

WORK_TMP="$(mktemp -d "${DIST}/.voice-pkg.XXXXXX")"
cleanup() {
  rm -rf "$WORK_TMP"
}
trap cleanup EXIT INT TERM

STAGE="$WORK_TMP/stage/buttersauce-voice"
DEB_STAGE="$WORK_TMP/deb_stage"

# 1. Verify all required voice weights in MODELS_DIR against pinned SHA-256 before staging
printf '==> Verifying voice model weights in %s against pinned SHA-256...\n' "$MODELS_DIR"
BUTTERSAUCE_MODELS_DIR="$MODELS_DIR" "$ROOT/scripts/fetch-voice-models.sh" --verify-only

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

# 3. Stage standalone voice add-on layout from the exact verified MODELS_DIR
mkdir -p "$STAGE/bin" "$STAGE/models/piper" "$STAGE/models/whisper" "$STAGE/packaging/systemd"

install -m 755 "$AUDIO_BIN" "$STAGE/bin/buttersauce-audio"
install -m 644 "$MODELS_DIR/silero_vad.onnx" "$STAGE/models/silero_vad.onnx"
install -m 644 "$MODELS_DIR/speaker_ecapa.onnx" "$STAGE/models/speaker_ecapa.onnx"
install -m 644 "$MODELS_DIR/aasist.onnx" "$STAGE/models/aasist.onnx"
install -m 644 "$MODELS_DIR"/piper/*.onnx "$STAGE/models/piper/"
install -m 644 "$MODELS_DIR"/piper/*.onnx.json "$STAGE/models/piper/"
install -m 644 "$MODELS_DIR"/whisper/*.bin "$STAGE/models/whisper/"
if [[ -f "$ROOT/packaging/systemd/buttersauce-audio.service" ]]; then
  install -m 644 "$ROOT/packaging/systemd/buttersauce-audio.service" "$STAGE/packaging/systemd/buttersauce-audio.service"
fi

# User-space activation helper so installing the system .deb into /opt/buttersauce cleanly
# populates ~/.local/share/buttersauce and enables buttersauce-audio.service for the invoking user.
cat >"$STAGE/bin/buttersauce-voice-activate" <<'ACTEOF'
#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC_DIR="${BUTTERSAUCE_VOICE_SRC:-$(cd "$SCRIPT_DIR/.." && pwd)}"
TARGET="${BUTTERSAUCE_INSTALL_DIR:-$HOME/.local/share/buttersauce}"
SYSTEMD_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"

mkdir -p "$TARGET/bin" "$TARGET/models/piper" "$TARGET/models/whisper" "$SYSTEMD_DIR"
install -m 755 "$SRC_DIR/bin/buttersauce-audio" "$TARGET/bin/buttersauce-audio"
install -m 644 "$SRC_DIR/models/silero_vad.onnx" "$TARGET/models/silero_vad.onnx"
install -m 644 "$SRC_DIR/models/speaker_ecapa.onnx" "$TARGET/models/speaker_ecapa.onnx"
install -m 644 "$SRC_DIR/models/aasist.onnx" "$TARGET/models/aasist.onnx"
cp -f "$SRC_DIR"/models/piper/* "$TARGET/models/piper/"
cp -f "$SRC_DIR"/models/whisper/*.bin "$TARGET/models/whisper/"
if [[ -f "$SRC_DIR/packaging/systemd/buttersauce-audio.service" ]]; then
  install -m 644 "$SRC_DIR/packaging/systemd/buttersauce-audio.service" "$SYSTEMD_DIR/buttersauce-audio.service"
  if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload || true
    systemctl --user enable --now buttersauce-audio.service || true
  fi
fi
printf 'Activated Buttersauce Voice Add-On in %s\n' "$TARGET"
ACTEOF
chmod 755 "$STAGE/bin/buttersauce-voice-activate"

# 4. Build archives into isolated temp files, then atomically publish artifacts + checksums
TARBALL_TMP="$WORK_TMP/buttersauce-voice-linux-x86_64.tar.gz"
TARBALL="$DIST/buttersauce-voice-linux-x86_64.tar.gz"
tar -C "$WORK_TMP/stage" -czf "$TARBALL_TMP" buttersauce-voice

DEB_TMP=""
DEB_OUT=""
if command -v dpkg-deb >/dev/null 2>&1; then
  mkdir -p "$DEB_STAGE/DEBIAN" "$DEB_STAGE/opt/buttersauce" "$DEB_STAGE/usr/local/bin"
  cp -a "$STAGE"/. "$DEB_STAGE/opt/buttersauce/"
  ln -sf /opt/buttersauce/bin/buttersauce-voice-activate "$DEB_STAGE/usr/local/bin/buttersauce-voice-activate"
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
 local model weights into /opt/buttersauce. Run `buttersauce-voice-activate`
 as your desktop user to wire ~/.local/share/buttersauce and systemd --user.
CTRLEOF
  chmod 755 "$DEB_STAGE" "$DEB_STAGE/DEBIAN" "$DEB_STAGE/opt" "$DEB_STAGE/opt/buttersauce" "$DEB_STAGE/usr/local/bin"
  chmod 644 "$DEB_STAGE/DEBIAN/control"
  chmod -R go-w "$DEB_STAGE"
  DEB_TMP="$WORK_TMP/buttersauce-voice_${VERSION}_amd64.deb"
  DEB_OUT="$DIST/buttersauce-voice_${VERSION}_amd64.deb"
  dpkg-deb --build --root-owner-group "$DEB_STAGE" "$DEB_TMP"
fi

SUMS_TMP="$WORK_TMP/VOICE_SHA256SUMS.txt"
(
  cd "$WORK_TMP"
  if [[ -n "$DEB_TMP" ]]; then
    sha256sum "$(basename "$DEB_TMP")" "$(basename "$TARBALL_TMP")" > VOICE_SHA256SUMS.txt
  else
    sha256sum "$(basename "$TARBALL_TMP")" > VOICE_SHA256SUMS.txt
  fi
)

# Publish atomically once every archive and digest has succeeded
mv -f "$TARBALL_TMP" "$TARBALL"
printf '==> Created %s\n' "$TARBALL"
if [[ -n "$DEB_TMP" ]]; then
  mv -f "$DEB_TMP" "$DEB_OUT"
  printf '==> Created %s\n' "$DEB_OUT"
fi
mv -f "$SUMS_TMP" "$DIST/VOICE_SHA256SUMS.txt"
cat "$DIST/VOICE_SHA256SUMS.txt"
ls -lh "$TARBALL" ${DEB_OUT:+"$DEB_OUT"}
