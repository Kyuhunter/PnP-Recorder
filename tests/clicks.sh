#!/bin/bash
# Clicks through the real window for about 12 seconds. Silent; opens no microphone.
set -eu
cd "$(dirname "$0")/.."
work="${1:-$(mktemp -d)}"
mkdir -p "$work/bin" "$work/config/pnp-recorder" "$work/library"
ffmpeg -loglevel error -y -f lavfi -i sine=440:d=30 -ac 2 -ar 48000 "$work/tone.wav"
# Swallows playback at normal speed instead of sending it to the speakers.
printf '#!/usr/bin/python3\nimport sys, time\nwhile sys.stdin.buffer.read(9600): time.sleep(0.05)\n' > "$work/bin/pw-play"
chmod +x "$work/bin/pw-play"
printf '{"library": "%s", "sources": [["app:discord", "Discord"]]}' "$work/library" \
    > "$work/config/pnp-recorder/settings.json"
export PNP_BOT="$PWD/tests/fake-bot.py" PNP_TRANSCRIBE="$PWD/tests/fake-transcribe.py"
export XDG_CONFIG_HOME="$work/config" E2E_TONE="$work/tone.wav" E2E_SHOTS="$work"
cargo build -q --profile quick --example clicks
PATH="$work/bin:$PATH" timeout 40 target/quick/examples/clicks
python3 - "$work/library" <<'PY'
import glob, json, sys
sessions = [json.load(open(p)) for p in sorted(glob.glob(sys.argv[1] + "/*/session.json"))]
assert len(sessions) == 2 and all(s["duration"] for s in sessions), sessions
assert [m["text"] for m in sessions[0]["markers"]] == ["Thorin joined", "hi m"]
for session, number in zip(sessions, (7, 8)):
    assert session["campaign"] == {"name": "Curse of Strahd", "number": number}, session
    assert session["title"] == f"Curse of Strahd #{number} - {session['created'][:10]}", session
for session in sessions: # the second time, the bot crashed after starting both tracks
    assert [t["name"] for t in session["tracks"]] == ["zz-last", "Ben", "Ana (Discord)"], session
    # The second session got the name that was given in the first one.
    assert [t.get("renamed") for t in session["tracks"]] == [None, "Thorin", None], session
print("click check passed")
PY
