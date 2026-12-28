#!/usr/bin/env bash
set -euo pipefail

SRC_DIR="$(cd "$(dirname "$0")" && pwd)"
if [[ -f "$SRC_DIR/packaging/buttersauce.toml" && ! -d "$SRC_DIR/models" ]]; then
  SRC_DIR="$(cd "$SRC_DIR/.." && pwd)"
fi

TARGET="${BUTTERSAUCE_INSTALL_DIR:-$HOME/.local/share/buttersauce}"
CFG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/buttersauce"
SYSTEMD_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"

printf 'Installing BUTTERSAUCE into %s\n' "$TARGET"
mkdir -p "$TARGET/bin" "$TARGET/models/piper" "$TARGET/models/whisper" "$TARGET/vendor" "$TARGET/data" "$TARGET/run"
mkdir -p "$CFG_DIR" "$SYSTEMD_DIR" "$APP_DIR"

cp -f "$SRC_DIR"/bin/* "$TARGET/bin/"
chmod +x "$TARGET"/bin/*
# Voice weights are optional: slim Core packages omit them and must still install.
if [[ -f "$SRC_DIR/models/silero_vad.onnx" ]]; then
  cp -f "$SRC_DIR/models/silero_vad.onnx" "$TARGET/models/"
fi
if [[ -f "$SRC_DIR/models/speaker_ecapa.onnx" ]]; then
  cp -f "$SRC_DIR/models/speaker_ecapa.onnx" "$TARGET/models/"
fi
if [[ -f "$SRC_DIR/models/aasist.onnx" ]]; then
  cp -f "$SRC_DIR/models/aasist.onnx" "$TARGET/models/"
fi
if compgen -G "$SRC_DIR/models/piper/*" >/dev/null; then
  cp -f "$SRC_DIR"/models/piper/* "$TARGET/models/piper/"
fi
cp -f "$SRC_DIR"/models/whisper/*.bin "$TARGET/models/whisper/" 2>/dev/null || true
# sqlite-vec is optional: missing vec0.so falls back to FTS5.
if [[ -f "$SRC_DIR/vendor/vec0.so" ]]; then
  cp -f "$SRC_DIR/vendor/vec0.so" "$TARGET/vendor/"
fi
cp -f "$SRC_DIR/models.toml" "$TARGET/models.toml"

if [[ ! -f "$TARGET/buttersauce.toml" ]]; then
  cp -f "$SRC_DIR/buttersauce.toml" "$TARGET/buttersauce.toml"
fi

if [[ ! -f "$CFG_DIR/env" ]]; then
  cat >"$CFG_DIR/env" <<'ENVEOF'
# BUTTERSAUCE user environment (0600) — managed by Setup Wizard or manually.
# Default to 100% local mode via Ollama without cloud APIs (set to 0 to allow configured cloud providers).
BUTTERSAUCE_LOCAL_ONLY=1
ENVEOF
  chmod 600 "$CFG_DIR/env"
fi

for unit in buttersauce-hive.service buttersauce-audio.service buttersauce-camera.service buttersauce-deck.service; do
  if [[ -f "$SRC_DIR/packaging/systemd/$unit" ]]; then
    cp -f "$SRC_DIR/packaging/systemd/$unit" "$SYSTEMD_DIR/$unit"
  elif [[ -f "$SRC_DIR/systemd/$unit" ]]; then
    cp -f "$SRC_DIR/systemd/$unit" "$SYSTEMD_DIR/$unit"
  fi
done

if [[ -f "$SRC_DIR/packaging/buttersauce.desktop" ]]; then
  sed "s|%h|$HOME|g" "$SRC_DIR/packaging/buttersauce.desktop" >"$APP_DIR/buttersauce.desktop"
elif [[ -f "$SRC_DIR/buttersauce.desktop" ]]; then
  sed "s|%h|$HOME|g" "$SRC_DIR/buttersauce.desktop" >"$APP_DIR/buttersauce.desktop"
fi

if command -v systemctl >/dev/null 2>&1; then
  systemctl --user daemon-reload || true
  units=(buttersauce-hive.service buttersauce-deck.service)
  if [[ -x "$TARGET/bin/buttersauce-audio" ]]; then
    units+=(buttersauce-audio.service)
  fi
  if [[ -x "$TARGET/bin/buttersauce-camera" ]]; then
    units+=(buttersauce-camera.service)
  fi
  systemctl --user enable "${units[@]}" || true
  systemctl --user restart "${units[@]}" || true
fi

if command -v ollama >/dev/null 2>&1; then
  printf 'Ollama detected. Recommended local models: qwen2.5:14b, hermes3:latest, qwen2.5vl:3b, nomic-embed-text\n'
else
  printf 'Note: install Ollama (https://ollama.com) for offline sovereign inference.\n'
fi

if [[ -x "$TARGET/bin/buttersauce-audio" ]]; then
  printf 'BUTTERSAUCE installation complete. Open the BUTTERSAUCE HUD and click SETUP to enroll your voice and profile.\n'
else
  printf 'BUTTERSAUCE installation complete. Open the BUTTERSAUCE HUD. Voice is optional and was not included in this slim Core package.\n'
fi

