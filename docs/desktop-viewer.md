# Watching without a browser

`deskstream-view` shows a shared computer in a window of its own. It comes with `deskstream`.

```sh
deskstream-view 203.0.113.5                    # choose a machine, or pair with a code
deskstream-view pair 203.0.113.5 CODE          # pair at once
deskstream-view 'https://203.0.113.5:8443/#pair=...'    # open a pairing link
```

It asks for the login, the code and the PIN in the terminal. It remembers the server and the machines, so later `deskstream-view` alone is enough.

If the connection is lost, it connects again by itself. When that needs the PIN again, the window says so, and the question is in the terminal.

The first time, it shows the key of a server that made its own certificate, and asks whether to trust it.

## What works

Picture, sound, mouse, keyboard, text and switching displays work. Files, recording, the microphone and sharing with guests still need a [browser](watching.md). So do servers behind a proxy with a login of its own, such as Cloudflare Access.

## Keys

Hold Ctrl+Alt and press:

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

| Command | What it does |
|---|---|
| `deskstream-view` | Choose a machine on the server used before |
| `deskstream-view SERVER [MACHINE]` | Open a machine |
| `deskstream-view LINK` | Open the machine that made this pairing link |
| `deskstream-view list [SERVER]` | Print the machines |
| `deskstream-view pair [SERVER] CODE` | Open the machine that made this code |
| `deskstream-view forget SERVER` | Forget a server, its login and its machines |

| Option | What it does |
|---|---|
| `--full-screen` | Start in full screen |
| `--height N` | At most this many lines, for a slow connection |
| `--mbps N` | At most this many megabits a second |
| `--tcp` | Do not try QUIC |
| `--picture FILE` | Save one picture of the screen as PNG, and leave |
| `--statistics` | With `--picture`: print how well it went |
| `--state FILE` | Where to remember things. By default `~/.config/deskstream/viewer.json`, or `%APPDATA%\deskstream\viewer.json` |

## The picture

It decodes on the graphics card. If the picture is wrong, `DESKSTREAM_SOFTWARE=1` in the environment uses the processor.

On Windows, HEVC and AV1 need Microsoft's video extensions from its store. Without them it plays H.264.
