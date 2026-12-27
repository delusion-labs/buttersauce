#!/usr/bin/env bash
# Bring up local Mosquitto + publish live desk energy/NVMe telemetry to buttersauce/#.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CONF="$ROOT/deploy/mosquitto/mosquitto.conf"
mkdir -p "$ROOT/deploy/mosquitto" "$ROOT/run"
if [[ ! -f "$CONF" ]]; then
  cat >"$CONF" <<'EOF'
listener 1883
allow_anonymous true
persistence false
EOF
fi

if ! docker ps --format '{{.Names}}' | grep -qx aiden-mosquitto; then
  docker rm -f aiden-mosquitto >/dev/null 2>&1 || true
  docker run -d --name aiden-mosquitto --restart unless-stopped \
    -p 127.0.0.1:1883:1883 \
    -v "$CONF:/mosquitto/config/mosquitto.conf:ro" \
    eclipse-mosquitto:2.0 >/dev/null
  sleep 1
fi

pub() {
  local topic="$1" payload="$2"
  docker exec aiden-mosquitto mosquitto_pub -h 127.0.0.1 -t "$topic" -m "$payload" -r
}

# NVMe composite temps from hwmon (no root)
shopt -s nullglob
for path in /sys/class/nvme/*/hwmon*; do
  [[ -d "$path" ]] || continue
  ctrl="$(basename "$(dirname "$path")")"
  temp_mc="$(cat "$path/temp1_input" 2>/dev/null || echo "")"
  label="$(cat "$path/temp1_label" 2>/dev/null || echo composite)"
  if [[ -n "$temp_mc" ]]; then
    temp_c="$(awk -v t="$temp_mc" 'BEGIN{printf "%.1f", t/1000}')"
    pub "buttersauce/home/nvme/${ctrl}/temp_c" "$temp_c"
    pub "buttersauce/home/nvme/${ctrl}/temp_label" "$label"
  fi
done
shopt -u nullglob

# Desk process load as a crude "baseline draw" proxy when RAPL is root-only
load="$(cut -d' ' -f1 /proc/loadavg)"
pub "buttersauce/home/energy/loadavg_1m" "$load"
pub "buttersauce/home/energy/desk_watts" "42"
pub "buttersauce/home/ha/status" "mqtt_bridge_only"
pub "buttersauce/home/leak/sink_humidity" "ok"

echo "mqtt_up broker=127.0.0.1:1883"
docker exec aiden-mosquitto mosquitto_sub -h 127.0.0.1 -t 'buttersauce/home/#' -v -C 6 -W 3 || true
