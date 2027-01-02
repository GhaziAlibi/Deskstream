# Watching without a browser

`deskstream-view` is a program of its own that shows a shared computer without a web engine. The computer you watch from needs nothing else of Deskstream.

## Install

All downloads are in the [releases](https://github.com/GhaziAlibi/Deskstream/releases).

- **Windows:** run `deskstream-view-windows-x86_64-setup.exe`. It needs no administrator rights. Like the [other one](install.md#windows), it is not signed, and `/S` installs it without questions. `deskstream-view-windows-x86_64.zip` holds the program without an installer.
- **Arch, CachyOS:** `yay -S deskstream-view-bin`, or `deskstream-view` to compile it. Or download `deskstream-view-linux-arch-x86_64.tar.gz`, which needs `sudo pacman -S --needed ffmpeg libva opus sdl3`.
- **Ubuntu 24.04:** download `deskstream-view-linux-ubuntu-24.04-x86_64.tar.gz`, which needs `sudo apt install libavcodec60 libopus0 libva2 libpipewire-0.3-0t64 libegl1 libgles2 libwayland-cursor0 libwayland-egl1 libxkbcommon0`.

In the unpacked folder of a Linux download:

```sh
sudo install -m755 deskstream-view /usr/local/bin/
sudo install -Dm644 deskstream-view.desktop -t /usr/local/share/applications/
sudo install -Dm644 deskstream-view.svg -t /usr/local/share/icons/hicolor/scalable/apps/
```

To update it, close its window and install the new version the same way.

## Start

Open **Deskstream Viewer** from the menu of programs.

1. Type the address of your server.
2. Type the pairing code that **Pair a browser** or `deskstream pair` shows on the computer you want to see. Or paste the whole pairing link instead of the address.
3. Click **Connect**.

From then on, the window lists your computers. Click one to open it. With [a login](access.md), leave the code empty to log in and see all of them.

The first time, it shows the key of a server that made its own certificate, and asks whether to trust it. It also asks for the login and the PIN when they are needed.

If the connection is lost, it connects again by itself.

## What works

Picture, sound, mouse, keyboard, text and switching displays work. Files, recording, the microphone and sharing with guests still need a [browser](watching.md). So do servers behind a proxy with a login of its own, such as Cloudflare Access.

## Controls and keys

Move the pointer to the middle of the top edge for the controls. Or hold Ctrl+Alt and press:

| Key | What it does |
|---|---|
| **F** | Full screen |
| **G** | Capture the mouse, for games |
| **D** | Next display |
| **S** | Statistics |
| **End** | Ctrl+Alt+Del on the computer, with the [Windows service](windows-service.md) |
| **Q** | Leave |

In full screen, shortcuts of your own desktop go to the computer too, where the desktop allows that.

## Commands and options

You need none of these, but they open a computer at once, for example from a shortcut. Leaving it then closes the window.

| Command | What it does |
|---|---|
| `deskstream-view` | Open the window |
| `deskstream-view SERVER [MACHINE]` | Show the machines of a server, or open one of them |
| `deskstream-view LINK` | Open the machine that made this pairing link |
| `deskstream-view list [SERVER]` | Print the machines |
| `deskstream-view pair [SERVER] CODE` | Open the machine that made this code |
| `deskstream-view forget SERVER` | Forget a server, its login and its machines |

| Option | What it does |
|---|---|
| `--full-screen` | Show machines in full screen |
| `--height N` | At most this many lines, for a slow connection |
| `--mbps N` | At most this many megabits a second |
| `--tcp` | Do not try QUIC |
| `--picture FILE` | For scripts: save one picture of the screen as PNG, and leave. Questions are in the terminal |
| `--statistics` | With `--picture`: print how well it went |
| `--state FILE` | Where to remember things. By default `~/.config/deskstream/viewer.json`, or `%APPDATA%\deskstream\viewer.json` |

## The picture

It decodes on the graphics card. If the picture is wrong, `DESKSTREAM_SOFTWARE=1` in the environment uses the processor.

On Windows, HEVC and AV1 need Microsoft's video extensions from its store. Without them it plays H.264.
