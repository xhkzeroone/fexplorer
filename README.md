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
- A menu bar like macOS with [wappmenu](https://github.com/xhkzeroone/wappmenu): File Explorer's
  menus on the desktop when no window is active, as Finder's.
- Drag and drop of files with other apps over Wayland.
- **You always see what happens to your files**, as on Windows: a copy, move, extraction or
  delete that takes longer than half a second gets a progress window (how far, the file being
  worked on, time and items remaining, speed, *Stop*), the status bar shows it too, and every
  one that ends says so in a desktop notification (what was done, where, how many failed, with
  *Open folder*).
- Copying, moving, extracting and deleting run in the background and are never cut off: while they run
  the window does not close, a dialog says why (*Keep copying* / *Stop and close*), and the
  status bar has a *Stop* button. Stopping is safe for your data: the file being copied is
  removed from the destination (never from where it came from), the files already copied stay
  whole, nothing existing is overwritten, and a move between drives deletes the originals only
  once everything is copied.
- A tab dragged to another window keeps its Back/Forward history, selection, view, sorting and
  hidden-files choice.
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

Then the desktop entry (its right-click actions open a new window, This PC, Home, Desktop,
Documents, Downloads and Pictures):

```sh
sed -e "s|^Exec=fexplorer|Exec=$HOME/.cargo/bin/fexplorer|" \
  -e "s|^X-W11-Tile=fexplorer|X-W11-Tile=$HOME/.cargo/bin/fexplorer|" fexplorer/assets/fexplorer.desktop \
  > ~/.local/share/applications/fexplorer.desktop
```

`fexplorer DIR…` (also `file://` URLs, or a file: its folder, with the file selected) opens the
folders as tabs in the window used last when one is open; files of one folder share a tab. That window is brought to the front; when it cannot be (on Wayland, started without an activation token, e.g. from a terminal), a new window opens instead.
`--new-window` always opens a window. Without arguments (Meta+E) it opens a new window, as on
Windows.

### Live tile

On the Start screen of [wdock](https://github.com/xhkzeroone/wdock) (Start: full screen), the
File Explorer tile shows how full the drive of the home folder is (big percent, free and total;
the tile turns red under 10% free), the files opened lately (`recently-used.xbel`) and, on a
wide or large tile, the pinned folders. A window writes it when it opens and when a folder is
pinned or unpinned; otherwise the dock runs `fexplorer --tile` every 30 minutes (`X-W11-Tile`).

### "Show in folder" of other apps

Firefox, Chromium and KDE apps open the file manager through D-Bus
(`org.freedesktop.FileManager1`: `ShowFolders`, `ShowItems`, `ShowItemProperties`).
`fexplorer --file-manager1` serves it: a small process without a window that D-Bus starts when
an app asks, opens each request as a tab in the window used last (raised with the request's `startup_id`;
without one, or with no window open, in a new window), and quits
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

### Menu when no window is active

On macOS the menu bar shows Finder's menus when the desktop is clicked. fexplorer does the same
on Plasma with two pieces:

- `fexplorer --desktop-menu`, a small process without a window, serves the menus at
  `io.github.xhkzeroone.fexplorer.DesktopMenu` on the session bus: File (new window, new folder
  or text document on the desktop, terminal), View (language, the page a new window opens),
  Go (the places, This PC, Trash) and Help (About).
- [wappmenu](https://github.com/xhkzeroone/wappmenu), a Global Menu widget that shows those menus
  when no window is active, in place of Plasma's own Global Menu (which cannot). It also puts a
  bold application menu named after the active app before its menus, as on macOS. See its README
  for the build packages and the settings.

Start the menu process at login:

```sh
install -Dm644 fexplorer/assets/fexplorer-desktop-menu.service \
  ~/.config/systemd/user/fexplorer-desktop-menu.service
systemctl --user daemon-reload
systemctl --user enable --now fexplorer-desktop-menu
```

Install the widget:

```sh
git clone https://github.com/xhkzeroone/wappmenu.git
cd wappmenu
cmake -B build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr
cmake --build build
sudo cmake --install build
systemctl --user restart plasma-plasmashell
```

Then replace Plasma's Global Menu on the panel with **Global Menu (fexplorer)**. Restarting the
service leaves the windows it opened running (`KillMode=process`).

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
