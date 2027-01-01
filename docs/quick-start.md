# Quick start

You need a Linux server that your computers can reach: a VPS, or any machine that stays on at home. This page uses the simplest setup, where the server makes its own certificate and browsers warn about it once. For a real certificate, see [Hosting on the internet](hosting.md).

`203.0.113.5` stands for the address of your server on all these pages.

## 1. On the server

With Docker:

```sh
docker run -d --name deskstream --restart unless-stopped -p 8443:8443/tcp -p 8443:8443/udp -v deskstream:/var/lib/deskstream ghcr.io/ghazialibi/deskstream
docker exec deskstream deskstream-server allow
```

Without Docker, on Linux with systemd, compile it with Rust in a copy of the [repository](https://github.com/GhaziAlibi/Deskstream):

```sh
cargo build --release -p server
./target/release/deskstream-server start
```

Both let new computers join for the next 10 minutes. The server uses port 8443, TCP and UDP. Open it yourself if a firewall is in the way.

## 2. On the computer you share

[Install Deskstream](install.md). Then, within those 10 minutes, open **Deskstream** from the menu of programs, type the address of the server and click **Join**. Or in a terminal:

```sh
deskstream join 203.0.113.5
```

This also starts sharing, in the background, with mouse and keyboard. On Linux, your desktop may ask which screen to share.

`join` prints a code and a link, and the window shows them. For new ones, click **Pair a browser** under **Servers**.

## 3. On the device you watch from

Open the link. Or open `https://203.0.113.5:8443`, click **Add computer** and type the code.

The browser warns about the certificate, because the server made its own. Choose Advanced, then Proceed.

A code works once, for 5 minutes. For one more browser, make another with `deskstream pair`.

## Next

- Stop and start sharing: `deskstream share stop` and `deskstream share start`, or the button in [the window](window.md).
- Share by itself after a login: [Share without being asked](install.md#share-without-being-asked).
- See all your computers after one login, without codes: [Login instead of pairing](access.md#login-instead-of-pairing).
- Ask for a [PIN](access.md#pin) on every visit.
- See the Windows login screen, or accept questions about administrator rights: [The Windows service](windows-service.md).
