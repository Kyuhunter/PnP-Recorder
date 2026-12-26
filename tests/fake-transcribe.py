#!/usr/bin/python3
"""Stands in for pnp-transcribe in tests/clicks.sh."""
import json, os, sys, time

sys.stderr = open(os.environ["E2E_SHOTS"] + "/fake-transcribe.log", "a") # the app hides it

if sys.argv[1:2] == ["models"]:
    assert sys.argv[2:] == ["speech", "https://api.groq.com/openai/v1"], sys.argv
    print(json.dumps({"Ok": [f"whisper-{i}" for i in range(12)]}))
    sys.exit()
request = json.loads(sys.stdin.readline())
if request["question"]:
    question = request["question"]
    if question["player"]:
        assert question["about"] == "" and question["before"] == [], question
        failed = question["text"] == "And more?"
        print(json.dumps({"report": "failed", "text": "No credit"} if failed else
            {"report": "answer", "text": "A [[Count]]. #private\nA vampire.", "found": "x"}), flush=True)
        sys.exit()
    assert question["campaign"] == "Curse of Strahd" and "Ana is the game master" in question["about"], question
    assert "Thorin plays Oakenfist" in question["about"], question
    if question["before"]:
        print(json.dumps({"report": "failed", "text": "Out of ideas"}), flush=True)
    else:
        print(json.dumps({"report": "answer", "text": "You promised " + question["text"], "found": "Looked at 1 page"}), flush=True)
        print(json.dumps({"report": "finished"}), flush=True)
    sys.exit()
if request["reply"] == "imports":
    asked = request["summary"]["user"]
    assert "Sold us out" in asked and "Loud" not in asked, asked
    page = {"name": "Ismark", "kind": "character", "text": "Sold the group out"}
    print(json.dumps({"report": "answer", "text": json.dumps({"pages": [page]}), "found": ""}), flush=True)
    sys.exit()
if request["reply"] == "preparations":
    asked = request["summary"]["user"]
    assert "They met [[Strahd]]." in asked and '<page name="Strahd">' in asked and "<wishes>" not in asked, asked
    print(json.dumps({"report": "answer", "text": "## Where they are\n- With [[Strahd]]", "found": ""}), flush=True)
    sys.exit()
if request["reply"] == "stories":
    asked = request["summary"]["user"]
    assert "They met [[Strahd]]." in asked and "<story_so_far>" not in asked and "<wishes>\nlike a saga" in asked, asked
    print(json.dumps({"report": "answer", "text": "It began with [[Strahd]].", "found": ""}), flush=True)
    sys.exit()
if request["reply"]:
    assert request["reply"] == "recaps", request
    asked = request["summary"]["user"]
    assert "<latest_session" in asked and "They met [[Strahd]]." in asked and "<wishes>\nshort\n" in asked, asked
    print(json.dumps({"report": "answer", "text": "Previously on Curse of Strahd", "found": ""}), flush=True)
    sys.exit()
if request["summary"]:
    asked = request["summary"]["user"]
    assert "He knows" not in asked, "that was private"
    assert request["engine"] == {"online": {"url": "https://api.anthropic.com/v1", "model": "claude-sonnet-5-6"}}
    if request["pages"]:
        with open(os.path.join(request["session"], "pages.json"), "w") as file:
            json.dump([{"name": "Bat", "kind": "character", "text": "Flew by"}], file)
        print(json.dumps({"report": "finished"}), flush=True)
        sys.exit()
    resumed = "E2E_RESUMED" in os.environ
    assert request["summary"]["system"].startswith("You write" if resumed else "Write like a bard.\nEverything inside tags"), request
    assert "Ana is the game master" in asked, request
    assert "A gothic land" in asked and "Counts are vampires" in asked, asked
    gm = "Dana" if resumed else "Ana" # her name was entered in the settings in between
    assert f"Players: Thorin plays Oakenfist, {gm} is the game master" in asked, asked
    assert "\nOakenfist: 0: You enter" in asked and "\nGM: 1: You enter" in asked and ("<existing_pages>\nStrahd\n" in asked or resumed), asked
    print(json.dumps({"report": "progress", "text": "Summarising", "done": -1.0}), flush=True)
    time.sleep(0.5)
    npcs = request["npcs"]
    assert "\n1 GM: 1: You enter" in npcs["user"] and "\nOakenfist: 0: You enter" in npcs["user"], npcs
    with open(os.path.join(request["session"], "transcript.json")) as file:
        transcript = json.load(file)
    transcript["npcs"], transcript["lines"][1]["npc"] = True, "Rahadin"
    with open(os.path.join(request["session"], "transcript.json"), "w") as file:
        json.dump(transcript, file)
    with open(os.path.join(request["session"], "summary.md"), "w") as file:
        file.write("They met [[Strahd]].")
    print(json.dumps({"report": "finished"}), flush=True)
    sys.exit()
assert "sk-secret" not in str(sys.argv) + str(request), "the helper looks the key up itself"
online = request["engine"]["online"]
assert online["url"] == "https://api.groq.com/openai/v1", online
assert "E2E_RESUMED" in os.environ or online["model"] == "whisper-large-v3-turbo", online
print(json.dumps({"report": "progress", "text": "Transcribing", "done": 0.5}), flush=True)
time.sleep(1.2)
words = "You enter a dark hall, and something large moves behind the pillars. What do you do?"
lines = [{"start": i / 10, "end": i / 10 + 0.1, "speaker": (("Thorin", "Dana") if "E2E_RESUMED" in os.environ else ("Ben", "Ana"))[i % 2], "text": f"{i}: {words}" + (" Straahd!" if i == 5 else ""), "unsure": [["pillars", 0.1 + i / 100]] if i in (7, 9) else [], **({"other": f"{i}: Behind the pillows"} if i == 7 else {})} for i in range(40)]
with open(os.path.join(request["session"], "transcript.json"), "w") as file:
    json.dump({"model": "a test", "lines": lines}, file)
print(json.dumps({"report": "finished"}), flush=True)
