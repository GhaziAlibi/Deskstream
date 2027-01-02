# Deskstream

Share a Windows or Linux screen at 120 fps through your own server, and watch and control it from any current browser, or from a [window of its own](docs/desktop-viewer.md). Small programs, no WebRTC.

```mermaid
flowchart LR
    A["<b>Computer you share</b><br/>capture, encode, encrypt"]
    B["<b>Your server (relay)</b><br/>passes on ciphertext"]
    C["<b>Device you watch from</b><br/>decrypt, decode, draw"]
    A -- QUIC --> B -- QUIC --> C
```

- **Private:** the server passes the picture on encrypted and cannot read it. [How that works, and its one limit](docs/security.md)
- **More than a picture:** mouse, keyboard, sound, text, files, a microphone, several displays and [recording](docs/watching.md)
- **The whole computer:** also the [login and lock screen of Windows](docs/windows-service.md)
- **For others too:** [guests](docs/guests.md) watch with a link

## Quick start

**1. On a Linux server** that your computers can reach:

```sh
docker run -d --name deskstream --restart unless-stopped -p 8443:8443/tcp -p 8443:8443/udp -v deskstream:/var/lib/deskstream ghcr.io/ghazialibi/deskstream
docker exec deskstream deskstream-server allow      # lets computers join for 10 minutes
```

Or [without Docker](docs/server.md#with-systemd).

**2. On the computer you share,** install Deskstream:

- **Windows:** `deskstream-windows-x86_64-setup.exe` from the [releases](https://github.com/GhaziAlibi/Deskstream/releases)
- **Arch, CachyOS:** `yay -S deskstream-bin`
- **Ubuntu 24.04:** [a download and what it needs](docs/install.md#ubuntu-2404)

Open **Deskstream** from the menu of programs, type the address of the server and click **Join**. Or in a terminal:

```sh
deskstream join SERVER_IP
```

**3. On the device you watch from,** open the link that `join` prints. In the window, **Pair a browser** under **Servers** shows one. The browser warns about the certificate, because the server made its own. Or [install the viewer](docs/desktop-viewer.md#install) and paste the link there.

The same with more words: [Quick start](docs/quick-start.md).

## Documentation

[All pages in order](docs/index.md), or straight to one:

| | |
|---|---|
| **Set up** | [Quick start](docs/quick-start.md) · [Install on a computer](docs/install.md) · [The server](docs/server.md) · [Hosting on the internet](docs/hosting.md) |
| **Use** | [Who gets in](docs/access.md) · [Watching in a browser](docs/watching.md) · [Guests](docs/guests.md) · [Watching without a browser](docs/desktop-viewer.md) · [The window](docs/window.md) · [Settings](docs/settings.md) · [Several servers](docs/several-servers.md) |
| **The whole computer** | [The Windows service](docs/windows-service.md) · [Games on Windows](docs/windows-games.md) · [The Linux login screen](docs/linux-login-screen.md) |
| **Look it up** | [Commands](docs/commands.md) · [When something is wrong](docs/troubleshooting.md) · [Security](docs/security.md) · [How it works](docs/how-it-works.md) · [Development](docs/development.md) |

## License

[MIT](LICENSE)
