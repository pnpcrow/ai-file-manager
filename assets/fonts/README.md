# Fonts

The app draws its interface with Pretendard, embedded with `include_bytes!` (see
`src/fonts.rs`).

| File | Source | SHA-256 |
|---|---|---|
| `Pretendard-Regular.otf` | Pretendard 1.3.9 release (`public/static/Pretendard-Regular.otf`) | `3ffbacde6ab8411f1d2db54bb9b1f0b3ee2a738932033722cf0388c06aed1c93` |
| `Pretendard-SemiBold.otf` | Pretendard 1.3.9 release (`public/static/Pretendard-SemiBold.otf`) | `c89bc43027dc7cde5726e96223376f8eec09302b2fc1f8147fd5b57cfc376118` |
| `OFL.txt` | Pretendard 1.3.9 release (`LICENSE.txt`) | `b04538c9abec39a3db75108cf0af0fd9c77032fe8aa2cf38345b4d250e98e38e` |

Release: <https://github.com/orioncactus/pretendard/releases/tag/v1.3.9>

- Licence: SIL Open Font License 1.1, with the Reserved Font Name "Pretendard"
  (`OFL.txt`). The licence travels with the fonts in this folder.
- The files are the release files, unmodified. A subset would be a Modified Version
  under the OFL and could not keep the reserved name; it would also save only about
  17 % (all 11,172 Hangul syllables are most of the file).
- Two weights: Regular for text, SemiBold for titles (`fonts::bold()`). egui cannot
  pick a weight from one file.
- Pretendard has no Han characters. Japanese and Chinese text falls back to the
  operating system's CJK fonts when they are installed.
