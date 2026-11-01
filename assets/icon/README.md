# App icon

`app-icon.svg` is the source of the app icon: a two-pane folder with a spark, on the
accent gradient of the app's design system. It is original artwork made for this
project and is covered by the project's own license, not by a third-party one.

`make_icons.py` writes the SVG and draws every bitmap from the same shapes:

- `app-icon-16.png` … `app-icon-512.png`: PNG sizes for Linux desktops, macOS and docs.
- `../app_icon.png` (256 px) and `../app_icon.ico` (16, 24, 32, 48, 64, 128, 256 px),
  which `build.rs` puts into the Windows executable.

To change the icon, edit the shapes at the top of `make_icons.py` and run
`python3 assets/icon/make_icons.py` from the repository root (needs Pillow).
The app embeds the 64 px and 256 px PNGs and the ICO (`src/icon.rs`).
