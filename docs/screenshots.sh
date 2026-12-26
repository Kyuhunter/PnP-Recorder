#!/bin/bash
# Makes the pictures in docs/images. Shows the window for a moment; records nothing.
set -eu
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -r "$work"' EXIT
mkdir -p "$work/bin" "$work/config/pnp-recorder" "$work/library" docs/images
# Your password store, bot and trash have nothing to do with this.
for program in secret-tool op gio notify-send pw-play; do
    printf '#!/bin/sh\nexit 1\n' > "$work/bin/$program"
    chmod +x "$work/bin/$program"
done
ffmpeg -nostdin -loglevel error -f lavfi -i anullsrc=r=48000:cl=stereo -t 5 -sample_fmt s16 "$work/silence.flac"
cargo build -q --profile quick --example screenshots
export DEMO="$work" XDG_CONFIG_HOME="$work/config" PNP_SOCKET="$work/socket" PNP_BOT=/bin/false PNP_TRANSCRIBE=/bin/false
PATH="$work/bin:$PATH" timeout 30 target/quick/examples/screenshots
for file in "$work"/*.ppm; do
    ffmpeg -nostdin -loglevel error -y -i "$file" -compression_level 9 "docs/images/$(basename "$file" .ppm).png"
done
