# holo-manga-torrentio

An optional add-on for Holo Manga. It lists anime from public catalogues and plays a torrent's video while it is still downloading, through one local http interface that the app calls. It is a separate program (a `.so` on Android, an executable on computers); the app does not contain any torrent code.

## Parts

- `engine/`: the torrent engine (librqbit) with reading a file while it downloads, and file names every platform accepts.
- `catalog/`: turns Kitsu and Torrentio answers into the app's own JSON shapes.
- `service/`: the local http interface, the range server, the self-cleaning store and the settings.

## Build

Needs Rust (edition 2024).

- Computers: `tools/build-all.sh linux` (or `windows`, using cargo-xwin, or `mac`, built on a Mac).
- Android: `tools/build-all.sh android` (needs cargo-ndk and the Android NDK).

## Test

`cargo test --workspace`. The tests use local seeders and recorded answers only; they never touch the real services.

`tools/check.sh <path to the built program>` calls the real Kitsu and Torrentio catalogues once, by hand, and prints a short summary. It starts no torrent.

## Licence

MIT, see `LICENSE`. `vendor/librqbit` is a copy of the librqbit 9.1.0 library under its own licence (see `vendor/librqbit/LICENSE`) with one change.
