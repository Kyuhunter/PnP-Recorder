#!/usr/bin/python3
"""Stands in for pnp-bot in tests/clicks.sh: needs a token, then has two players, then crashes."""
import json, os, subprocess, sys, threading, time

def report(kind, **data):
    print(json.dumps({"report": kind, **data}), flush=True)

saved = os.environ["E2E_SHOTS"] + "/bot-token"
if sys.argv[1:] == ["setup"]:
    token = sys.stdin.readline().strip()
    if token == "good":
        open(saved, "w").write(token)
    answer = {"saved": False, "name": "", "invite": "", "servers": [], "error": "Discord doesn't accept this token." if token else ""}
    if token == "good" or (not token and os.path.exists(saved)):
        answer = {"saved": True, "name": "Scribe", "invite": "https://discord.com/x", "servers": ["Tavern", "Keep"], "error": ""}
    print(json.dumps(answer))
    sys.exit()
if sys.argv[1:] == ["chat"]:
    report("channels", channels=[{"id": 2**60 + 3, "name": "#general"}, {"id": 2**60 + 5, "name": "#recaps"}])
    for line in sys.stdin:
        order = json.loads(line)
        open(os.environ["E2E_SHOTS"] + "/chat", "a").write(line)
        if order["order"] == "post":
            report("posted", session=order["session"], error="")
            report("summary", id="s1", channel=2**60 + 5, number=77)
            report("summary", id="s2", channel=2**60 + 3, number=None)
            report("note", id="n1", user=8, name="Benny", channel=2**60 + 5, text="We owe\n%%Ireena")
            report("note", id="n2", user=8, name="Benny", channel=2**60 + 3, text="Lost")
            report("privacy", id="p1", channel=2**60 + 5)
            report("question", id="q1", user=77, channel=2**60 + 5, text="Who is  Strahd?")
            report("recap", id="r1", user=78, name="Ben", channel=2**60 + 5, character="")
            report("question", id="q2", user=77, channel=2**60 + 5, text="And more?")
    sys.exit()
assert sys.argv[1:] == ["serve"]
if not os.path.exists(saved):
    report("failed", text="not set up yet", setup=True)
    sys.exit()
tavern = {"id": 2**60 + 1, "name": "Tavern", "people": 2, "members": [[2**60 + 7, "Ana"], [8, "Ben"]]}
report("channels", channels=[{"id": 5, "name": "Quiet", "people": 0}, tavern])
def hide(): # one of the channels goes away when the test says so
    while not os.path.exists(os.environ["E2E_SHOTS"] + "/hide-quiet"):
        time.sleep(0.05)
    report("channels", channels=[tavern])
threading.Thread(target=hide, daemon=True).start()
recordings = 0
for line in sys.stdin:
    order = json.loads(line)
    if order["order"] == "record":
        assert order["channel"] == 2**60 + 1
        recordings += 1
        open(os.environ["E2E_SHOTS"] + "/own", "a").write(f"{order['own']}\n")
        report("connected")
        folder = order["folder"]
        for number, name, own in ((1, "Ben", False), (2, "Ana", True)):
            file = f"bot-{number:02}-{name.lower()}-{recordings}.flac"
            subprocess.run(["ffmpeg", "-v", "error", "-i", os.environ["E2E_TONE"], "-t", "2", "-sample_fmt", "s16",
                            f"{folder}/{file}"], check=True)
            open(f"{folder}/{file[:-5]}.peaks", "wb").write(b"\0\x38" * 40)
            report("track", user=number, name=name, file=file, own=own)
        if recordings == 2:
            sys.exit(1)
        report("moved", time=0.5, user=1, name="Ben", what="joined")
        threading.Thread(target=lambda: [(report("levels", levels=[0.5, 0.1]), time.sleep(0.1)) for _ in range(60)],
                         daemon=True).start()
    elif order["order"] in ("pause", "resume"):
        open(os.environ["E2E_SHOTS"] + "/bot-pauses", "a").write(order["order"] + "\n")
        assert order.get("elapsed", 1) > 0 and order.get("started", 1) < time.clock_gettime(time.CLOCK_MONOTONIC)
    else:
        assert order["duration"] > 0
        report("finished", errors=[])
