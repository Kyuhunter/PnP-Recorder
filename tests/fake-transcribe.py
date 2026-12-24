#!/usr/bin/python3
"""Stands in for pnp-transcribe in tests/clicks.sh."""
import json, os, sys, time

request = json.loads(sys.stdin.readline())
if request["summary"]:
    asked = request["summary"]["user"]
    assert request["engine"] == {"online": {"url": "https://api.anthropic.com/v1", "model": "claude-sonnet-5-6"}}
    assert request["key"] == "sk-claude" and "A gothic land" in asked and "Counts are vampires" in asked, asked
    assert "Thorin: 0: You enter" in asked and "<existing_pages>\nStrahd\n" in asked, asked
    print(json.dumps({"report": "progress", "text": "Summarising", "done": -1.0}), flush=True)
    time.sleep(0.5)
    with open(os.path.join(request["session"], "summary.md"), "w") as file:
        file.write("They met [[Strahd]].")
    print(json.dumps({"report": "finished"}), flush=True)
    sys.exit()
assert request["key"] == "sk-secret" and "sk-secret" not in str(sys.argv), "wrong key"
assert request["engine"] == {"online": {"url": "https://api.groq.com/openai/v1", "model": "whisper-large-v3-turbo"}}
print(json.dumps({"report": "progress", "text": "Transcribing", "done": 0.5}), flush=True)
time.sleep(1.2)
words = "You enter a dark hall, and something large moves behind the pillars. What do you do?"
lines = [{"start": i / 10, "end": i / 10 + 0.1, "speaker": ("Ben", "Ana")[i % 2], "text": f"{i}: {words}"} for i in range(40)]
with open(os.path.join(request["session"], "transcript.json"), "w") as file:
    json.dump({"model": "a test", "lines": lines}, file)
print(json.dumps({"report": "finished"}), flush=True)
