# WavPack for Popamp

A [Popamp](https://github.com/popamp/popamp) decoder plug-in: it plays
WavPack (`.wv`) files, lossless and hybrid, with their APEv2 tags.
Decoding is
[symphonia-codec-wavpack](https://crates.io/crates/symphonia-codec-wavpack),
in pure Rust, so the plug-in is one WebAssembly module with nothing to
install beside it.

`src/track.rs` is the decoding, tested natively against the WAVs the
test files were packed from. `src/blocks.rs` reads the file's blocks and
finds a seek's block by bisecting the file, so seeking in a whole-album
rip costs a few reads, not a pass over the album. `src/input.rs` reads
the file from the player piece by piece, and `src/lib.rs` has the calls
`open_file`, `decode` and `seek`, described in
[popamp-plugin-api](https://github.com/popamp/popamp-plugin-api) (API
1.1). It needs no permissions: it reads the file it plays and nothing
else.

## Install

You need Popamp Plus, the build with plug-ins, 0.9.0 or newer. With any
build with plug-ins (`cargo build --release --features plugins`), clone
it into Popamp's plug-ins folder:

```sh
git clone https://github.com/popamp/plugin-wavpack ~/.local/share/popamp/plugins/wavpack
```

The folder must be called `wavpack`, the plug-in's id. Then in Popamp:
Options > Plug-ins…, tick WavPack and press OK. `.wv` files then open
like any other, in folders, playlists and CUE sheets, a sheet kept in
the file's CUESHEET tag included.

To update: `git pull` in that folder.

## What it plays

8 to 32-bit integer and 32-bit float files, mono, stereo or more
channels (of which the first two are played), lossless or hybrid.
Seeking lands on the exact sample. Not played: DSD files in WavPack's
compressed modes, and the `.wvc` correction file of a hybrid file (the
`.wv` alone plays, at its lossy quality).

## Build

```sh
rustup target add wasm32-unknown-unknown   # once
./build.sh                                 # writes plugin.wasm
cargo test                                 # the decoding, natively
```

`plugin.wasm` is committed, so cloning the repository installs a working
plug-in; rebuild it with `./build.sh` whenever `src/` changes.

The test files in `tests/fixtures` are test tones and noise made with
FFmpeg's `lavfi` sources, packed with its WavPack encoder.

## Licence

MIT or Apache-2.0, at your choice. symphonia-codec-wavpack, built into
`plugin.wasm`, is under the Mozilla Public License 2.0 (its source files
and its LICENSE say so), whose source is on crates.io.
