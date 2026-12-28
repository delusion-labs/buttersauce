#!/usr/bin/env bash
# YuNet SHA-256: 8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4
# SFace SHA-256: 0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79
# Provision local YuNet detector + SFace recognizer weights for BUTTERSAUCE Vision identity.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="$ROOT/models/face"
mkdir -p "$DEST"

fetch() {
  local url="$1"
  local out="$2"
  local sha="$3"
  if [[ -f "$out" ]] && echo "$sha  $out" | sha256sum -c --status; then
    echo "OK already present: $out"
    return 0
  fi
  curl -fsSL -o "$out.tmp" "$url"
  echo "$sha  $out.tmp" | sha256sum -c --status
  mv -f "$out.tmp" "$out"
  echo "OK fetched: $out"
}

fetch \
  "https://github.com/opencv/opencv_zoo/raw/main/models/face_detection_yunet/face_detection_yunet_2023mar.onnx" \
  "$DEST/face_detection_yunet_2023mar.onnx" \
  "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4"

fetch \
  "https://github.com/opencv/opencv_zoo/raw/main/models/face_recognition_sface/face_recognition_sface_2021dec.onnx" \
  "$DEST/face_recognition_sface_2021dec.onnx" \
  "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79"
