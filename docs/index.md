# Deskstream

Share a Windows or Linux screen at 120 fps through your own server, and watch and control it from any current browser, or from a [window of its own](desktop-viewer.md).

```mermaid
flowchart LR
    A["<b>Computer you share</b><br/>capture, encode, encrypt"]
    B["<b>Your server (relay)</b><br/>passes on ciphertext"]
    C["<b>Device you watch from</b><br/>decrypt, decode, draw"]
    A -- QUIC --> B -- QUIC --> C
```

There are three places, and each needs something else:

| Place | What it needs |
|---|---|
| **The server**, a Linux machine that both others can reach | `deskstream-server`, also called the relay. Only here |
| **The computer you share**, with Windows or Linux | `deskstream`, with its window |
| **The device you watch from** | A browser. Nothing to install |

The server only passes the picture on. It cannot read it, see [Security](security.md).

## Start here

1. [Quick start](quick-start.md): from nothing to a shared screen
2. [Install on a computer](install.md): Windows, Arch, Ubuntu, updates, removal
3. [The server](server.md): systemd or Docker, letting computers join, all of `server.toml`
4. [Hosting on the internet](hosting.md): with your own domain, or behind Cloudflare

## Use it

5. [Who gets in](access.md): pairing codes, a login, a PIN
6. [Watching in a browser](watching.md): displays, quality, files, recording, sound, microphone
7. [Guests](guests.md): let somebody else watch
8. [Watching without a browser](desktop-viewer.md): `deskstream-view`, a download of its own
9. [The window](window.md): Deskstream on the computer you share, and its icon
10. [Settings](settings.md): every setting, and how to find the best ones
11. [Several servers](several-servers.md): one computer on more than one

## The whole computer

12. [The Windows service](windows-service.md): login and lock screen, and which of the two to use
13. [Games on Windows](windows-games.md): when a game ignores your mouse and keyboard
14. [The Linux login screen](linux-login-screen.md)

## Look it up

15. [Commands](commands.md)
16. [When something is wrong](troubleshooting.md)
17. [Security](security.md)
18. [How it works](how-it-works.md)
19. [Development](development.md): building, tests, releases, what is not there yet
