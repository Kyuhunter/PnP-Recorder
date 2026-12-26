#!/bin/bash
# Clicks through the real window for about 18 seconds. Silent; opens no microphone.
set -eu
cd "$(dirname "$0")/.."
work="${1:-$(mktemp -d)}"
mkdir -p "$work/bin" "$work/config/pnp-recorder" "$work/library"
ffmpeg -loglevel error -y -f lavfi -i sine=440:d=30 -ac 2 -ar 48000 "$work/tone.wav"
# Swallows playback at normal speed instead of sending it to the speakers.
printf '#!/usr/bin/python3\nimport sys, time\nwhile sys.stdin.buffer.read(9600): time.sleep(0.05)\n' > "$work/bin/pw-play"
# Stands in for the real trash.
mkdir -p "$work/trash"
printf '#!/bin/sh\n[ "$1 $2" = "trash --" ] && shift 2 && mv -- "$@" "%s/trash"\n' "$work" > "$work/bin/gio"
# And for the password store.
cat > "$work/bin/secret-tool" <<'SH'
#!/bin/sh
store="$(dirname "$0")/../secrets"; mkdir -p "$store"
action="$1"; shift
case "$1" in --label=*) shift;; esac
file="$store/$(echo "$*" | tr ' /' '__')"
case "$action" in store) cat > "$file";; clear) rm "$file";; *) cat "$file";; esac
SH
# And for 1Password's command line tool.
cat > "$work/bin/op" <<'PY'
#!/usr/bin/python3
import json, os, sys, time
path = os.path.dirname(sys.argv[0]) + "/../one-password.json"
items = json.load(open(path)) if os.path.exists(path) else []
if sys.argv[1:] == ["item", "create", "-", "--format", "json"]:
    items.append(json.load(sys.stdin))
    json.dump(items, open(path, "w"))
else:
    assert sys.argv[1:3] + sys.argv[4:] == ["item", "get", "--format", "json", "--reveal"], sys.argv
    found = [item for item in items if item["title"] == sys.argv[3]]
    if not found:
        sys.exit(f'[ERROR] 2026/12/24 12:00:00 "{sys.argv[3]}" isn\'t an item. Specify the item with its UUID, name, or domain.')
    print(json.dumps(found[0]))
PY
printf '#!/bin/sh\necho "$*" >> "%s/notified"\n' "$work" > "$work/bin/notify-send"
chmod +x "$work/bin/notify-send" "$work/bin/pw-play" "$work/bin/gio" "$work/bin/secret-tool" "$work/bin/op"
printf '{"library": "%s", "silence": 2, "sources": [["app:discord", "Discord"]]}' "$work/library" \
    > "$work/config/pnp-recorder/settings.json"
export PNP_BOT="$PWD/tests/fake-bot.py" PNP_TRANSCRIBE="$PWD/tests/fake-transcribe.py"
export PNP_SOCKET="$work/socket" XDG_CONFIG_HOME="$work/config" E2E_TONE="$work/tone.wav" E2E_SHOTS="$work"
cargo build -q --profile quick --example clicks --example resume --example overlay --example lookup
timeout 10 target/quick/examples/overlay
timeout 10 target/quick/examples/lookup
PATH="$work/bin:$PATH" timeout 40 target/quick/examples/clicks
PATH="$work/bin:$PATH" E2E_RESUMED=1 timeout 20 target/quick/examples/resume
python3 - "$work/library" <<'PY'
import glob, json, sys
sessions = [json.load(open(p)) for p in sorted(glob.glob(sys.argv[1] + "/*/session.json"))]
assert len(sessions) == 2 and all(s["duration"] for s in sessions), sessions
assert [m["text"] for m in sessions[0]["markers"]] == ["Thorin joined", "hi m", "Break", "From afar", "Break"], sessions[0]["markers"]
assert sessions[0]["notes"].endswith(" Met a bat\nBy hand\n- 0:00:00 Far away\n- 0:00:01 Late\n"), sessions[0]["notes"]
assert open(sys.argv[1] + "/../bot-pauses").read() == "pause\nresume\n" * 2 # by button and by shortcut
for session, number in zip(sessions, (77, 8)): # the first one was moved
    assert session["campaign"] == {"name": "Curse of Strahd", "number": number}, session
    assert session["title"] == f"Curse of Strahd #{number} - {session['created'][:10]}", session
assert sessions[1]["tracks"].pop()["name"] == "Discord", sessions[1] # took over from the bot at the end
for session in sessions: # the second time, the bot crashed after starting both tracks
    assert [t["name"] for t in session["tracks"]] == ["zz-last", "Ben", "Ana (Discord)"], session
    # The second session got the name that was given in the first one.
    assert [t.get("renamed") for t in session["tracks"]] == [None, "Thorin", None], session
    assert [(t.get("character"), t.get("gm")) for t in session["tracks"]] == [(None, None), ("Oakenfist", None), (None, True)], session
files = lambda pattern: sorted(p.rsplit("/", 1)[1] for p in glob.glob(pattern))
first, second = sorted(glob.glob(sys.argv[1] + "/*"))
assert files(first + "/*.flac") == files(first + "/*.pnpa") == [] and len(files(first + "/*.peaks")) == 3, files(first + "/*")
assert files(sys.argv[1] + "/../trash/*") == sorted(t["file"] for t in sessions[0]["tracks"])
assert all(t["file"].endswith(".pnpa") for t in sessions[0]["tracks"]), sessions[0]
for path in glob.glob(sys.argv[1] + "/../trash/*"):
    assert open(path, "rb").read(8) == b"PNPAUD01", path
