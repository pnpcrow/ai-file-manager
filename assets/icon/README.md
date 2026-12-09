# App icon

`app-icon.svg` and the PNG and ICO files are the design v1.2.1 app icon: an indigo
tile, an open folder, a white preview card and a spark. The artwork is original to
this project and is covered by the project's own license.

- `app-icon-16.png` … `app-icon-512.png`: the sizes this tree already used.
- `../app_icon.png` is the 256 px PNG.
- `../app_icon.ico` holds 16, 20, 24, 32, 48, 64, 128 and 256 px. `build.rs` embeds
  that file in the Windows executable. The window icon is the 64 px PNG
  (`src/icon.rs`).

The 20 px and 24 px simplified drawings live in `docs/design/v1.2.1/app-icon/`.
The 24 px image is inside the ICO. This folder keeps the file names the build
already used, so there is no separate 20 or 24 px PNG here.

`make_icons.py` draws the icon from before v1.2.1. Running it replaces these files.
Do not run it.
