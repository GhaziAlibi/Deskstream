# Development

Deskstream is written in Rust, with some C for FFmpeg and PipeWire. The page is plain JavaScript without a build step.

## Layout

```
crates/wire          packets, error correction, encryption, messages
crates/media         capture, encoding, sound, input; linux.c is the PipeWire and FFmpeg part, kms.c the login screen
crates/input-driver  the driver for Windows behind the mouse and keyboard that games hear
crates/net           connections to the relay, for the two below
crates/client        deskstream, as a library for the window too
crates/look          colors, controls and icons of both windows
crates/ui            deskstream-ui: the window and the icon beside the clock
crates/viewer        deskstream-view: SDL shows the picture, and egui the rest in the same window; decode.c is the FFmpeg part, decode_windows.rs the one for Windows
crates/server        deskstream-server
web/                 the viewer: plain JavaScript, no build step, compiled into the relay
deploy/              examples for the server, the installers for Windows, the packages for the AUR
docs/                these pages
```

Because `web/` is compiled into the relay, a change there needs a new build of the relay.

## Build for Linux

On Arch and CachyOS:

```sh
sudo pacman -S --needed base-devel ffmpeg pipewire opus libdrm libglvnd libva sdl3      # and rust, if you do not use rustup
cargo build --release -p client -p viewer -p ui
```

On Ubuntu 24.04, with Rust from rustup:

```sh
sudo apt install build-essential cmake pkg-config libavcodec-dev libavfilter-dev libavutil-dev libswscale-dev libpipewire-0.3-dev libopus-dev libdrm-dev libva-dev libegl-dev libgles-dev
sudo apt install libx11-dev libxext-dev libxrandr-dev libxcursor-dev libxi-dev libxfixes-dev libxss-dev libxtst-dev libxkbcommon-dev libwayland-dev libdecor-0-dev libpulse-dev libasound2-dev
cargo build --release -p client -p viewer -p ui --features viewer/bundled-sdl
```

The second line and `--features viewer/bundled-sdl` are for SDL 3.4, which that Ubuntu does not have. Without `-p viewer`, you need neither.

Then install it:

```sh
sudo install -m755 target/release/deskstream target/release/deskstream-view target/release/deskstream-ui /usr/local/bin/
sudo install -Dm644 deploy/deskstream.desktop deploy/deskstream-view.desktop -t /usr/local/share/applications/
sudo install -Dm644 deploy/deskstream.svg -t /usr/local/share/icons/hicolor/scalable/apps/
sudo install -Dm644 deploy/deskstream.svg /usr/local/share/icons/hicolor/scalable/apps/deskstream-view.svg
```

## Build for Windows

This is done on Linux with MinGW-w64, CMake and **binutils 2.44 or newer**. Debian 13 has them. With older binutils, such as those of Ubuntu 24.04, programs from Rust 1.101 or newer crash at start.

```sh
rustup target add x86_64-pc-windows-gnu
cargo build --release -p client -p viewer -p ui -p input-driver --features client/bundled-opus,ui/bundled-opus,viewer/bundled-opus,viewer/bundled-sdl --target x86_64-pc-windows-gnu
```

Do not leave out `-p input-driver`. It makes `deskstream_input.dll`, the driver for [games](windows-games.md). Put that beside `deskstream.exe`, with another name: `deskstream-input.dll`.

## Build the server

```sh
cargo build --release -p server
```

See [The server](server.md) for how to start it.

## Tests

```sh
cargo test --release
node tests/vectors.mjs                                  # JavaScript against Rust formats
node tests/record.mjs                                   # recordings, checked with FFmpeg
cargo build --release --bins --examples
node tests/e2e.mjs                                      # relay, client and Chrome; needs playwright
node tests/view.mjs                                     # deskstream-view: pairing, login, PIN, codecs
node tests/servers.mjs                                  # one computer at two relays
node tests/proxy.mjs                                    # a computer that shares through an HTTP proxy
node tests/access.mjs                                   # the PIN, and a relay behind a proxy with a login
node tests/allowed.mjs                                  # which addresses may connect past such a proxy
node tests/start.mjs                                    # join, share start and stop, and login instead of pairing
node tests/login.mjs                                    # the login of the page, alone and behind such a proxy
tests/portal/desktop.sh node tests/e2e.mjs              # the same on a real Wayland desktop
tests/portal/desktop.sh node tests/window.mjs           # the window of deskstream-view: pairing, login, PIN, mouse, keys, sound
target/release/examples/relay_load URL CODE 40 10       # relay delay and loss at 40 Mbps
```

`PLAYWRIGHT_DIR` names the folder to load playwright from, if it is not beside the tests.

Three more run only on a throwaway Windows, as they change it: `tests/windows-installer.ps1`, `tests/windows-viewer-installer.ps1` and `tests/windows-driver.ps1`. GitHub runs them.

## Releases

Every change to `main` becomes a release: GitHub builds and tests everything, then publishes the image and the downloads. Pull requests are built and tested the same way, without publishing.

The last number of the version goes up by itself. For a larger step, set `version` in `Cargo.toml`, such as `0.2.0`, and build once so that `Cargo.lock` follows.

After a release, the AUR packages in `deploy/aur` are built from it and updated. This needs the secret `AUR_SSH_KEY` in the repository: a private key that is registered in the AUR account. Without it, only that step is skipped. The versions in `deploy/aur` stay as they are, as the right ones are filled in on the way.

## Rules for changes

- The computer enforces every permission. Hiding a button in the page is never the protection.
- `ToViewer::Info` tells the page what the computer supports, and the page sends new messages only then. An older client ends the connection when it gets a message it does not know.
- When a format changes, `tests/vectors.mjs` has to change with it.

## Not there yet

- In `deskstream-view`: screen readers, files, recording, the microphone, guests, and servers behind Cloudflare Access.
- On Linux, the lock screen of a session that is not shared.

## Not tested yet

- The driver for games, with a real game or with a program against cheating.
- On Windows: switching displays, one that is turned or unplugged, files, and the microphone with VB-CABLE.
- Several displays on Wayland desktops other than KDE, and on KDE without control.
- Recordings in QuickTime, Safari and the player of Windows, HEVC recorded from a real browser, and recordings of an hour or more.
- The microphone in Safari, in a real call, and its echo through speakers.

## Ideas, not planned

- Touch controls: on-screen keyboard, right-click, two-finger scroll, pinch zoom.
- Gamepads.
- Wake-on-LAN, through another computer on the same network.
