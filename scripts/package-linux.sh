#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

VERSION="${BUTTERSAUCE_VERSION:-0.1.0}"
DIST="${BUTTERSAUCE_DIST_DIR:-$ROOT/dist}"
INCLUDE_VOICE="${BUTTERSAUCE_INCLUDE_VOICE:-0}"
STAGE="$DIST/stage/buttersauce"
DEB_STAGE="$DIST/deb_stage"

if [[ "${BUTTERSAUCE_PACKAGE_SKIP_BUILD:-0}" != "1" ]]; then
  printf '==> Building HUD frontend...\n'
  npm --prefix "$ROOT/deck" run build
  printf '==> Building release Rust services & Tauri desktop HUD...\n'
  cargo build --release -p buttersauce-hive -p buttersauce-camera
  if [[ "$INCLUDE_VOICE" == "1" ]]; then
    if command -v nvcc >/dev/null 2>&1; then
      cargo build --release -p buttersauce-audio --features cuda
    else
      cargo build --release -p buttersauce-audio
    fi
  fi
  cargo build --release --manifest-path "$ROOT/deck/src-tauri/Cargo.toml"
fi

REQUIRED_BINS=(
  "$ROOT/target/release/buttersauce-hive"
  "$ROOT/target/release/buttersauce-ctl"
  "$ROOT/target/release/buttersauce-camera"
  "$ROOT/deck/src-tauri/target/release/buttersauce-deck"
)
if [[ "$INCLUDE_VOICE" == "1" ]]; then
  REQUIRED_BINS+=("$ROOT/target/release/buttersauce-audio")
fi
for bin in "${REQUIRED_BINS[@]}"; do
  if [[ ! -x "$bin" ]]; then
    printf 'ERROR: missing release binary: %s\n' "$bin" >&2
    exit 1
  fi
done

printf '==> Staging portable bundle in %s...\n' "$STAGE"
rm -rf "$STAGE" "$DEB_STAGE"
mkdir -p "$STAGE/bin" "$STAGE/models/piper" "$STAGE/models/whisper" "$STAGE/vendor" "$STAGE/packaging/systemd" "$STAGE/data" "$STAGE/run"

install -m 755 "$ROOT/target/release/buttersauce-hive" "$STAGE/bin/buttersauce-hive"
install -m 755 "$ROOT/target/release/buttersauce-ctl" "$STAGE/bin/buttersauce-ctl"
install -m 755 "$ROOT/target/release/buttersauce-camera" "$STAGE/bin/buttersauce-camera"
install -m 755 "$ROOT/deck/src-tauri/target/release/buttersauce-deck" "$STAGE/bin/buttersauce-deck"
if [[ -x "$ROOT/target/release/buttersauce-phone" ]]; then
  install -m 755 "$ROOT/target/release/buttersauce-phone" "$STAGE/bin/buttersauce-phone"
fi
install -m 755 "$ROOT/bin/buttersauce-piper" "$STAGE/bin/buttersauce-piper"
install -m 755 "$ROOT/bin/buttersauce-smartctl" "$STAGE/bin/buttersauce-smartctl"
install -m 755 "$ROOT/bin/buttersauce-mqtt-up.sh" "$STAGE/bin/buttersauce-mqtt-up.sh"
install -m 755 "$ROOT/bin/buttersauce-pw-loopback.sh" "$STAGE/bin/buttersauce-pw-loopback.sh"

