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
EOF
echo "Installed. Find PnP Recorder in your application menu."
