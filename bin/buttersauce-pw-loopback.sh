#!/usr/bin/env bash
# Create PipeWire/Pulse null sink for live buttersauce-audio capture without stealing the desk mic.
# Capture MUST use Pulse (`parec --device=buttersauce_loop.monitor`) — cpal/ALSA never sees monitors.
set -euo pipefail
NAME="${BUTTERSAUCE_LOOP_SINK:-buttersauce_loop}"
# Unload previous modules that own this sink name
pactl list short modules 2>/dev/null | awk -v n="$NAME" 'tolower($0) ~ tolower(n) {print $1}' | while read -r mid; do
  pactl unload-module "$mid" 2>/dev/null || true
done
pactl load-module module-null-sink \
  sink_name="$NAME" \
  sink_properties=device.description=ButtersauceLoop >/dev/null

# Wait until monitor source is listed
SRC="${NAME}.monitor"
for _ in $(seq 1 40); do
  if pactl list short sources 2>/dev/null | awk '{print $2}' | grep -qx "$SRC"; then
    break
  fi
  sleep 0.05
done
if ! pactl list short sources 2>/dev/null | awk '{print $2}' | grep -qx "$SRC"; then
  echo "error: pulse source $SRC not found after load" >&2
  exit 1
fi

# Keep sink warm so first capture isn't cold-start silent (sync, bounded — no leftover cgroup procs)
if command -v paplay >/dev/null && [[ -f /usr/share/sounds/freedesktop/stereo/message.oga ]]; then
  timeout 1.5 paplay --device="$NAME" /usr/share/sounds/freedesktop/stereo/message.oga >/dev/null 2>&1 || true
fi

echo "BUTTERSAUCE_AUDIO_DEVICE=${SRC}"
echo "BUTTERSAUCE_AUDIO_CAPTURE=pw-cat"
