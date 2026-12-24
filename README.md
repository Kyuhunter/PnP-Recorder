# PnP Recorder

Record your pen-and-paper sessions on Linux, and review them afterwards. Every
source gets its own track: your microphone, Discord, other apps and, with the
included Discord bot, **every player separately**.

Written in Rust and light on memory: about 25 MB while recording two sources.

> **Tell everyone at the table that you're recording.** In many places you need
> their permission.

## Features

**Record**
- Pick any mix of applications, microphones and outputs, each with a level meter.
- Tracks are saved as lossless FLAC and stay aligned, even if an app or a device
  goes away and comes back.
- Organise sessions into campaigns. They are named and numbered for you, like
  `Curse of Strahd #12 - 2026-12-24`.
- Press Ctrl+M to mark a moment.

**Review**
- Zoomable waveforms, with volume and mute for each track.
- Playback from 0.75× to 2×, markers and notes.
- Export the mix as MP3, Opus or FLAC.

## Requirements

- Linux with PipeWire and a Wayland desktop. Developed on Fedora with KDE.
- PipeWire's command line tools (`pw-record`, `pw-play`, `pw-link`, `pw-dump`)
- `ffmpeg`, for exporting
- A current stable [Rust](https://rustup.rs), for building
- For the bot: the Opus library and `secret-tool`

On Fedora:

    sudo dnf install pipewire-utils ffmpeg-free opus libsecret

## Install

    git clone https://github.com/Kyuhunter/PnP-Recorder.git
    cd PnP-Recorder
    ./install-launcher.sh

This builds the recorder and the bot, puts both in `~/.local/bin` and adds
**PnP Recorder** to your application menu. The first build takes several minutes.

## The Discord bot

Discord mixes all voices together before they reach your computer. To get one track
per player, a bot has to be in the call. You run it yourself, so the audio goes
straight to your computer and to no other service.

It works in server voice channels, not in direct or group calls. Discord doesn't
officially document how bots receive audio, so an update may break it. Record the
Discord app as well, as a backup.

### Set up once

1. Create an application in the
   [Discord developer portal](https://discord.com/developers/applications). On its
   **Bot** page, click **Reset Token** and copy the token. The bot needs no
   privileged intents.
2. Save the token in your password store:

       pnp-bot token

3. Add the bot to your server, for which you need the "Manage Server" permission:

       pnp-bot invite

Never share the token. Anyone who has it can control your bot.

### Use

Tick **Record each player separately** on the Record tab and choose the voice
channel. When you press Record, the bot joins the call, which takes a few seconds.
It has `[REC]` in its name while it records.

- Each player's track starts when they first speak. Rejoining continues it.
- If you also record the Discord app, that mixed track is muted in Review, so that
  nobody is heard twice. If the bot fails, it's the players' tracks that are muted.
- The bot owner's track is muted if a microphone is recorded too.

The bot also works without the recorder's window:

    pnp-bot --minutes 35      # choose a channel; Ctrl+C stops early
    pnp-bot --help

## Where things are

Each session is a folder in `~/Music/PnP Sessions`, or wherever you choose:

| File | Contents |
|---|---|
| `*.flac` | one track each, 48 kHz stereo |
| `*.peaks` | data for drawing the waveforms |
| `session.json` | title, campaign, notes, markers and mix |
| `report.json` | the bot's log, with any lost audio |

Audio is written as it arrives, so a crash loses at most about the last second.
Settings are in `~/.config/pnp-recorder/settings.json`.

## Development

| Path | Contents |
|---|---|
| `src/`, `ui/` | the recorder, with a [Slint](https://slint.dev) interface |
| `bot/` | the bot, a separate program that the recorder starts when needed |
| `src/bot.rs` | the messages between the two |

    cargo test --profile quick --workspace   # includes calls on a simulated Discord
    tests/clicks.sh                          # clicks through the real window
    tests/e2e.sh                             # records silent test devices; close Discord first

## License

[GPL-3.0-only](LICENSE)
