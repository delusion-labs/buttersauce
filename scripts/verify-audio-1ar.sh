#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export BIN_CTL="$ROOT/target/release/buttersauce-ctl"
BIN_AUD="$ROOT/target/release/buttersauce-audio"
SECRET=$(grep '^BUTTERSAUCE_BUS_SECRET=' ~/.config/buttersauce/buttersauce.env | cut -d= -f2- | tr -d '"')

ORIG_SINK=$(pactl get-default-sink)
ORIG_SRC=$(pactl get-default-source)
MODS=()

cleanup() {
  for id in "${MODS[@]:-}"; do
    pactl unload-module "$id" >/dev/null 2>&1 || true
  done
  pactl set-default-sink "$ORIG_SINK" >/dev/null 2>&1 || true
  pactl set-default-source "$ORIG_SRC" >/dev/null 2>&1 || true
  rm -f /tmp/1ar_barge.wav /tmp/1ar_barge.mp3
}
trap cleanup EXIT

echo "=== 1. PINNED MISSING DEVICE FALLBACK CHECK ==="
BUTTERSAUCE_AUDIO_DEVICE="nonexistent_usb_mic_999" "$BIN_AUD" --selftest || true

echo ""
echo "=== 2. VIRTUAL PIPEWIRE TOPOLOGY TESTS (SINK SWITCH / MIC UNPLUG-REPLUG / SUSPEND) ==="
M1=$(pactl load-module module-null-sink sink_name=buttersauce_virt_sink1 sink_properties=device.description=VirtSink1)
M2=$(pactl load-module module-null-sink sink_name=buttersauce_virt_sink2 sink_properties=device.description=VirtSink2)
M3=$(pactl load-module module-remap-source master=buttersauce_virt_sink1.monitor source_name=buttersauce_virt_mic source_properties=device.description=VirtMic)
MODS+=("$M1" "$M2" "$M3")

pactl set-default-sink buttersauce_virt_sink1
sleep 0.5
T0=$(date +%s%3N)
"$BIN_CTL" --secret "$SECRET" speak "Switching PipeWire default sink mid utterance test." >/dev/null
sleep 0.3
pactl set-default-sink buttersauce_virt_sink2
sleep 0.9
T1=$(date +%s%3N)
echo "sink_switch_elapsed_ms=$((T1 - T0))"
journalctl --user -u buttersauce-audio --since "4 seconds ago" --no-pager | grep -E "Audio topology changed|PipeWire playback routed|Audio device" | tail -n 6 || true

echo "--- Test: Unplug & Replug Virtual Mic ---"
T_UNPLUG=$(date +%s%3N)
pactl unload-module "$M3"
sleep 0.6
M3_NEW=$(pactl load-module module-remap-source master=buttersauce_virt_sink1.monitor source_name=buttersauce_virt_mic source_properties=device.description=VirtMic)
MODS+=("$M3_NEW")
sleep 0.8
echo "hotplug_window_ms=$(($(date +%s%3N) - T_UNPLUG))"
journalctl --user -u buttersauce-audio --since "4 seconds ago" --no-pager | grep -E "Audio topology changed|capture|AEC" | tail -n 6 || true

echo "--- Test: Suspend & Wake Virtual Sink ---"
pactl suspend-sink buttersauce_virt_sink2 1
sleep 0.2
SINK_STATE=$(pactl list short sinks | awk '$2=="buttersauce_virt_sink2"{print $NF}')
echo "suspended_state=$SINK_STATE"
"$BIN_CTL" --secret "$SECRET" speak "Waking suspended sink." >/dev/null
sleep 0.6
SINK_STATE_AFTER=$(pactl list short sinks | awk '$2=="buttersauce_virt_sink2"{print $NF}')
echo "after_tts_state=$SINK_STATE_AFTER"

# Restore real hardware defaults for loopback + barge-in measurements
pactl set-default-sink "$ORIG_SINK"
pactl set-default-source "$ORIG_SRC"
sleep 1.0

