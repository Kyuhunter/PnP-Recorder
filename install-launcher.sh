#!/bin/sh
# Builds PnP Recorder and its helper programs, and adds the recorder to your application menu.
set -e
cd "$(dirname "$(readlink -f "$0")")"
PATH="$PATH:$HOME/.cargo/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
cargo build --release --workspace
install -Dm755 target/release/pnp-recorder "$HOME/.local/bin/pnp-recorder"
install -Dm755 target/release/pnp-bot "$HOME/.local/bin/pnp-bot"
install -Dm755 target/release/pnp-transcribe "$HOME/.local/bin/pnp-transcribe"
install -Dm644 ui/icon.svg "$data/icons/hicolor/scalable/apps/pnp-recorder.svg"
mkdir -p "$data/applications"
cat > "$data/applications/pnp-recorder.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=PnP Recorder
Comment=Record and review tabletop sessions
Exec="$HOME/.local/bin/pnp-recorder"
Icon=pnp-recorder
Categories=AudioVideo;Audio;Recorder;
Actions=note;lookup;marker;pause;record;

[Desktop Action note]
Name=Quick Note
Exec="$HOME/.local/bin/pnp-recorder" note
X-KDE-Shortcuts=Meta+Shift+N

[Desktop Action lookup]
Name=Look Something Up
Exec="$HOME/.local/bin/pnp-recorder" lookup
X-KDE-Shortcuts=Meta+Shift+F

[Desktop Action marker]
Name=Add Marker
Exec="$HOME/.local/bin/pnp-recorder" marker
X-KDE-Shortcuts=Meta+Shift+M

[Desktop Action pause]
Name=Pause or Resume Recording
Exec="$HOME/.local/bin/pnp-recorder" pause
X-KDE-Shortcuts=Meta+Shift+P

[Desktop Action record]
Name=Start or Stop Recording
Exec="$HOME/.local/bin/pnp-recorder" record
EOF
# KDE then sets up the shortcuts at once.
if command -v kbuildsycoca6 > /dev/null; then kbuildsycoca6 > /dev/null 2>&1 || true; fi
echo "Installed. Find PnP Recorder in your application menu."
