# PnP Recorder

Record your pen-and-paper sessions on Linux, and review them afterwards. Every
source gets its own track: your microphone, Discord, other apps and, with the
included Discord bot, **every player separately**.

It turns recordings into transcripts, summaries and pages for your campaign in Obsidian, so
the audio can be deleted once it's written down.

![The Record tab during a session](docs/images/record.png)

**The [wiki](https://github.com/Kyuhunter/PnP-Recorder/wiki) explains every feature with pictures.**

Written in Rust and light on memory: about 25 MB while recording two sources.

> **Tell everyone at the table that you're recording.** In many places you need
> their permission.

## Features

**Record**
- Pick any mix of applications, microphones and outputs, each with a level meter.
- **Sound check** listens for ten seconds without recording anything, and tells you which sources are silent, too
  quiet or distorted.
- Tracks are saved as lossless FLAC and stay aligned, even if an app or a device
  goes away and comes back.
- Organise sessions into campaigns. They are named and numbered for you, like
  `Curse of Strahd #12 - 2026-12-24`.
- Press Ctrl+M to mark a moment, pause for breaks, and write quick notes with the time.
- Use shortcuts in every program for notes, markers, pausing and looking up a page.
- Get a warning, also on the desktop, if a source stays silent or a device is unplugged while recording.
  Choose the time in the settings, or turn it off. "Silent" means no sound at all, not just nobody talking.
- Let old audio be deleted automatically: after some days, or when a campaign has more
  than a number of sessions. Notes and transcripts stay, and the audio goes to the trash.
  Audio without a transcript is kept unless you choose otherwise. This is off until you turn it on, and you can protect single
  sessions, which then show a lock in the list.
- Decide with one slider where models may run: worldwide, in the EU, in Germany or only on this computer.
- Encrypt the audio, so that copies of the files are useless without your key. Off by default.

**Review**
- Zoomable waveforms, with volume and mute for each track.
- Playback from 0.75× to 2×, markers and notes.
- Click a track's name to change it. Discord and device names are only the default. Transcripts
  follow, and new sessions use the name you gave last, first of all in the same campaign.
- Enter the character next to the player's name, and tick **GM** for the game master. Transcripts then only use
  the character's name, or "GM". Models learn who plays whom, in case a player's name is used at the table, and so do notes
  and `/recap`. New sessions of the same campaign remember it.
- When the game master speaks as an NPC, the transcript says so, like "GM as Ilse". A language model finds these lines when
  you summarise the session. If it got one wrong, click **Correct…** next to the line.
- Export the mix as MP3, Opus or FLAC.
- See who spoke for how long, even after the audio is deleted.
- Turn a session into text, with a model on your computer or an online service.
- Summarise it with your own instructions, and approve what players get to see.
- Let the app transcribe, summarise and look for page updates by itself after each recording. This is off until
  you turn it on in the settings. If you close the app, it goes on when you open it again.

![The Review tab with a transcript](docs/images/review.png)

**Your campaign**
- Notes for every session in Obsidian, with pages for characters and places and a list of open threads.
  The app suggests updates, and you decide.
- Import old notes, and let a model sort them into pages if you like.
- Ask questions about everything that happened.
- A recap to read aloud, the story of the whole campaign so far, and a private page to prepare the next session.
- Uncertain passages and misheard names of a transcript to check, as long as there is audio, with a second opinion from a better model.
- An exact search through all transcripts, summaries, notes and pages.
- Players can use `/summary`, `/ask`, `/recap` and `/note` in Discord. They only learn what you approved or shared. `/privacy` shows them where their voices and texts go.
- A backup of all text in a second folder.

![Questions about a campaign](docs/images/ask.png)

## Requirements

- Linux with PipeWire and a Wayland desktop. Developed on Fedora with KDE.
- PipeWire's command line tools (`pw-record`, `pw-play`, `pw-link`, `pw-dump`)
- `ffmpeg`, for exporting
- A current stable [Rust](https://rustup.rs), for building
- For the bot: the Opus library and `secret-tool`, which also stores API keys
- For transcribing on your computer: `cmake`, a C++ compiler and `curl`

On Fedora:

    sudo dnf install pipewire-utils ffmpeg-free opus libsecret cmake gcc-c++

## Install

    git clone https://github.com/Kyuhunter/PnP-Recorder.git
    cd PnP-Recorder
    ./install-launcher.sh

This builds the recorder and its helper programs, puts them in `~/.local/bin` and adds
**PnP Recorder** to your application menu. The first build takes several minutes.

## The Discord bot

Discord mixes all voices together before they reach your computer. To get one track
per player, a bot has to be in the call. You run it yourself, so the audio goes
straight to your computer and to no other service.

It works in server voice channels, not in direct or group calls. Discord doesn't
officially document how bots receive audio, so an update may break it.

### Set up once

Open the settings with the gear in the top right corner and click **Set up…** under **Discord bot**. It takes you through this:

1. Create an application in Discord's developer portal. On its **Bot** page, click
   **Reset Token** and copy the token. The bot needs no privileged intents.
2. Paste the token into the dialog. It is checked and kept in your password store.
3. Click **Add to a server…**, for which you need the "Manage Server" permission, or send the
   link to someone who has it.

Never share the token. Anyone who has it can control your bot.

### Use

Under **Discord** on the Record tab, choose **Each player on their own track** and
the voice channel. When you press Record, the bot joins the call, which takes a few seconds.
It has `[REC]` in its name while it records.

- Each campaign remembers its voice channel. If that channel is gone, you are asked to
  choose one.
- Each player's track starts when they first speak. Rejoining continues it.
- If the bot fails during a session, you get a warning and can switch to **Everyone on
  one track** for the rest of the call.
- Your own track is muted if a microphone is recorded too. The app takes the bot's owner for you. If someone else
  records, choose **Your account** in the settings, under **Discord bot**. Everyone who is in a voice channel is listed
  there while the bot is chosen on the Record tab.

The bot also works without the recorder's window:

    pnp-bot --minutes 35      # choose a channel; Ctrl+C stops early
    pnp-bot --help

## Your name

Enter **Your name** in the settings, so that transcripts and summaries call you by it. It's used for your microphone
in new recordings, if you record only one, and players see it in `/privacy`. Whoever records doesn't have to be the
game master. If it's empty, your microphone gets your Discord name if the bot records you too, or else the name
of the device. A name you give a track on the Review tab comes first.

## Privacy levels

The slider at the top of the settings decides where speech and language models may run:

| Level | Services set up for you |
|---|---|
| **Worldwide** (at first) | all of them, including Claude, OpenAI and Groq |
| **EU only** | Mistral, STACKIT (texts only; runs in Germany and Austria), IONOS |
| **Germany only** | IONOS |
| **This computer only** | whisper.cpp for speech, [Ollama](https://ollama.com) for texts |

A service that isn't allowed gets nothing: no transcripts, summaries, page updates or questions, not even in
automatic steps or for players in Discord. The app never switches to another service by itself.

- The levels follow what the services wrote in their documentation in December 2026; the app can't check it. Mistral
  hosts data in the EU by default, but says that some features may transfer it elsewhere for a time.
- The app doesn't know where addresses under **Other…** are, so these only work with **Worldwide**. Exceptions are
  addresses on this computer, and `eu.api.openai.com` for projects that OpenAI has approved for processing in the EU.
- Ollama can pass requests on to its own servers. The app recognises such models by names that end in `cloud`, but not
  if you gave them another name.
- Players can check the level with `/privacy` in Discord.
- **The slider isn't about Discord.** Calls, commands and what the bot posts always go through Discord's servers.
- It applies to what you start from then on, not to what was sent before.

## Transcripts

On the Review tab, open **Transcript** and click **Transcribe…**. Every track is transcribed on its own, so
the transcript shows who said what. Click a line to hear it. Muted tracks are left out.
Choose the model, the service and the language in the settings. Empty the **Model** field to see which models a service has. The language is German at first.

**On this computer:** the audio stays with you. Install the speech engine
([whisper.cpp](https://github.com/ggml-org/whisper.cpp)) once:

    ./install-local-transcription.sh

The app downloads the model you choose when you first use it. On a laptop without a
graphics card, the fast model needs roughly a quarter to a half of the speaking time, and the accurate
one longer than the session took. The fast model uses about 350 MB of memory, the accurate one 750 MB,
only while it works.

**With an online service:** everyone's voices are sent to the service you choose, and it
may charge you. Ask your players first. OpenAI, Groq, Mistral and IONOS are set up for you. **Other…**
takes any service with an OpenAI-compatible interface. You need an API key. Enter
it in the settings; it is kept in your password store.

If a transcription is interrupted, start it again with the same settings and it
continues where it stopped.

Names of players, characters and pages are given to the model as hints, so that it can spell them right.
If something is still wrong, click **Correct…** in a line, or **Replace…** to change a word in the whole
session, and in its summary too if you want. These corrections stay if you transcribe again.

## Summaries

Once a session has a transcript, open **Summary** on the Review tab and click **Summarise…**.
You decide what the language model is told:

- **About the campaign:** its game system, setting and who plays whom. Enter this once for each
  campaign with **Edit…** on the Record tab. You can also rename the campaign there. If you use notes, `[[Page]]` includes the text of a page.
- **What the summary should contain:** your instructions, remembered for all campaigns.
- **The system prompt**, in the settings: how to write summaries in general.

It also gets your notes and markers and, if you like, the summary of the session before. You
can edit the result.

Choose the service in the settings. Claude, OpenAI, Groq, Mistral, IONOS and STACKIT are set up for you and need an API key. They receive the text, but no
audio. Ask your players first. To keep everything on your computer, use
[Ollama](https://ollama.com). A long session needs a model with a large context (try
`OLLAMA_CONTEXT_LENGTH=65536`), which takes several GB of memory.

## Notes in Obsidian

In the settings, choose a folder under **Notes in Obsidian**, preferably one of its own. Open it in [Obsidian](https://obsidian.md) with **Open folder as vault**.

    Curse of Strahd/
      Curse of Strahd.md        links to all sessions
      Sessions/                 a note for each session: players, summary, notes, markers
      Characters/, Places/, Factions/, Items/, Lore/
      Open threads.md           quests, promises and mysteries
      Strahd.md, Barovia.md …   your own pages, in any folders you like

**Create structure** in the settings sets this up for all campaigns. It only adds what is missing, so you can use it
again for new campaigns. New pages then go to the folder that fits. Without these folders, they go to the campaign's folder.

- The app only updates its own text, between two `%% PnP Recorder %%` lines. As soon as you change
  something there, it leaves that text alone. A new summary is then added below.
- You can move and rename notes within the campaign's folder. Deleted notes stay deleted.
- The names of your pages help the transcription to spell them right.
- Transcripts stay in the session's folder. Notes are not encrypted.
- Sessions without a campaign get no note. **Move…** on the Review tab puts a session into a campaign
  or into another one, and its note follows.

### Importing old notes

**Import…** under **Old notes** in the settings turns files you already have into pages of a campaign: Markdown (also
a whole folder or vault), text, Word (`.docx`), LibreOffice (`.odt`) and PDF. Word and LibreOffice files need the
program `unzip`, PDF files `pdftotext` from poppler. You see a list first and choose what is imported and into which folder.

- Your files stay as they are, and existing pages aren't changed. If a name is taken, the new page gets a number.
  Importing the same notes twice adds nothing.
- One long file can become a page for every section.
- Pages marked as private stay private, also when they are split. **Mark all as private** keeps everything you import
  from language models. Otherwise, parts of these pages can be sent to the service you chose for summaries.
- **Let a model sort them…** sends the ticked notes to the service for summaries instead, which collects what they say
  about each character, place, faction and so on. You decide about each suggested page. Private notes are not sent.
- Pictures, tables' layout and other formatting aren't imported.

### Keeping pages up to date

![Suggestions for pages and open threads](docs/images/pages.png)

**Update pages…** next to a session's summary asks the model what is new about characters, places, factions,
items and lore. It gets the text of the pages that came up in the session. You see every
suggestion, can change it and choose what is added. Texts are only added at the end of a page, under a link to
the session; nothing is changed or removed.

It also keeps a list of **open threads**, such as quests, promises and mysteries, on the page `Open threads.md`.
New ones are added as `- [ ]`, and settled ones are ticked off with a note on how they ended, again only if you
agree. You can rename the page and add lines of your own.

To keep secrets from the service, give a page the property `private: true` or the tag
`private` or `secret`, or put text between `%%`.
This doesn't apply to pages that you include with `[[Page]]` yourself.

## While you play

- **Pause** leaves a break out of all tracks, including the players' tracks from the bot. The place is marked
  with "Break". A reminder appears every 15 minutes until you go on.
- **Notes:** type into the field at the bottom and press Enter. The line is added to the session's notes with
  the time, and helps the summary later. **Add marker** marks the moment in the recording instead.

### Categories and private notes

Give a note a category, such as Character or Quest, and tick **Only in Obsidian** to keep it
to yourself. Both are tags at the end of the line, so you can also type them:

```
- 0:12:04 Ireena asked for help #character
- 0:14:30 She is lying #character #private
```

Lines with `#private` or `#secret`, and everything indented below them, stay in the app, in
Obsidian and in the text backup. They are never sent to a language model or to Discord.
Everything else is material for the summary. In the settings, you can make whole categories
private by default.

### Shortcuts in every program

These work while a game or browser is in front. Except for looking something up, PnP Recorder has to be open:

| Keys | Command | |
|---|---|---|
| Meta+Shift+N | `pnp-recorder note` | opens a small window for a note or marker; it gets the time when you pressed the keys |
| Meta+Shift+F | `pnp-recorder lookup` | finds a page of the campaign as you type; also works while the app is closed |
| Meta+Shift+M | `pnp-recorder marker` | adds a marker |
| Meta+Shift+P | `pnp-recorder pause` | pauses, or goes on |
| none yet | `pnp-recorder record` | starts or stops recording |

In KDE, `install-launcher.sh` sets them up, and you can change them in the system settings under **Shortcuts**. On other desktops,
add shortcuts for these commands by hand.

## Summaries and questions in Discord

1. In the settings, tick **Take commands and post summaries** under **Discord bot**.
2. The bot needs **View Channel** and **Send Messages** in the channel. New invitations
   include that; otherwise add it in the channel's permissions.
3. Click **Edit…** next to the campaign and choose the channel.

Check a summary on the Review tab and click **Approve and post**. If the bot isn't connected,
it is posted later. Any change to the summary needs a new
approval. The same goes for notes: what you change later stays hidden until you approve it.

The bot also tells players in that channel when a recording of the call starts and stops. You can turn that off in the
settings. If a message can't be sent, you are asked to tell them yourself.

In that channel, players can use `/summary`, for the latest approved summary or the one of a
certain session, `/ask`, and `/recap`, which tells what their own character did and promised. Only the one who
used it sees the recap. It uses the character you entered next to the player's name on the Review tab, or else
lines such as "Ben plays Thorin" in **Who plays whom**, where Ben
is the name you gave the player or the one in Discord. The app has to be open. Answers come from a language model, which
for these questions only gets:

- approved summaries, and approved notes of those sessions that aren't private
- pages with the property `shared: true` that aren't private

It doesn't get transcripts, the description of the campaign or anything else. You can limit
the number of questions per day, because each one costs a little. One person can ask a third
of them.

With `/note`, players send a note for the session. It waits on the session's **Notes** tab until you add or drop it, and nothing
else uses it before.

`/privacy` shows how the app is set up right now: the privacy level, whether a recording is running, who makes transcripts
and summaries, whether new audio is encrypted, and when it's deleted. Only the one who used it sees the reply. It costs
nothing and involves no model. Addresses you entered under **Other…** are only called "another service".

## Checklist and auto mode

![The steps after a session](docs/images/steps.png)

**Steps** on the Review tab shows what there is to do after a session, what is done, and what comes next: enter who played whom,
transcribe, check, summarise, approve and update your pages. Most steps can be skipped.

**Auto mode…** does everything that needs no decision: it transcribes, summarises and looks for news about your pages. In the
settings, it can start after every recording. Nothing is approved, posted or added to your pages before you have looked at it.

## Checking a transcript

![Checking an uncertain passage](docs/images/passage.png)

Below a transcript, the app tells how many names and uncertain passages there are to check. **Check…** first lists words that
resemble a name from your pages or campaign, such as "Strad" and "Strahd". Then it plays the passages that the speech model
was least sure about, up to 40, so that you can correct them. Do this before the audio is deleted. Uncertain passages are only
known for models on this computer and for services that tell how sure they are, such as Groq.

**Second opinion…** lets the accurate model listen to the uncertain passages on this computer. Where it hears the same, the mark goes
away. Otherwise, **Check…** shows both versions. On a laptop with 12 cores, it took about 20 seconds per passage. In the settings, you can have this done after every transcription.

## Search

![Search for a word](docs/images/search.png)

The **Search** tab (Ctrl+F) shows every place in transcripts, summaries, notes, markers and your pages that contains certain words.
Click one to open it. This needs no language model, and nothing leaves your computer. Private notes and pages are found too.

## The story so far

**Story so far…** on the Record tab tells the whole campaign in one text, made from all summaries. After new sessions, bring it
up to date. With a notes folder, it is also a page there. Another page, **NPCs**, lists whom the game master has spoken as, and
in which sessions.

## Previously on…

![A recap to read aloud](docs/images/recap.png)

**Previously on…** on the Record tab writes a short recap to read aloud before you start. It is made from the campaign's
latest three summaries, and also uses the open threads and what you entered about the campaign. The model is told not to reveal
anything from those two that the players don't know, but check the text before you read it out. You can change it, and wish for a style or length.

## Preparing a session

**Prepare…** on the Record tab writes down where the group is, which threads, characters and places are likely to
matter, what was promised, and a few ideas. It uses the latest three summaries, your notes from the latest session,
the open threads and the pages that came up. Private notes and pages are left out, so check them yourself. **Save as
a private page** puts the text into the folder `Preparation` of the campaign; players and language models never get it.

## Questions about a campaign

On the **Ask** tab, ask things like "What did we promise Ireena?". The app searches the campaign's
pages, summaries, notes and transcripts on your computer, and sends the parts that fit best to the service
chosen for summaries, together with what you entered about the campaign. Below each answer, you see how
much it looked at. Private pages and text between `%%` are left out here too.

The search compares words, and finds them in compounds and other forms too: "Mühle" also finds "Wassermühle". Once
there is more material than fits into one question, the service is first asked for related words to search for, so
"betrayed" can also find "sold us out". It gets the question, the one before it with its answer, and the names of
your pages for that. This is a second, small request per question, also for `/ask`.

Answers can be wrong or incomplete, so check what matters. Conversations are not saved.

## Corrections

**Correct…** and **Replace…** in a transcript fix misheard names. Replaced words are remembered for the campaign and
corrected in its future transcripts too, unless you untick that. The list is under **Edit…** next to the campaign.

## Costs

Before something is sent to an online service, the app shows roughly what it will cost. The settings show what was
spent this month, last month and in total. This is calculated from what the services report and the list prices in
`src/costs.rs`, so the actual bills may differ.

## Backup

Under **Text backup** in the settings, choose a second folder. Transcripts, summaries, notes and markers of all
sessions are copied there within about a minute after they change, and so are the pages of your campaigns and what
you entered about them, but no audio or pictures. Other folders among your notes are not copied. Nothing is ever deleted from the
backup, even if you delete a session. To restore a session, copy its folder back.

## Encryption

Turn it on under **Encryption** in the settings. New recordings then can't be played by other
programs, and existing ones can be converted, in both directions.

- Only audio is encrypted (XChaCha20-Poly1305). Names, notes, markers, transcripts and the
  drawn waveforms can still be read.
- The key is in your system's password store, where other programs may be able to read it while
  the store is unlocked, or in 1Password, which asks you to approve. For 1Password, install its
  command line tool `1password-cli` and turn on **Integrate with 1Password CLI** under
  **Settings > Developer**.
- **Save the recovery key outside your computer.** If you lose it and the stored key,
  nobody can restore the recordings. On another computer, add it with **Add a recovery key…**.
- Exported files are not encrypted, and online transcription services get to hear the audio.
- Converting deletes the plain originals, but they may survive in backups, in the trash or as
  traces on the disk.

## Where things are

Each session is a folder in `~/Music/PnP Sessions`, or wherever you choose:

| File | Contents |
|---|---|
| `*.flac` | one track each, 48 kHz stereo |
| `*.pnpa` | the same, encrypted |
| `*.peaks` | data for drawing the waveforms |
| `session.json` | title, campaign, notes, markers and mix |
| `report.json` | the bot's log, with any lost audio |
| `summary.md` | the summary |
| `transcript.txt`, `transcript.json` | the transcript, for you and for the app |

Audio is written as it arrives, so a crash loses at most about the last second.
Settings are in `~/.config/pnp-recorder/settings.json`, and the costs next to it in `costs.jsonl`.

## Development

| Path | Contents |
|---|---|
| `src/`, `ui/` | the recorder, with a [Slint](https://slint.dev) interface |
| `bot/` | the bot, a separate program that the recorder starts when needed |
| `transcribe/` | makes transcripts and summaries, also a separate program |
| `src/notebook.rs`, `src/summary.rs` | notes for Obsidian, and what the language model is told |
| `src/vault.rs` | encryption and its file format |
| `src/bot.rs`, `src/transcript.rs` | the messages between them |

    cargo test --profile quick --workspace   # includes calls on a simulated Discord
    tests/clicks.sh                          # clicks through the real window
    tests/e2e.sh                             # records silent test devices; close Discord first
    docs/screenshots.sh                      # makes the pictures in docs/images, with an invented campaign

## License

[GPL-3.0-only](LICENSE)
