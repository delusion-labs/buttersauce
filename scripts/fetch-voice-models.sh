#!/usr/bin/env bash
# SHA-256-verified weight provisioner for the optional Buttersauce Voice Bundle.
# Downloads and verifies Silero VAD, ECAPA-TDNN speaker verification, AASIST anti-spoofing,
# Piper en_GB TTS, and Whisper large-v3-turbo (q5_0). Fails closed on any checksum mismatch.
#
# Usage:
#   ./scripts/fetch-voice-models.sh               # fetch & verify core English voice bundle
#   ./scripts/fetch-voice-models.sh --verify-only # offline SHA-256 audit of existing models/
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MODELS_DIR="${BUTTERSAUCE_MODELS_DIR:-$ROOT/models}"
VERIFY_ONLY=0
if [[ "${1:-}" == "--verify-only" ]]; then
  VERIFY_ONLY=1
fi

mkdir -p "$MODELS_DIR/piper" "$MODELS_DIR/whisper"

# Format: relative_path|sha256|url
MANIFEST=(
  "silero_vad.onnx|1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3|https://github.com/snakers4/silero-vad/raw/v5.1.2/src/silero_vad/data/silero_vad.onnx"
  "aasist.onnx|130e536266b7c537f9a13029e1612a9f392fd1cc827783683b6d1c062a3db5e1|https://huggingface.co/SpeechAntiSpoofingBenchmarks/AASIST/resolve/main/aasist.onnx"
  "speaker_ecapa.onnx|77db011106e63942d0e90a3d67c93438650e9be65b44a75f8730f4477e547394|https://huggingface.co/Wespeaker/wespeaker-ecapa-tdnn512-LM/resolve/main/voxceleb_ECAPA512_LM.onnx"
  "piper/en_GB-alan-medium.onnx|0a309668932205e762801f1efc2736cd4b0120329622adf62be09e56339d3330|https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_GB/alan/medium/en_GB-alan-medium.onnx"
  "piper/en_GB-alan-medium.onnx.json|c0f0d124e5895c00e7c03b35dcc8287f319a6998a365b182deb5c8e752ee8c1e|https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_GB/alan/medium/en_GB-alan-medium.onnx.json"
  "whisper/ggml-large-v3-turbo-q5_0.bin|394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2|https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin"
)

PASS=0
FAIL=0
for entry in "${MANIFEST[@]}"; do
  IFS='|' read -r rel sha url <<< "$entry"
  dest="$MODELS_DIR/$rel"
  if [[ -f "$dest" ]]; then
    if echo "$sha  $dest" | sha256sum -c --status; then
      printf '  [PASS] %-38s sha256=%s...\n' "$rel" "${sha:0:12}"
      PASS=$((PASS + 1))
      continue
    elif [[ "$VERIFY_ONLY" == "1" ]]; then
      got="$(sha256sum "$dest" | awk '{print $1}')"
      printf '  [FAIL] %-38s mismatch (got %s..., expected %s...)\n' "$rel" "${got:0:12}" "${sha:0:12}" >&2
      FAIL=$((FAIL + 1))
      continue
    else
      printf '  [WARN] %-38s checksum mismatch; re-fetching...\n' "$rel"
    fi
  elif [[ "$VERIFY_ONLY" == "1" ]]; then
    printf '  [MISS] %-38s not installed\n' "$rel" >&2
    FAIL=$((FAIL + 1))
    continue
  fi

  printf '  [GET ] %-38s <- %s\n' "$rel" "$url"
  tmp="${dest}.tmp.$$"
  trap 'rm -f "$tmp"' EXIT INT TERM
  curl -fsSL --connect-timeout 15 --max-time 600 --retry 3 --retry-delay 2 -o "$tmp" "$url"
  if ! echo "$sha  $tmp" | sha256sum -c --status; then
    got="$(sha256sum "$tmp" | awk '{print $1}')"
    rm -f "$tmp"
    printf '  [FAIL] %-38s downloaded digest mismatch (got %s, expected %s)\n' "$rel" "$got" "$sha" >&2
    exit 1
  fi
  mv -f "$tmp" "$dest"
  printf '  [PASS] %-38s verified sha256=%s...\n' "$rel" "${sha:0:12}"
  PASS=$((PASS + 1))
done

echo ""
if [[ "$FAIL" -gt 0 ]]; then
  echo "VOICE MODELS: ${PASS}/${#MANIFEST[@]} verified, ${FAIL} missing/mismatched." >&2
  exit 1
fi
echo "VOICE MODELS: ${PASS}/${#MANIFEST[@]} verified OK in $MODELS_DIR"
