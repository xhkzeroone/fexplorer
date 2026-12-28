# fexplorer

Windows 11 style File Explorer for Linux (KDE Plasma first, Wayland), built on
[w11ui](https://github.com/xhkzeroone/w11ui) + egui.

![fexplorer: tabs, Quick access and the preview pane](docs/screenshots/docs.png)

| This PC | Large icons with image previews | Quick Look (Space) |
|---|---|---|
| ![This PC](docs/screenshots/thispc.png) | ![Large icons](docs/screenshots/pics.png) | ![Quick Look](docs/screenshots/ql.png) |

- Tabs in the title bar, dragged between windows like Chrome; drawn window frame that follows
  the KDE decoration, accent colour and system settings live.
- Pinned folders (Quick access) shared by every window, This PC, breadcrumb address bar, search.
- Details and icon views, theme icons, sorting, hidden files, Windows 11 context menus,
  "Open with", Plasma global menu.
- Drag and drop of files with other apps over Wayland.
- Preview pane and Quick Look (Space): images, text and source code with syntax colours, PDF,
  Word/Excel/PowerPoint and OpenDocument, CSV, Markdown, and the listing of archives, all
  without LibreOffice.
- English and Vietnamese, input methods (fcitx5/ibus) with surrounding text.

## Build and run

```sh
git clone --recursive https://github.com/xhkzeroone/fexplorer.git   # w11ui is a submodule
cd fexplorer
cargo run --release -p fexplorer -- ~/Downloads   # optional start folder
```

In an existing clone, `git submodule update --init` fetches `w11ui/`.

Optional tools used at runtime: `pdftoppm` (poppler) for PDF previews, `bsdtar` (libarchive)
for `.7z`, `.rar`, `.tar.xz/.zst/.bz2`, `.deb`, `.rpm` and `.cab` listings. Shift+F4 opens
`$TERMINAL`, else the first of konsole, kitty, alacritty, foot, wezterm, gnome-terminal, xterm.

## Install

```sh
cargo install --path fexplorer
install -Dm644 fexplorer/assets/fexplorer.svg ~/.local/share/icons/hicolor/scalable/apps/fexplorer.svg
install -Dm644 fexplorer/assets/fexplorer-16.svg ~/.local/share/icons/hicolor/16x16/apps/fexplorer.svg
```

Then a `~/.local/share/applications/fexplorer.desktop` such as:

```ini
[Desktop Entry]
Type=Application
Name=File Explorer
GenericName=File Manager
Comment=Windows 11–style file manager
Exec=fexplorer %U
Icon=fexplorer
Terminal=false
Categories=System;FileManager;Utility;
MimeType=inode/directory;
StartupWMClass=fexplorer
X-KDE-Shortcuts=Meta+E
```

`fexplorer DIR…` (also `file://` URLs, or a file: its folder, with the file selected) opens the
folders as tabs in the window used last when one is open; files of one folder share a tab.
`--new-window` always opens a window. Without arguments (Meta+E) it opens a new window, as on
Windows.

### "Show in folder" of other apps

Firefox, Chromium and KDE apps open the file manager through D-Bus
(`org.freedesktop.FileManager1`: `ShowFolders`, `ShowItems`, `ShowItemProperties`).
`fexplorer --file-manager1` serves it: a small process without a window that D-Bus starts when
an app asks, opens each request as a tab in the window used last (or a new window), and quits
after two idle minutes. A file of your own takes it over from Dolphin's:

```sh
mkdir -p ~/.local/share/dbus-1/services
cat > ~/.local/share/dbus-1/services/org.freedesktop.FileManager1.service <<EOF
[D-BUS Service]
Name=org.freedesktop.FileManager1
Exec=$HOME/.cargo/bin/fexplorer --file-manager1
EOF
busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig
```

A Dolphin already serving it (`dolphin --daemon`) keeps it until it quits or you log in again.
Remove the file to give it back to Dolphin.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+T / Ctrl+W / Ctrl+N | New tab / close tab / new window |
| Ctrl+L / Ctrl+F | Address bar / search |
| Alt+Left / Alt+Right / Alt+Up, Backspace | Back / forward / up / back |
| Alt+Home / F5 | Home / refresh |
| Ctrl+Shift+N / F2 | New folder / rename |
| Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+Shift+C | Copy / cut / paste / copy path |
| Delete / Shift+Delete | Move to trash / delete permanently |
| Ctrl+A / Ctrl+I | Select all / invert selection |
| Ctrl+1 / Ctrl+2 / Ctrl+H | Details view / icon view / hidden files |
| Space / Alt+P / Alt+Enter | Quick Look / preview pane / properties |
| Shift+F4 / Ctrl+Q | Open a terminal here / quit |

## Files

- `~/.config/fexplorer/pinned`: pinned folders, one path per line.
- `~/.config/fexplorer/language`, `~/.config/fexplorer/start`: language and start page
  (This PC or Home).
- `~/.cache/fexplorer/preview/`: rendered document pages.

## License

Copyright (C) 2026 hong.kim

This program is free software: you can redistribute it and/or modify it under the terms of the
GNU General Public License as published by the Free Software Foundation, either version 3 of the
License, or (at your option) any later version. See [LICENSE](LICENSE).
