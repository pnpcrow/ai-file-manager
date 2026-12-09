# Third-party notices

AI File Manager ships the following third-party assets inside the program. Each one
keeps its own licence; the full licence texts are in the files named below and are
also shown in the app under **Settings → Open-source notices**.

## Pretendard (interface font)

- Files: `assets/fonts/Pretendard-Regular.otf`, `assets/fonts/Pretendard-SemiBold.otf`
  (Pretendard 1.3.9, unmodified)
- Copyright (c) 2021, Kil Hyung-jin (https://github.com/orioncactus/pretendard),
  with Reserved Font Name Pretendard.
- Licence: SIL Open Font License, Version 1.1. Full text: `assets/fonts/OFL.txt`
- Source: https://github.com/orioncactus/pretendard/releases/tag/v1.3.9

## Lucide (interface icons)

- Files: 81 SVG icons in `assets/icons/lucide/` (Lucide 1.66.0, unmodified)
- Copyright (c) 2026 Lucide Icons and Contributors. Licence: ISC License.
- These icons are derived from the Feather project and are also under the MIT
  License, Copyright (c) 2013-present Cole Bemis: arrow-left, arrow-right, arrow-up,
  check, chevron-down, chevron-left, chevron-right, chevron-up, download,
  external-link, hash, info, lock, minus, monitor, moon, music, plus, search, square,
  trash-2, x.
- Full text of both licences: `assets/icons/lucide/LICENSE`
- Source: https://lucide.dev

## egui default fonts (monospace text, symbols and emoji)

The egui toolkit embeds these fonts; the app uses them as fallbacks behind Pretendard.
Full texts: `assets/licenses/egui_default_fonts/`.

- Hack: Copyright 2018 Source Foundry Authors, MIT License; based on DejaVu Sans
  Mono, whose changes were committed to the public domain, and on Bitstream Vera
  Sans Mono, Copyright 2003 Bitstream, Inc., Bitstream Vera License
  (`Hack-Regular.txt`: Hack's upstream licence file, with the MIT text, the DejaVu
  public-domain notice and the full Bitstream Vera License)
- Ubuntu Light: Ubuntu Font Licence 1.0 (`UFL.txt`)
- Noto Emoji: SIL Open Font License 1.1 (`OFL.txt`)
- emoji-icon-font: Copyright (c) 2014 John Slegers, MIT License
  (`emoji-icon-font-mit-license.txt`)

## App icon

The app icon (`assets/icon/app-icon.svg` and the PNG and ICO files made from it) is
original artwork made for this project. It is not third-party material.

## Rust libraries

The program links the Rust crates (libraries) listed in
`THIRD_PARTY_LICENSES_RUST.txt`, which gives each crate's name, version and licence
expression followed by the full licence texts and NOTICE files from its source
package. `scripts/gen-rust-licenses.py` regenerates it from `Cargo.lock` for the
Windows, macOS and Linux release targets; a test fails when it is out of date.

Copyleft: option-ext 0.2.0 (used by `dirs`) is under the Mozilla Public License 2.0.
It is used unmodified; its source code is at https://github.com/soc/option-ext and
https://crates.io/crates/option-ext/0.2.0. htmlescape 0.3.1 (used by `pdf-extract`
for search) is offered under Apache-2.0, MIT or MPL-2.0; the app uses it under MIT.
symphonia 0.5.5, symphonia-core 0.5.5, symphonia-metadata 0.5.5, symphonia-utils-xiph 0.5.5,
symphonia-bundle-mp3 0.5.5, symphonia-bundle-flac 0.5.5, symphonia-format-ogg 0.5.5,
and symphonia-codec-vorbis 0.5.5 decode MP3, FLAC, and Ogg Vorbis under MPL-2.0.
They are used unmodified. Source: https://github.com/pdeljanov/Symphonia and
https://crates.io/crates/symphonia/0.5.5.
No GPL, LGPL or AGPL crate is linked.

objc2 (objc2, block2, dispatch2 and the objc2-* framework crates, such as
objc2-foundation and objc2-app-kit): some of these crates are generated from Apple
SDK headers. According to the upstream
[LICENSE.md](https://github.com/madsmtm/objc2/blob/objc2-0.6.5/LICENSE.md), the
distribution terms for those parts are unclear. They are included only in macOS
builds.

## Downloaded on request (not shipped)

Search downloads these only when the user asks for them; none is in the program or
its installer.

- Korean dictionary: mecab-ko-dic as packed by lindera (`lindera-ko-dic-6.2.0`),
  Apache-2.0, from https://github.com/lindera/lindera/releases.
- EmbeddingGemma 2 (GGUF `embeddinggemma-2-Q8_0.gguf`, converted by ggml-org from
  Google's model): Apache-2.0. The recommended meaning-search model.
- Qwen3-Embedding-0.6B (GGUF): Apache-2.0, by the Qwen team.
- Qwen3-4B-Instruct-2507 (GGUF `Qwen3-4B-Instruct-2507-Q4_K_M.gguf`, quantized by
  Unsloth from the Qwen team's model): Apache-2.0. Reads search questions.
- Gemma 4 E4B instruct (GGUF `gemma-4-E4B-it-Q4_K_M.gguf`, quantized by Unsloth from
  Google's model): Apache-2.0. The other model offered for reading search questions.
- LFM2.5-Embedding-350M (GGUF): LFM Open License v1.0 by
  Liquid AI; commercial use is limited for companies with USD 10 million or more in
  annual revenue. The app shows this next to the model.
- FFmpeg `n8.1.3-27-g8dca1586f4`, LGPL-3.0-or-later (`--enable-version3`), from
  the FFmpeg-Builds tag `autobuild-2026-10-31-12-59` (the lgpl static variant).
  The codecs are compiled into the executable. On Linux that executable still
  dynamically links glibc. The app does not link it. It runs the `ffmpeg`
  executable as a separate process, and only after the user agrees. The licence
  text and the source notice ship with the app at
  `assets/licenses/ffmpeg/LICENSE.txt` and `assets/licenses/ffmpeg/NOTICE`.

## Shipping

The licence texts above are compiled into the program and shown under
Settings → Open-source notices, so the single executable carries them. A zip or
installer must also include `THIRD_PARTY_NOTICES.md`, `THIRD_PARTY_LICENSES_RUST.txt`
and the `assets/` licence files (`assets/fonts/OFL.txt`,
`assets/icons/lucide/LICENSE`, `assets/licenses/`, including
`assets/licenses/ffmpeg/LICENSE.txt` and `assets/licenses/ffmpeg/NOTICE`).
