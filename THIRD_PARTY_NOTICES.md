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

- Files: 82 SVG icons in `assets/icons/lucide/` (Lucide 1.66.0, unmodified)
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

- Hack: Copyright 2018 Source Foundry Authors, MIT License; based on Bitstream Vera
  Sans Mono, Copyright 2003 Bitstream, Inc., Bitstream Vera License
  (`Hack-Regular.txt`)
- Ubuntu Light: Ubuntu Font Licence 1.0 (`UFL.txt`)
- Noto Emoji: SIL Open Font License 1.1 (`OFL.txt`)
- emoji-icon-font: Copyright (c) 2014 John Slegers, MIT License
  (`emoji-icon-font-mit-license.txt`)

## App icon

The app icon (`assets/icon/app-icon.svg` and the PNG and ICO files made from it) is
original artwork made for this project. It is not third-party material.

## Rust libraries

The program is built from Rust crates listed in `Cargo.lock`. Each crate's licence
is in its own source package.
