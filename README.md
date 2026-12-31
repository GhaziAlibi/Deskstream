# Deskstream

Share a Windows or Linux screen at 120 fps through your own server, and watch it in any current browser or in a [window of its own](#without-a-browser). Small programs, no WebRTC.

```
machine (capture, encode, encrypt) ──QUIC──▶ relay on your VPS ──QUIC──▶ browser (decrypt, decode, draw)
```

Everything runs on port 443: HTTP/3 (UDP) for media, HTTPS (TCP) for the page and as a fallback where UDP is blocked. The relay only ever holds ciphertext.

## Use it

**On the server** (Linux with systemd, and Rust to compile it; or [use Docker](#in-a-container)):

```sh
cargo build --release -p server
./target/release/deskstream-server start
```

It asks for your password once, installs itself, and runs now and after every reboot. It uses port 8443, TCP and UDP, and never touches your firewall: open the port yourself where one is in the way. `deskstream-server stop` turns it off.

**On each computer to share**, within 10 minutes, open **Deskstream** from the menu of programs, type the address of the server and click **Join**. Or in a terminal:

```sh
deskstream join SERVER_IP
```

That also starts sharing, in the background. Later:

```sh
deskstream share stop
deskstream share start
```

`share start` also applies an update or a change to the config. Plain `deskstream` says how things are.

`join` prints a code. On the device you want to watch from, open `https://SERVER_IP:8443` and type it, or open the link printed below it. `deskstream pair` makes a code for one more browser. Everything here is also in [the window](#the-window). If you would rather log in and see all your computers, without codes, [the server can do that](#login-instead-of-pairing).

After those 10 minutes, a new computer needs a code, if the server has a [login](#login): `join` opens the page in your browser, you log in, and you type the code it shows into the terminal. Without a login, run `deskstream-server allow` on the server first, which does not interrupt anyone.

### In a container

Only the relay runs in Docker. `deskstream` itself needs the screen, so it is installed on the computer you share. On a home network or a VPN:

```sh
docker run -d --name deskstream --restart unless-stopped -p 8443:8443/tcp -p 8443:8443/udp -v deskstream:/var/lib/deskstream ghcr.io/ghazialibi/deskstream
docker exec deskstream deskstream-server allow      # then join with the address of the Docker host
```

To build the image yourself: `docker build -t ghcr.io/ghazialibi/deskstream .`

On a VPS, copy `deploy/.env.example` to `deploy/.env`, fill it in, and start one of the two setups [described below](#two-ways-to-host-it-on-a-vps). This needs Docker Compose 2.23.1 or later.

```sh
docker compose -f deploy/compose.direct.yaml up -d          # or deploy/compose.cloudflare.yaml
docker exec deskstream-relay-1 deskstream-server allow
```

### Getting the `deskstream` command

On Arch and CachyOS, install [`deskstream-bin`](https://aur.archlinux.org/packages/deskstream-bin) from the AUR, or [`deskstream`](https://aur.archlinux.org/packages/deskstream) to compile it:

```sh
yay -S deskstream-bin
```

Or download it from the [releases](https://github.com/GhaziAlibi/Deskstream/releases):

| System | File | Also needs |
|---|---|---|
| Windows | `deskstream-windows-x86_64-setup.exe`, or the `.zip` without an installer | |
| Arch, CachyOS | `deskstream-linux-arch-x86_64.tar.gz` | `sudo pacman -S --needed ffmpeg pipewire opus libdrm libva sdl3 libglvnd libxkbcommon-x11 wayland` |
| Ubuntu 24.04 | `deskstream-linux-ubuntu-24.04-x86_64.tar.gz` | `sudo apt install libavcodec60 libavfilter9 libswscale7 libpipewire-0.3-0t64 libopus0 libdrm2 libva2 libegl1 libxkbcommon0 libwayland-egl1` |

The Windows installer needs no administrator rights. It puts `deskstream` on the PATH and the window in the Start menu, and can start sharing at login. To update, quit the icon beside the clock first, which also stops sharing. It is not signed, so Windows may warn about an unknown publisher: check the file against `SHA256SUMS`, then choose More info, Run anyway.

The Linux files fit only the FFmpeg version of that system. If yours says that `libavcodec.so` is missing, compile it.

**Compile it** on Linux (Arch, CachyOS):

```sh
sudo pacman -S --needed base-devel ffmpeg pipewire opus libdrm libglvnd libva sdl3      # and rust, if you do not use rustup
cargo build --release -p client -p viewer -p ui
sudo install -m755 target/release/deskstream target/release/deskstream-view target/release/deskstream-ui /usr/local/bin/
sudo install -Dm644 deploy/deskstream.desktop -t /usr/local/share/applications/                    # the window in the menu
sudo install -Dm644 deploy/deskstream.svg -t /usr/local/share/icons/hicolor/scalable/apps/
```

Where SDL 3.4 is missing, as on Ubuntu 24.04, add `--features viewer/bundled-sdl`, or leave out `-p viewer`.

Windows, compiled on Linux with MinGW-w64, binutils 2.44 or newer, and CMake. Debian 13 has them. With the older binutils of Ubuntu 24.04, programs from Rust 1.101 or newer crash at start.

```sh
rustup target add x86_64-pc-windows-gnu
cargo build --release -p client -p viewer -p ui -p input-driver --features client/bundled-opus,ui/bundled-opus,viewer/bundled-opus,viewer/bundled-sdl --target x86_64-pc-windows-gnu
```

The driver for [games](#games-on-windows), `deskstream_input.dll`, belongs beside `deskstream.exe` as `deskstream-input.dll`.

**Start sharing by itself:** off, until you turn on **Share when Deskstream starts** under **Settings**, or run `deskstream set on_start=true`. This computer is then shared whenever the icon beside the clock starts and, on Linux with systemd, after every login, also after `share stop`. To share at login on Windows, choose it in the installer or in the window under **More**, or use `deploy/windows-autostart.ps1` with the `.zip`.

## The window

`deskstream-ui`, or **Deskstream** in the menu of programs, does what the `deskstream` command does, on the computer that is shared, by running that command behind each button. Close it whenever you like: sharing goes on without it.

- **Sharing**: start and stop, see who is watching, and links for guests.
- **Servers**: join, also with a code from `deskstream-server enroll`, leave, and whether [logging in is enough](#login-instead-of-pairing). Where it is not, pair browsers with a code or a link, and remove them.
- **Settings**: the [PIN](#pin), and everything under `[share]` in the [config](#config). Only the lines you change are written, and your comments stay. Sharing starts again to use them.
- **More**: [find the best settings](#finding-the-best-settings), share the [login screen](#login-screens-and-administrator-prompts-on-windows), let [games on Windows](#games-on-windows) hear viewers, make a [login](#login) for the server, and what sharing had to say and how long each step took when something is wrong.

Ctrl+1 to Ctrl+4 open these pages, and Ctrl+W closes the window. Right-click a browser to copy its fingerprint.

An icon beside the clock tells whether the screen is shared, with a red dot while somebody watches. It comes with the window and stays when that is closed. **Quit** in its menu ends everything: it closes the window and stops sharing, like `share stop`, on Windows also through the [service](#login-screens-and-administrator-prompts-on-windows). Under **More**, let it start when you log in. GNOME shows such icons only with an extension such as AppIndicator.

In a terminal, `deskstream status` says who is watching, and `deskstream set fps=60 clipboard=true` changes settings. For programs of your own, `--json` makes `deskstream` print a line of JSON for each thing, and `deskstream --json status --follow` prints one whenever something changes.

## Without a browser

`deskstream-view`, which comes with `deskstream`, shows a machine in a window of its own:

```sh
deskstream-view SERVER_IP                    # choose a machine, or pair with a code
deskstream-view pair SERVER_IP CODE          # see `deskstream-view --help` for all of it
deskstream-view 'https://SERVER_IP:8443/#pair=...'
```

It asks for the login, the code and the PIN in the terminal, remembers the server and the machines, and later needs no address. Picture, sound, mouse, keyboard, clipboard and switching displays work. Files, recording, the microphone and sharing with guests still need the browser, and so do servers behind a proxy with a login of its own, such as Cloudflare Access.

In the window, hold Ctrl+Alt and press **F** for full screen, **G** to capture the mouse, **D** for the next display, **S** for statistics, **End** for Ctrl+Alt+Del on the machine, or **Q** to leave. In full screen, shortcuts of your own desktop go to the machine too, where the desktop allows that.

It decodes on the graphics card. If the picture is wrong, `DESKSTREAM_SOFTWARE=1` uses the processor. On Windows, HEVC and AV1 need Microsoft's video extensions from its store; without them it plays H.264.

## Two ways to host it on a VPS

| | Direct | Behind Cloudflare |
|---|---|---|
| Browsers use | QUIC, or TCP where UDP is blocked | TCP only: more delay, and stutter on bad networks |
| Computers that share use | QUIC, or TCP where UDP is blocked | TCP through Cloudflare, or QUIC past it |
| Open to the internet | port 443, TCP and UDP | nothing |
| Login | [user and password](#login), if you set them | the same, and Cloudflare Access before it |
| Guests | open the link | also have to pass Cloudflare Access |
| Who could alter the page | whoever runs the VPS | also Cloudflare |

Set a login and a PIN (below) with either one.

### Direct

With a real certificate the browser shows no warning. Point the domain at the server, put this in `/etc/deskstream/server.toml`, open port 443 for TCP and UDP, and run `deskstream-server start`:

```toml
domain = "stream.example.com"
acme_email = "you@example.com"
```

Then use `deskstream join stream.example.com`.

To put it behind a proxy of your own and keep the speed, pass TCP and UDP through unchanged: nginx `stream`, or Traefik TCP and UDP routers with TLS passthrough.

### Behind Cloudflare

This also works with any other HTTP proxy that carries WebSockets. HTTP proxies do not forward QUIC, so browsers and computers use TCP.

1. Put [`deploy/server-cloudflare.toml`](deploy/server-cloudflare.toml) in `/etc/deskstream/server.toml` with your own name, and run `deskstream-server start`.
2. In Cloudflare, create a tunnel and an Access application for that name. [`deploy/cloudflared.yml`](deploy/cloudflared.yml) shows the tunnel's settings.
3. Add a second Access application for the path `/computer` of that name, with a **Bypass** policy for everyone. Computers connect there and cannot log in to Access. The relay refuses browsers at that path, and lets in only computers it knows, or new ones for 10 minutes after `deskstream-server allow`.
4. On each computer, `deskstream join https://stream.example.com`. No port has to be open. A computer that joined by IP address before moves to this one, and stays paired with its browsers.

For less delay, a computer can go past Cloudflare over QUIC instead: let it reach UDP port 8443, through a VPN such as Tailscale or by opening it in the firewall, and use `deskstream join ADDRESS`. Links still have the public name.

If that port is open to the internet, add `only_allowed_ips = true` to `server.toml`, above `[login]`, which it needs. The page then has a section **Access**, for whoever has logged in, with a **Stream** switch for each address. Computers can connect directly only from those addresses, at first from none. All others get no answer on the UDP port, so nobody can find the server behind Cloudflare by trying addresses. It does not stop a flood of traffic. When your own address changes, open the page from that network and allow the new one.

To let the picture skip the proxy too, add the address of the server, with that port:

```toml
direct_video = "203.0.113.5:8443"
```

Browsers that have logged in then get picture, sound and input over QUIC straight from the server, if **Watch and control**, a second switch, is on for their address. An address with only one of the two can do only that. Whoever loses it is cut off at once, and a browser goes on through the proxy. Guests with a link need not be on a list: once the proxy has let them through and the link is good, the server answers their address too, until a minute after they leave, or until you kick them or stop sharing. A guest who opened the page over IPv6 while the server's address is IPv4 goes through the proxy. Everybody else does as before. The page has a switch for it, **Direct video** under **This browser**, which each browser remembers; **Statistics** shows which way is in use: QUIC or TCP. The page may be opened over IPv6 while this address is IPv4: then allow the IPv4 address of your network by hand. Only those who have logged in, and guests, are told the server's address.

In Docker, `deploy/compose.cloudflare.yaml` replaces steps 1 and 2 on the server. It takes the token of a tunnel made in Cloudflare's dashboard. There, send the domain to `https://relay:8443`, and turn on "No TLS Verify" and "Protect with Access". Above it, add the same domain with the path `computer`, without "Protect with Access".

With `public_url` set, browsers get in only through the proxy. The relay refuses their connections over TCP from any address not in `trusted_proxies`, and over QUIC altogether. If the proxy runs in another container, add its network there and do not publish the TCP port, because Docker can make outside connections look as if they came from that network.

## Login

To make the page ask for a user and a password, run this on your computer, with the same `deskstream` that shares the screen:

```sh
deskstream password USER
```

Put what it prints at the end of `/etc/deskstream/server.toml` on the server:

```toml
[login]
user = "me"
password = "pbkdf2-sha256:600000:..."   # a hash; the password itself is refused here
```

Then, on the server, `sudo systemctl restart deskstream-server`. With the Docker Compose files, put the two values in `deploy/.env` as `LOGIN_USER` and `LOGIN_PASSWORD`, and run `docker compose ... up -d` again.

- A browser stays logged in for 30 days, or until you click **Log out**. Changing the user or the password logs out all of them.
- After 10 wrong tries, an address has to wait 15 minutes.
- A pairing or invite link works without the login, for its machine only. That browser can return to it for 12 hours after its last visit. A code typed by hand needs the login.
- Computers that share need no login.
- Behind Cloudflare Access, people pass that first and then this one. Leave `[login]` out to have only Access.

### Login instead of pairing

With this line in `server.toml`, above `[login]`, every browser that logs in sees all computers on the server and can open them, without pairing:

```toml
login_opens = true
```

With Docker Compose, set `LOGIN_OPENS=true` in `deploy/.env`.

- Each computer has to agree. Joining such a server counts as that. One that joined before keeps to pairing until you run `deskstream join` with that server again, or `deskstream login-opens on`. To stay out: `deskstream login-opens off`. With several servers, name the one you mean.
- The login then protects your computers as well as the page: whoever has the password, or controls the server, can see and use every computer that agreed. A [PIN](#pin) on the computer helps against a stolen password. It helps less against somebody who controls the server, as they could change the page and read the PIN as you type it.
- `deskstream unpair` does not keep a browser out that can log in. Change the password for that.

## PIN

A paired browser is enough to control the machine, and so is the login with `login_opens`. To ask for a PIN as well, on every visit:

```sh
deskstream pin              # deskstream pin --remove to stop
```

The machine checks it, not the relay. After 10 wrong tries in a row, that browser is no longer paired. Browsers that only logged in share 10 tries among them. After that, none of them gets in until you set the PIN again with `deskstream pin`. A page that loses its connection can return within 5 minutes without the PIN. Guests are not asked.

## Config

`~/.config/deskstream/client.toml`, or `%APPDATA%\deskstream\client.toml`:

```toml
server = "https://203.0.113.5:8443"

[share]
enabled = true
on_start = false        # share whenever Deskstream starts, and on Linux after every login
allow_input = true      # mouse and keyboard
input_devices = false   # Windows service: as a real keyboard and mouse, see below
clipboard = false       # text, both ways
files = false           # send files to and get them from Downloads/Deskstream
microphone = false      # let a viewer speak into a microphone on this machine
microphone_device = "CABLE Input"  # Windows: the output of a virtual cable
audio = true
resolution = "native"   # or a limit such as "1440p", "1080p"
display = "primary"     # or "0", "1", ...: the one to begin with. Viewers can switch
fps = 120
max_mbps = 40           # including error correction
min_scale = 0.5         # lower the resolution this far before the frame rate suffers
codecs = ["hevc", "h264"]
encoder = "auto"        # Linux: nvenc, vaapi, vulkan, software
timing_log = false      # how long each step takes, see `deskstream log`
gpu = ""                # Linux: "/dev/dri/renderD129" with more than one GPU
zero_copy = false       # Linux, AMD/Intel: skip the copy through memory. Experimental
```

### AV1

AV1 looks better at the same bitrate, and needs a graphics card that encodes it. To use it wherever a viewer can decode it:

```toml
codecs = ["av1", "hevc", "h264"]
```

`deskstream tune` measures it too. A viewer says that it can only if its graphics card decodes AV1.

### Login screens, and administrator prompts on Windows

Ordinary programs can neither see nor use these. A second, separate machine on your server can: it has its own name, its own paired browsers and always a PIN.

**Linux**, with systemd. It shows the login screen, and a black picture while somebody is logged in:

```sh
deskstream login-screen on        # `pair` for one more browser, `off` to remove it
```

It asks for your password, as it runs as root. It reads the screen from the graphics card and types through a virtual keyboard. Your own session is never shown or controlled this way: use the usual machine for that.

**Windows**, in a terminal opened with "Run as administrator". It shows the whole computer, with the login and lock screens and questions about administrator rights:

```sh
deskstream service on             # `pair` for one more browser, `off` to remove it
```

The viewer then has a button for Ctrl+Alt+Del. This machine can do anything on the computer, so choose the PIN well. Files cannot be sent to it.

**Stop sharing** and `deskstream share stop` stop the service too. It then stays off, also after a restart, until somebody at the computer shares it again. If you stop it from afar, you cannot get back in. After an update of Deskstream, run `deskstream service on` again; a service from before this was possible can only be stopped after that.

### Games on Windows

Many games ignore mouse and keyboard input that a program makes, and so does what they bring against cheating. For those, the service above can install a small driver. What viewers do then comes from a keyboard and a mouse that Windows treats like any other. They are plugged in when somebody first uses them, and removed a minute after the last viewer has left.

**It is off, as an online game may refuse it or even ban you.** Read the rules of yours first. To turn it on, use **Mouse and keyboard in games** in the window under **More**, or a terminal opened with "Run as administrator":

```sh
deskstream service games on       # `off` removes the driver
```

Only viewers who open the service's machine get it. Its name ends in `-service`.

- The driver runs outside the kernel and works with Secure Boot and Memory Integrity on. As it is not signed by Microsoft, the service makes a certificate on your computer, signs this driver with it, deletes the key, and lets Windows trust the certificate. `deskstream service off` removes all of it.
- The devices call themselves "Deskstream keyboard" and "Deskstream mouse" and hide from nothing, so a game can see them. Some games also forbid playing from afar.
- In games that turn the view with the mouse, use **Capture mouse** in the viewer.
- On a display that is not the main one, only the position of the mouse still comes from a program.

### Several servers

`deskstream join` with another address adds that server and keeps the first, for example one at home and one on a VPS. The machine is then online at all of them, and `deskstream pair` prints a link for each. Settings, paired browsers and the PIN are shared.

Only one is used at a time. While somebody watches through one server, the others answer that the machine is busy until everyone there has left. Several people can still watch together through the same server.

```sh
deskstream list       # your servers, numbered
deskstream leave 2    # leave one, by its number or its address
```

Leaving the only one also stops sharing. The settings are kept for the next server you join.

The machine has a different key for each server, so that none can log in to another in its name. `tune` tests the link to the first one.

### Finding the best settings

`deskstream tune` measures upload, download and round trip to the relay, then how fast the encoder is at 720p to 2160p. It suggests the largest picture that keeps the frame rate, and what stands in the way of a larger one. `--apply` saves the result and leaves the rest of the file alone. Add `--pause` to stop sharing meanwhile, as both use the same link and encoder. It cannot see past the relay's `max_mbps_per_session`, so raise that first on a fast line.

On the device you watch from, "Test this connection" under **This browser** on the relay's page does the same for its download, and shows what the browser says it can decode and how fast the screen refreshes. "Use these settings" saves the result for that browser. The resolution and bitrate menus there and in the viewer change it at any time. A viewer can only lower what the machine's config allows, and with several paired viewers the lowest choice applies to all.

### Several displays

With more than one, the viewer has a menu to switch between them, which changes the picture for everyone watching. On Wayland, select every display you want to use if the permission dialog asks. After connecting another one, run `deskstream share stop` and then `deskstream share start`.

### Files

With `files = true`, the sidebar has a **Files** tab. Drop files on the picture to upload them, or download what is in the machine's `Downloads/Deskstream` folder. Only that folder can be reached, not its subfolders or links in it, and nothing in it is ever replaced: a second `a.txt` becomes `a (1).txt`. Guests have no access.

Downloads start slowly and give way to the video. Transfers end when you leave the viewer, and an unfinished one has to start again.

### Recording

**Record** in the viewer saves picture and sound as MP4. Size, frame rate and quality are set under **Recordings** in the sidebar, for each browser: 720p, 60 fps and high quality unless you change them. The browser encodes the recording itself, which takes some processor time on the device you watch from. When you stop, the file goes to your downloads. A copy stays in the browser, listed under **Recordings** in the sidebar and on the relay's page, until you delete it. If the browser is closed in the middle, what was recorded so far is in that list too, except for about the last second.

The size **As received** saves the stream without encoding it again. A change of size or codec then starts a new file, for example when you switch displays or a slow network lowers the resolution. The machine also sends a full picture once a minute, so that players can jump, and small text blurs for a moment each time. Browsers that cannot encode H.264 always record this way.

After a lost connection, recording goes on in a new file.

### Sound

**Mute sound** in the viewer silences the machine in that browser only, and stays set for the next visit. Recordings keep their sound.

### Microphone

With `microphone = true`, the viewer has a **Microphone** button, and apps on the machine can choose "Deskstream microphone". It is there for as long as the screen is shared, and silent unless somebody speaks. One viewer speaks at a time: whoever turns theirs on last. It goes off when the viewer leaves or loses the connection. Guests cannot speak, and your own voice is not in recordings.

On Windows, apps only see microphones that a driver provides. Install a virtual cable such as VB-CABLE, and choose its "CABLE Output" as the microphone in the app. `microphone_device` is for cables with another name.

### Letting guests watch

In the sidebar, **Share** lets other people watch and gives you a link for one guest, which works once and for 5 minutes. Guests get picture and sound. **Members** lists them, with a Kick button for each, and a switch that gives one **mouse and keyboard** (if `allow_input` is on). With those, a guest can do almost anything you can do there, so give them only to people you trust. You can take them back at any moment. Clipboard, files and microphone stay yours. Sharing ends, and every guest with it, when you click **Stop sharing**, close the page or lose the connection.

A guest's connection never lowers the quality for you, and a guest whose browser cannot play the current codec is refused. Each guest adds a full copy of the stream to the relay's upload. On the machine, `deskstream invite` prints one more link while sharing is on, and `deskstream kick FINGERPRINT` removes a guest.

Other commands, all listed by `deskstream help`: `deskstream share log` prints what sharing had to say; `deskstream share` shares in the terminal, until Ctrl+C; `deskstream bench` measures capture and encoding of the real screen; `deskstream viewers`, `unpair`, `view NAME`; on the relay `deskstream-server devices`, `remove NAME`.

**When there is a delay:** turn on **Log how long each step takes** in the window's settings, or run `deskstream set timing_log=true`. Watch for a minute or two, then look under **More**, or run `deskstream log > log.txt`, on the computer that shares. It shows how long capture, encoding, sending and input took, and what the viewer measured, every two seconds. With `timing_log = true` in `server.toml`, above `[login]`, or `TIMING_LOG=true` in `deploy/.env`, the server logs the traffic to each viewer too: see `journalctl -u deskstream-server` or `docker logs`. Both hold numbers only, nothing that was on the screen or typed, and are off by default.

`DESKSTREAM_DEBUG=1` logs frame counts and what viewers report. `DESKSTREAM_FFMPEG_LOG=1` shows FFmpeg's messages.

## How it keeps the frame rate

- The client sends a frame as soon as the screen changes, and repeats the last one when it does not.
- Lost packets are rebuilt from 10–60% Reed-Solomon redundancy that follows the measured loss.
- When packets start to queue, the bitrate drops, then the resolution. The frame rate is never an option.
- It cannot exceed what the display runs at. Set the display to 120 Hz or more.
- Safari draws at most 60 fps until "Prefer Page Rendering Updates near 60fps" is turned off in its feature flags.
- The frame rate in the viewer's statistics counts frames drawn. The screen shows no more than its refresh rate.
- Sound travels in 5 ms packets, each sent twice. The browser holds only as much as the network's unevenness calls for, and **Statistics** in the sidebar shows how much. Browsers stay silent until the page is clicked or a key is pressed.
- With several viewers, everyone gets the stream the slowest one can take. Guests do not count.

## Security

- Machines join during the 10 minutes after `deskstream-server start` or `allow`, or with a one-time code, from `deskstream-server enroll` or from the page after logging in; browsers pair with a one-time code or link. Each has its own Ed25519 key. The browser stores its key so that scripts cannot read it.
- The viewer and the machine agree on keys with X25519, signed by both, then use AES-256-GCM. A pairing link carries the machine's public key, and with a code the machine proves its key to the browser, so the relay cannot pose as the machine.
- The media key changes whenever somebody joins or leaves.
- Guests are limited by the machine, not by the page: it ignores their input, voice, clipboard and commands, and refuses them files. Nothing can stop a guest from recording what they see.
- With a PIN, a stolen browser or pairing code is not enough. The PIN is stored only as a salted hash, on the machine.
- The relay checks the login on every connection of a browser, not only for the page. The password is stored only as a salted hash.
- The machine checks every viewer itself. A compromised relay cannot let one in, unless the machine agreed to `login_opens`. Then it trusts the relay's word that a browser has logged in, and the browser takes the machine's key from the relay the first time.
- One limit: the browser gets its page from the relay, so a compromised relay could serve a page that leaks what you see and the PIN you type. Behind Cloudflare, the same goes for Cloudflare.

## Tests

```sh
cargo test --release
node tests/vectors.mjs                                  # JavaScript against Rust formats
node tests/record.mjs                                   # recordings, checked with FFmpeg
cargo build --release --bins --examples
node tests/e2e.mjs                                      # relay, client and Chrome; needs playwright
node tests/view.mjs                                     # deskstream-view: pairing, login, PIN, codecs
node tests/servers.mjs                                  # one machine at two relays
node tests/proxy.mjs                                    # a computer that shares through an HTTP proxy
node tests/access.mjs                                   # the PIN, and a relay behind a proxy with a login
node tests/allowed.mjs                                  # which addresses may connect past such a proxy
node tests/start.mjs                                    # join, share start and stop, and login instead of pairing
node tests/login.mjs                                    # the login of the page, alone and behind such a proxy
tests/portal/desktop.sh node tests/e2e.mjs              # the same on a real Wayland desktop
tests/portal/desktop.sh node tests/window.mjs           # the window of deskstream-view: mouse, keys, sound
target/release/examples/relay_load URL CODE 40 10       # relay delay and loss at 40 Mbps
```

## Releasing

Every change to `main` becomes a release: GitHub builds and tests everything, then publishes the image and the downloads. The last number of the version goes up by itself. For a larger step, set `version` in `Cargo.toml`, such as `0.2.0`, and build once so that `Cargo.lock` follows. Pull requests are built and tested the same way, without publishing.

After a release, the two AUR packages in `deploy/aur` are built from it and updated. This needs the secret `AUR_SSH_KEY` in the repository: a private key that is registered in the AUR account. Without it, only that step is skipped. The versions in `deploy/aur` stay as they are, as the right ones are filled in on the way.

## Not there yet

- In `deskstream-view`: files, recording, the microphone, guests, and servers behind Cloudflare Access.
- On Linux, the lock screen of a session that is not shared.

## Layout

```
crates/wire      packets, error correction, encryption, messages
crates/media     capture, encoding, sound, input; linux.c is the PipeWire and FFmpeg part, kms.c the login screen
crates/input-driver  the driver for Windows behind the mouse and keyboard that games hear
crates/net       connections to the relay, for the two below
crates/client    deskstream, as a library for the window too
crates/ui        deskstream-ui: the window and the icon beside the clock
crates/viewer    deskstream-view; decode.c is the FFmpeg part, decode_windows.rs the one for Windows
crates/server    deskstream-server
web/             the viewer: plain JavaScript, no build step, compiled into the relay
```

## License

[MIT](LICENSE)