echo ""
echo "=== 3. 30s LOOPBACK FIXTURE (AEC ON, 0 TRANSCRIPTS EXPECTED) ==="
"$BIN_CTL" --secret "$SECRET" audio-doctor --secs 30 --loopback-tts

echo ""
echo "=== 4. VIRTUAL MIC REAL-SPEECH BARGE-IN TIME-TO-INTERRUPT + TRANSCRIPT TEST ==="
B_SINK=$(pactl load-module module-null-sink sink_name=buttersauce_barge_sink sink_properties=device.description=BargeMicSink)
B_SRC=$(pactl load-module module-remap-source master=buttersauce_barge_sink.monitor source_name=buttersauce_barge_src source_properties=device.description=BargeMic)
MODS+=("$B_SINK" "$B_SRC")
# Generate ambient -50dB carrier + speech WAV so probe_source_pcm sees live PCM immediately
python3 - <<'PY'
import math, struct, subprocess, wave
with wave.open("/tmp/1ar_ambient.wav", "w") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000)
    frames = b"".join(struct.pack("<h", int(80*math.sin(2*math.pi*120*i/16000))) for i in range(16000*8))
    w.writeframes(frames)
subprocess.run(["edge-tts", "--voice", "en-US-GuyNeural", "--text", "Stop and check the system time please.", "--write-media", "/tmp/1ar_barge.mp3"], check=True)
subprocess.run(["ffmpeg", "-y", "-v", "error", "-i", "/tmp/1ar_barge.mp3", "-ar", "16000", "-ac", "1", "-sample_fmt", "s16", "/tmp/1ar_barge.wav"], check=True)
PY
pw-cat --playback --target buttersauce_barge_sink /tmp/1ar_ambient.wav >/dev/null 2>&1 &
AMB_PID=$!
sleep 0.3
pactl set-default-source buttersauce_barge_src
sleep 0.8

python3 - <<'PY'
import json, os, subprocess, threading, time, urllib.request
env = os.path.expanduser("~/.config/buttersauce/buttersauce.env")
secret = ""
for l in open(env):
    if l.strip().startswith("BUTTERSAUCE_BUS_SECRET="):
        secret = l.strip().split("=", 1)[1].strip().strip('"')

events = []
stop = threading.Event()
def reader():
    req = urllib.request.Request("http://127.0.0.1:7855/sse", headers={"Authorization": f"Bearer {secret}"})
    with urllib.request.urlopen(req, timeout=25) as r:
        for raw in r:
            if stop.is_set(): break
            s = raw.decode("utf-8", errors="replace").strip()
            if s.startswith("data:"):
                line = s[5:].strip()
                if any(k in line for k in ("Interrupted", "FloorChanged", "FinalTranscript", "BargeProof")):
                    events.append((time.time(), json.loads(line)))
t = threading.Thread(target=reader, daemon=True)
t.start()
time.sleep(0.4)

subprocess.run([
    os.environ["BIN_CTL"], "--secret", secret,
    "speak",
    "First sentence playing out slowly to keep the speaker channel active for several seconds. Second sentence continues so real-time barge-in has plenty of overlap to interrupt mid utterance."
], check=True)

t_speak = None
for _ in range(80):
    for ts, ev in events:
        if ev.get("type") == "FloorChanged" and ev.get("owner") == "speaking":
            t_speak = ts
            break
    if t_speak: break
    time.sleep(0.05)

time.sleep(0.6) # exceed BUTTERSAUCE_BARGE_MIN_SPEAK_MS=400
t_barge_audio = time.time()
subprocess.Popen(["pw-cat", "--playback", "--target", "buttersauce_barge_sink", "/tmp/1ar_barge.wav"])

t_interrupted = None
for _ in range(100):
    for ts, ev in events:
        if ts >= t_barge_audio and (
            ev.get("type") == "Interrupted"
            or ev.get("type") == "BargeProof"
            or (ev.get("type") == "FloorChanged" and ev.get("owner") == "interrupted")
        ):
            t_interrupted = ts
            break
    if t_interrupted: break
    time.sleep(0.05)

