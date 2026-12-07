#!/usr/bin/env bash
# Builds the add-on's service for one platform.
#   tools/build-all.sh android   -> target/aarch64-linux-android/release/libholo_torrentio_service.so
#   tools/build-all.sh linux     -> target/release/holo-torrentio-service
#   tools/build-all.sh windows   -> target/x86_64-pc-windows-msvc/release/holo-torrentio-service.exe
#   tools/build-all.sh mac       -> built on a Mac over ssh, copied back to dist/mac/holo-torrentio-service
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
# The Mac that builds the macOS file: set MAC_HOST to its ssh address (user@host).
mac_host=${MAC_HOST:-}

case "${1:-}" in
android)
    export ANDROID_NDK_HOME=${ANDROID_NDK_HOME:-$HOME/Android/Sdk/ndk/28.2.13676358}
    cargo ndk -t arm64-v8a build --release -p holo-torrentio-service --lib
    ls -l target/aarch64-linux-android/release/libholo_torrentio_service.so
    ;;
linux)
    cargo build --release -p holo-torrentio-service --bin holo-torrentio-service
    ls -l target/release/holo-torrentio-service
    ;;
windows)
    cargo xwin build --release --target x86_64-pc-windows-msvc -p holo-torrentio-service --bin holo-torrentio-service
    ls -l target/x86_64-pc-windows-msvc/release/holo-torrentio-service.exe
    ;;
mac)
    [ -n "$mac_host" ] || { echo "set MAC_HOST to the ssh address of the Mac that builds" >&2; exit 2; }
    ssh -o BatchMode=yes -o ConnectTimeout=10 "$mac_host" 'mkdir -p ~/src/holo-manga-torrentio'
    rsync -rlz --checksum --delete --exclude target --exclude .git --exclude dist ./ "$mac_host:src/holo-manga-torrentio/"
    ssh -o BatchMode=yes "$mac_host" 'source ~/.cargo/env && cd ~/src/holo-manga-torrentio && cargo build --release -p holo-torrentio-service --bin holo-torrentio-service && codesign --force --sign - target/release/holo-torrentio-service && ls -l target/release/holo-torrentio-service'
    mkdir -p dist/mac
    rsync -z "$mac_host:src/holo-manga-torrentio/target/release/holo-torrentio-service" dist/mac/
    ;;
*)
    echo "usage: $0 {android|linux|windows|mac}" >&2
    exit 2
    ;;
esac
