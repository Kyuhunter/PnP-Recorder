#!/bin/bash
# Records a fake Discord and a silent virtual mic, reviews and exports the result.
# Nothing is audible and no real microphone is opened. Takes about 30 seconds.
# Close Discord first, and don't run it alongside clicks.sh: it records any Discord it finds.
set -eu
cd "$(dirname "$0")/.."
work="${1:-$(mktemp -d)}"
mkdir -p "$work/bin" "$work/config/pnp-recorder" "$work/library"
ffmpeg -loglevel error -y -f lavfi -i sine=440:d=30 -ac 2 -ar 48000 "$work/tone.wav"
printf '#!/bin/sh\nexec /usr/bin/pw-play --target dndtest-sink "$@"\n' > "$work/bin/pw-play"
chmod +x "$work/bin/pw-play"
printf '{"library": "%s", "sources": [["app:discord", "Discord"], ["mic:dndtest-mic", "Test Mic"]]}' \
    "$work/library" > "$work/config/pnp-recorder/settings.json"
cargo build -q --profile quick --example e2e
coproc DEVICES { exec pw-cli > /dev/null 2>&1; }
trap 'kill $DEVICES_PID' EXIT
node() { echo "create-node adapter { factory.name=support.null-audio-sink priority.session=0 $1 }" >&"${DEVICES[1]}"; }
node 'node.name=dndtest-mic node.description="Test Mic" media.class=Audio/Source/Virtual audio.position=[ MONO ]'
node 'node.name=dndtest-sink media.class=Audio/Sink audio.position=[ FL FR ]'
for _ in $(seq 30); do pw-dump | grep -q dndtest-sink && ready=1 && break; sleep 0.1; done
[ -n "${ready:-}" ] || { echo "could not create the silent test devices"; exit 1; }
export PNP_SOCKET="$work/socket" XDG_CONFIG_HOME="$work/config" E2E_TONE="$work/tone.wav" E2E_LIBRARY="$work/library" E2E_SHOTS="$work"
folder=$(PATH="$work/bin:$PATH" timeout 45 target/quick/examples/e2e | tee /dev/stderr | tail -1)
python3 - "$folder" "$work/library/mix.mp3" <<'PY'
import array, json, subprocess, sys
folder, mix = sys.argv[1:]
session = json.load(open(folder + "/session.json"))
def bursts(path):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "s16le", "-ac", "2", "-ar", "48000", "-"],
                         capture_output=True, check=True).stdout
    pcm = array.array("h", raw)
    loud = [max(map(abs, pcm[i:i + 9600])) > 500 for i in range(0, len(pcm) - 9599, 9600)]
    return len(pcm) / 96000, [i / 10 for i in range(1, len(loud)) if loud[i] != loud[i - 1]]
print("session length", session["duration"], "markers", session["markers"])
for path in [folder + "/" + t["file"] for t in session["tracks"]] + [mix]:
    length, edges = bursts(path)
    print(path.split("/")[-1], length, edges)
    assert abs(length - session["duration"]) < 0.15
    expected = [] if "mic" in path else [3.0, 7.0, 10.0]
    assert len(edges) == len(expected) and all(abs(a - b) < 0.35 for a, b in zip(edges, expected)), edges
assert session["tracks"][1]["muted"] and session["tracks"][1]["volume"] == 1.5
print("end-to-end check passed")
PY
