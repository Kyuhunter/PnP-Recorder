#!/bin/sh
# Builds whisper.cpp's server, which PnP Recorder uses to transcribe on this computer.
# Needs cmake and a C++ compiler. The speech models are downloaded by the app.
set -e
version=1.9.6
sha256=7ab15dc88022d2425ad94dcffd8abbf1b6d7018089b4e48d6b40780738e0b445
target="${XDG_DATA_HOME:-$HOME/.local/share}/pnp-recorder/whisper-server"
for tool in cmake c++ curl; do
    command -v "$tool" > /dev/null || { echo "Please install $tool first."; exit 1; }
done
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
echo "Downloading whisper.cpp $version"
curl -fsSL -o "$work/source.tar.gz" "https://github.com/ggml-org/whisper.cpp/archive/refs/tags/v$version.tar.gz"
echo "$sha256  $work/source.tar.gz" | sha256sum -c --quiet
mkdir "$work/source"
tar xzf "$work/source.tar.gz" -C "$work/source" --strip-components=1
echo "Building it, which takes a few minutes"
if ! { cmake -S "$work/source" -B "$work/build" -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
        -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_EXAMPLES=ON -DWHISPER_SDL2=OFF &&
    cmake --build "$work/build" --target whisper-server -j "$(nproc)"; } > "$work/log" 2>&1; then
    tail -n 30 "$work/log"
    exit 1
fi
install -Dm755 -s "$work/build/bin/whisper-server" "$target"
echo "Installed. PnP Recorder can now transcribe on this computer."
