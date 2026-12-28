#!/usr/bin/env bash
# Provision the optional AASIST anti-spoof ONNX weight for the voice lane.
# Missing weights fail closed when BUTTERSAUCE_ANTISPOOF_REQUIRED=1.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="$ROOT/models/aasist.onnx"
URL="https://huggingface.co/SpeechAntiSpoofingBenchmarks/AASIST/resolve/main/aasist.onnx"
SHA="130e536266b7c537f9a13029e1612a9f392fd1cc827783683b6d1c062a3db5e1"

mkdir -p "$ROOT/models"
if [[ -f "$DEST" ]] && echo "$SHA  $DEST" | sha256sum -c --status; then
  echo "OK already present: $DEST"
  exit 0
fi
curl -fsSL -o "$DEST.tmp" "$URL"
echo "$SHA  $DEST.tmp" | sha256sum -c --status
mv -f "$DEST.tmp" "$DEST"
echo "OK fetched: $DEST"
echo "SHA-256: $SHA"
echo "Source: $URL"