time.sleep(2.5) # allow ASR finalization after speech ends
stop.set()
tti_ms = round((t_interrupted - t_barge_audio) * 1000) if t_interrupted else None
transcripts = [ev.get("text") for _, ev in events if ev.get("type") == "FinalTranscript"]
print(f"barge_time_to_interrupt_ms={tti_ms} interrupted_seen={t_interrupted is not None} transcripts={transcripts}")
PY
kill $AMB_PID 2>/dev/null || true
rm -f /tmp/1ar_ambient.wav
pactl set-default-source "$ORIG_SRC"
sleep 0.8

echo ""
echo "=== 5. ECHO LEAK RATE BENCHMARK: WEBRTC AEC vs TAIL GATE (0ms / 200ms / 400ms) ==="
python3 - <<'PY'
import subprocess, time, os, json
env = os.path.expanduser("~/.config/buttersauce/buttersauce.env")
secret = ""
for l in open(env):
    if l.strip().startswith("BUTTERSAUCE_BUS_SECRET="):
        secret = l.strip().split("=", 1)[1].strip().strip('"')

def run_mode(label, aec, tail_ms):
    # Temporarily create a speaker-to-mic loopback sink to measure worst-case echo leak
    m_sink = subprocess.check_output(["pactl", "load-module", "module-null-sink", "sink_name=buttersauce_leak_sink"], text=True).strip()
    m_src = subprocess.check_output(["pactl", "load-module", "module-remap-source", "master=buttersauce_leak_sink.monitor", "source_name=buttersauce_leak_mic"], text=True).strip()
    orig_sink = subprocess.check_output(["pactl", "get-default-sink"], text=True).strip()
    orig_src = subprocess.check_output(["pactl", "get-default-source"], text=True).strip()
    try:
        subprocess.run(["pactl", "set-default-sink", "buttersauce_leak_sink"], check=True)
        subprocess.run(["pactl", "set-default-source", "buttersauce_leak_mic"], check=True)
        # Keep non-zero carrier on virtual loopback so probe sees live source
        amb = subprocess.Popen(["pw-cat", "--playback", "--target", "buttersauce_leak_sink", "/dev/zero"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["systemctl", "--user", "set-environment", f"BUTTERSAUCE_AEC={aec}", f"BUTTERSAUCE_ECHO_TAIL_MS={tail_ms}"], check=True)
        subprocess.run(["systemctl", "--user", "restart", "buttersauce-audio"], check=True)
        time.sleep(2.5)
        out = subprocess.check_output([
            os.environ["BIN_CTL"],
            "--secret", secret, "audio-doctor", "--secs", "10", "--loopback-tts"
        ], text=True)
        data = json.loads(out[out.index("{"):])
        print(f"MODE={label:<20} aec={aec} tail_ms={tail_ms:<4} sentences={data['tts']['sentences_queued']} vad_during_speak={data['vad']['vad_starts_during_speak']} echo_transcripts={data['echo']['self_echo_transcripts']} leak_rate={data['echo']['self_echo_rate']}")
    finally:
        amb.terminate()
        subprocess.run(["systemctl", "--user", "unset-environment", "BUTTERSAUCE_AEC", "BUTTERSAUCE_ECHO_TAIL_MS"], check=False)
        subprocess.run(["pactl", "set-default-sink", orig_sink], check=False)
        subprocess.run(["pactl", "set-default-source", orig_src], check=False)
        subprocess.run(["pactl", "unload-module", m_src], check=False)
        subprocess.run(["pactl", "unload-module", m_sink], check=False)

for label, aec, tail in [("webrtc_aec", "1", "0"), ("no_aec_tail_0ms", "0", "0"), ("no_aec_tail_200ms", "0", "200"), ("no_aec_tail_400ms", "0", "400")]:
    run_mode(label, aec, tail)
subprocess.run(["systemctl", "--user", "restart", "buttersauce-audio"], check=True)
time.sleep(2.0)
PY

echo ""
echo "=== 5. AUDIO-DOCTOR AFTER (WITH SELFTEST) ==="
"$BIN_CTL" --secret "$SECRET" audio-doctor --selftest
"$BIN_CTL" --secret "$SECRET" audio-doctor --secs 5