if [[ "$INCLUDE_VOICE" == "1" ]]; then
  printf '==> Including optional voice daemon + model weights (BUTTERSAUCE_INCLUDE_VOICE=1)...\n'
  install -m 755 "$ROOT/target/release/buttersauce-audio" "$STAGE/bin/buttersauce-audio"
  install -m 644 "$ROOT/models/silero_vad.onnx" "$STAGE/models/silero_vad.onnx"
  install -m 644 "$ROOT/models/speaker_ecapa.onnx" "$STAGE/models/speaker_ecapa.onnx"
  if [[ ! -f "$ROOT/models/aasist.onnx" ]]; then
    printf 'ERROR: missing required anti-spoof model %s/models/aasist.onnx (run ./scripts/fetch-voice-models.sh)\n' "$ROOT" >&2
    exit 1
  fi
  install -m 644 "$ROOT/models/aasist.onnx" "$STAGE/models/aasist.onnx"
  install -m 644 "$ROOT"/models/piper/*.onnx "$STAGE/models/piper/"
  install -m 644 "$ROOT"/models/piper/*.onnx.json "$STAGE/models/piper/"
  if ls "$ROOT"/models/whisper/*.bin >/dev/null 2>&1; then
    install -m 644 "$ROOT"/models/whisper/*.bin "$STAGE/models/whisper/"
  fi
else
  printf '==> Slim Core v0.1 bundle (BUTTERSAUCE_INCLUDE_VOICE=0; use ./scripts/package-voice-addon.sh for the modular voice add-on)\n'
fi
install -m 755 "$ROOT/vendor/vec0.so" "$STAGE/vendor/vec0.so"

install -m 644 "$ROOT/packaging/buttersauce.toml" "$STAGE/buttersauce.toml"
if [[ -f "$ROOT/packaging/models.toml" ]]; then
  install -m 644 "$ROOT/packaging/models.toml" "$STAGE/models.toml"
else
  install -m 644 "$ROOT/models.toml" "$STAGE/models.toml"
fi
install -m 644 "$ROOT/packaging/buttersauce.desktop" "$STAGE/packaging/buttersauce.desktop"
install -m 644 "$ROOT"/packaging/systemd/*.service "$STAGE/packaging/systemd/"
install -m 755 "$ROOT/packaging/install.sh" "$STAGE/install.sh"
install -m 755 "$ROOT/packaging/install.sh" "$STAGE/packaging/install.sh"

# Enforce release-surface isolation: never ship non-runtime bench/eval/gauntlet artifacts.
for forbidden in \
  "$STAGE/bin/buttersauce-memory-pilot" \
  "$STAGE/bin/buttersauce-gauntlet" \
  "$STAGE/bin/reliability-eval" \
  "$STAGE/eval"; do
  if [[ -e "$forbidden" ]]; then
    printf 'ERROR: forbidden non-runtime artifact staged: %s\n' "$forbidden" >&2
    exit 1
  fi
done

if [[ "$INCLUDE_VOICE" == "1" ]]; then
  TARBALL="$DIST/buttersauce-linux-x86_64-voice.tar.gz"
else
  TARBALL="$DIST/buttersauce-linux-x86_64.tar.gz"
fi
tar -C "$DIST/stage" -czf "$TARBALL" buttersauce
printf '==> Created %s\n' "$TARBALL"

if command -v dpkg-deb >/dev/null 2>&1; then
  mkdir -p "$DEB_STAGE/DEBIAN" "$DEB_STAGE/opt/buttersauce" "$DEB_STAGE/usr/local/bin" "$DEB_STAGE/usr/share/applications"
  cp -a "$STAGE"/. "$DEB_STAGE/opt/buttersauce/"
  cat >"$DEB_STAGE/DEBIAN/control" <<CTRLEOF
Package: buttersauce
Version: $VERSION
Section: utils
Priority: optional
Architecture: amd64
Depends: bubblewrap, util-linux, libdbus-1-3, ca-certificates
Recommends: libwebkit2gtk-4.1-0, libgtk-3-0
Maintainer: BUTTERSAUCE Project <noreply@example.invalid>
Description: Local-first Linux desktop agent with sandboxed tools
 Rust + Tauri workbench, Bubblewrap containment, local/BYOM routing,
 and optional voice/camera daemons.
CTRLEOF
  cat >"$DEB_STAGE/usr/local/bin/buttersauce" <<'LAUNCHEOF'
#!/usr/bin/env bash
set -euo pipefail
USER_ROOT="${XDG_DATA_HOME:-$HOME/.local/share}/buttersauce"
if [[ ! -x "$USER_ROOT/bin/buttersauce-deck" ]]; then
  /opt/buttersauce/install.sh
fi
export BUTTERSAUCE_ROOT="$USER_ROOT"
exec "$USER_ROOT/bin/buttersauce-deck" "$@"
LAUNCHEOF
  chmod 755 "$DEB_STAGE/usr/local/bin/buttersauce"
  cat >"$DEB_STAGE/usr/share/applications/buttersauce.desktop" <<'DESKEOF'
[Desktop Entry]
Type=Application
Name=BUTTERSAUCE
Comment=Sovereign Local AI Entity & Glass HUD
Exec=/usr/local/bin/buttersauce
Terminal=false
Categories=Utility;Development;
StartupNotify=true
DESKEOF
  chmod 755 "$DEB_STAGE" "$DEB_STAGE/DEBIAN" "$DEB_STAGE/opt" "$DEB_STAGE/opt/buttersauce" \
    "$DEB_STAGE/usr" "$DEB_STAGE/usr/local" "$DEB_STAGE/usr/local/bin" \
    "$DEB_STAGE/usr/share" "$DEB_STAGE/usr/share/applications"
  chmod 644 "$DEB_STAGE/DEBIAN/control" "$DEB_STAGE/usr/share/applications/buttersauce.desktop"
  chmod -R go-w "$DEB_STAGE"
  if [[ "$INCLUDE_VOICE" == "1" ]]; then
    DEB_OUT="$DIST/buttersauce-full-voice_${VERSION}_amd64.deb"
  else
    DEB_OUT="$DIST/buttersauce_${VERSION}_amd64.deb"
  fi
  dpkg-deb --build --root-owner-group "$DEB_STAGE" "$DEB_OUT"
  printf '==> Created %s\n' "$DEB_OUT"
fi

rm -rf "$DIST/stage" "$DEB_STAGE"
ls -lh "$DIST"