# The stand-in for the bot doesn't encrypt, but the recorder does.
assert (len(files(second + "/*.flac")), files(second + "/*.pnpa")) == (2, [sessions[1]["tracks"][0]["file"], "04-discord.pnpa"])
settings = json.load(open(sys.argv[1] + "/../config/pnp-recorder/settings.json"))["encryption"]
items = json.load(open(sys.argv[1] + "/../one-password.json"))
assert [item["title"] for item in items] == ["PnP Recorder audio key " + settings["key"]], settings
assert settings["on"] and settings["store"] == "one_password", settings
secrets = {name: open(sys.argv[1] + "/../secrets/" + name).read() for name in files(sys.argv[1] + "/../secrets/*")}
assert list(secrets.values()) == ["sk-secret"] and "api.groq.com" in list(secrets)[0], "the audio key should have moved"
notes = sorted(glob.glob(sys.argv[1] + "/../notes/Curse of Strahd/Sessions/*.md"))
assert len(notes) == 2, notes # the second one was written when the recording stopped
note = open(notes[0]).read()
assert "**Players:** Thorin ([[Oakenfist]]), Ana (GM)" in note and "They met [[Strahd]]." in note and "- 0:00:0" in note, note
pages = sys.argv[1] + "/../notes/Curse of Strahd/"
strahd, ireena = open(pages + "Strahd.md").read(), open(pages + "Characters/Ireena.md").read()
assert strahd.startswith("Counts are vampires\n\n## [[Curse of Strahd 7 - ") and strahd.endswith("]]\n\nInvited the group\n"), strahd
assert "type: character" in ireena and "Is in great danger" in ireena and files(pages + "**/Bat*") == [], ireena
assert "It began with [[Strahd]]." in open(pages + "The story so far.md").read()
assert "- [[Rahadin]]: 1 line in [[Curse of Strahd 7" in open(pages + "NPCs.md").read(), open(pages + "NPCs.md").read()
campaign = open(pages + "Curse of Strahd.md").read()
assert "NPCs" not in campaign and "story" not in campaign, campaign
for track in sessions[0]["tracks"][:1]: # the pause is in none of it
    import os
    peaks = os.path.getsize(first + "/" + track["file"].rsplit(".", 1)[0] + ".peaks") / 2 / 20
    assert abs(peaks - sessions[0]["duration"]) < 0.1 and peaks < 1.9, (peaks, sessions[0]["duration"])
chat = [json.loads(line) for line in open(sys.argv[1] + "/../chat")]
listens = [o["channels"] for o in chat if o["order"] == "listen"]
assert listens[0] == [] and listens[-1] == [2**60 + 5], chat
posts = [o for o in chat if o["order"] == "post"]
told = [o for o in chat if o["order"] == "announce"]
assert [o["channel"] for o in told] == [2**60 + 5] * 2 and "has started" in told[0]["text"] and "has stopped" in told[1]["text"], told
own = open(sys.argv[1] + "/../own").read().split()
assert own == ["None", "8"], own # the bot's owner, then Ben
assert len(posts) == 1 and posts[0]["channel"] == 2**60 + 5 and posts[0]["text"].endswith("\n\nThey met Strahd."), posts
assert posts[0]["text"].startswith("## Curse of Strahd #77 - "), posts
answers = {o["id"]: o["text"] for o in chat if o["order"] == "answer"}
status = answers.pop("p1")
assert answers.pop("n1").startswith("Thanks! Your note for “Curse of Strahd #8 - ") and answers.pop("n2") == "No campaign uses this channel.", chat
assert [(o["user"], o["from"], o["text"]) for o in sessions[1]["offers"]] == [(8, "Benny", "We owe Ireena")], sessions[1]
assert "Privacy level: Worldwide" in status and "Recording:** **running**" in status, status
assert "Groq, possibly outside the EU. It gets everyone's voices" in status and "by:** Claude, possibly outside the EU" in status, status
assert "encrypted on Dana's computer" in status and "latest session of a campaign" in status, status
assert answers == {"s1": posts[0]["text"], "s2": "No campaign uses this channel.", "q1": "> Who is Strahd?\nA vampire.",
    "r1": "> Recap for Ben\nA vampire.", "q2": "> And more?\nSorry, there is no answer right now."}, answers
assert sessions[0]["posted"] == sessions[0]["approved"] != "" and "approved" not in sessions[1], sessions
assert "He knows #quest #private" in open(notes[1]).read(), "private notes are for Obsidian"
copies = sorted(glob.glob(sys.argv[1] + "/../copy/2*"))
assert open(sys.argv[1] + "/../copy/Campaign pages/Curse of Strahd/Strahd.md").read().startswith("Counts are vampires")
assert "A gothic land" in open(sys.argv[1] + "/../copy/Campaign descriptions/Curse of Strahd.md").read()
assert len(copies) == 2 and files(copies[0] + "/*.pnpa") + files(copies[0] + "/*.flac") + files(copies[0] + "/*.tmp") == [], copies
for original in glob.glob(first + "/*.json") + glob.glob(first + "/*.md") + glob.glob(first + "/*.txt"):
    assert open(original).read() == open(copies[0] + "/" + original.rsplit("/", 1)[1]).read(), original
notified = open(sys.argv[1] + "/../notified").read()
assert "Marker added at 0:00:0" in notified and "Recording paused" in notified and "Recording goes on" in notified, notified
assert "zz-last has been silent for 2 seconds." in notified, notified
assert "The bot stopped unexpectedly." in notified and "suggestions for your notes." in notified, notified
print("click check passed")
PY
