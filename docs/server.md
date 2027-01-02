# The server

The server, or relay, passes the picture from the computer you share to those who watch. It belongs on a Linux machine that both can reach, and needs no graphics card and no screen. **Only this machine runs `deskstream-server`.** The computers you share get [another program](install.md).

This page covers the program itself. How to put it on the internet with a domain is in [Hosting on the internet](hosting.md).

## With systemd

Compile it with Rust, in a copy of the [repository](https://github.com/GhaziAlibi/Deskstream), and start it:

```sh
cargo build --release -p server
./target/release/deskstream-server start
```

`start` asks for your password, copies the program to `/usr/local/bin`, writes `/etc/deskstream/server.toml` if there is none, and runs the server now and after every reboot, as your user. Then it lets new computers join for 10 minutes. It never touches your firewall.

To turn it off until the next `start`, run `deskstream-server stop`.

## With Docker

On a home network or a VPN:

```sh
docker run -d --name deskstream --restart unless-stopped -p 8443:8443/tcp -p 8443:8443/udp -v deskstream:/var/lib/deskstream ghcr.io/ghazialibi/deskstream
docker exec deskstream deskstream-server allow
```

Computers then join with the address of the machine that runs Docker. Every command below works as `docker exec deskstream deskstream-server ...`.

On a VPS, use one of the two [Docker Compose files](hosting.md#with-docker-compose).

To build the image yourself: `docker build -t ghcr.io/ghazialibi/deskstream .`

## Without either

`deskstream-server run` runs it in the terminal, and needs no config file. Run `deskstream-server allow` in another terminal to let computers join.

## Update

**The page that browsers show is part of the server.** A fix in it reaches you only when you update the server and then reload the page, even if the computers you share are up to date.

- **With systemd:** compile the new version and run its `start` again.
- **With Docker:** get the new image and remove the old container. Then use the `docker run` command [from above](#with-docker) again. The volume keeps the data.

  ```sh
  docker pull ghcr.io/ghazialibi/deskstream
  docker rm -f deskstream
  ```

- **With Docker Compose:** the same with your file, for example:

  ```sh
  docker compose -f deploy/compose.direct.yaml pull
  docker compose -f deploy/compose.direct.yaml up -d
  ```

This cuts off whoever is watching for a moment.

## Commands

| Command | What it does |
|---|---|
| `deskstream-server start` | Installs it, runs it now and after every boot, and lets computers join for 10 minutes |
| `deskstream-server allow` | Only lets computers join for 10 minutes. Interrupts nobody |
| `deskstream-server stop` | Stops it, and does not start it again |
| `deskstream-server run` | Runs it in this terminal or in a container |
| `deskstream-server enroll NAME` | Prints a code that registers one computer under this name. It works once, for 10 minutes |
| `deskstream-server devices` | Lists the registered computers |
| `deskstream-server remove NAME` | Takes one off, and cuts it off within a few seconds |

All take `--config FILE`. The default is `/etc/deskstream/server.toml`. For `start`, the file and the `state_dir` in it cannot be in a home folder or under `/tmp`, as the service does not see those.

## Let a computer join

A computer that is new to the server gets in one of three ways:

- **Within 10 minutes** after `deskstream-server start` or `deskstream-server allow`, with nothing but the address.
- **With a code from the page**, at any time, if the server has a [login](access.md#login). `deskstream join` opens the page, you log in, and you type the code it shows into the terminal or the window.
- **With a code from `deskstream-server enroll NAME`.** That command prints what to run on the computer. In the window, open **I have a code from the server** below the address.

Without a login, and after the 10 minutes, `join` only works again after `deskstream-server allow`.

## Ports

Everything uses one port: UDP for the media (QUIC), and TCP for the page and wherever UDP is blocked.

| Setup | Port |
|---|---|
| `deskstream-server start` or the Docker image, without a config of your own | 8443, TCP and UDP |
| A config that does not set `listen`, and `deploy/compose.direct.yaml` | 443, TCP and UDP |
| [Behind Cloudflare](hosting.md#behind-cloudflare) | None has to be open |

## The config

`/etc/deskstream/server.toml`. Without this file, the server makes its own certificate and listens on port 8443, as if it said:

```toml
self_signed = true
listen = "[::]:8443"
```

After a change:

```sh
sudo systemctl restart deskstream-server
```

`deskstream-server start` leaves a running server alone when only the config is new. It also replaces a config that still has `stream.example.com` in it, as that is the example.

| Key | Default | What it does |
|---|---|---|
| `domain` | | The name of the server. Not needed with `self_signed` or `public_url` |
| `listen` | `"[::]:443"` | Address and port |
| `acme_email` | | Gets certificates from Let's Encrypt |
| `cert`, `key` | | Certificate files instead. They are read again when they change |
| `self_signed` | `false` | The server makes its own certificate instead |
| `max_mbps_per_session` | `80` | Most megabits a second that one shared computer may send. Every viewer gets a copy of that |
| `login_opens` | `false` | [Login instead of pairing](access.md#login-instead-of-pairing). Needs `[login]` |
| `timing_log` | `false` | Logs the traffic of every viewer, to [find a delay](troubleshooting.md#a-delay) |
| `state_dir` | `"/var/lib/deskstream"` | Where it keeps its keys and the registered computers |
| `public_url` | | The address of the page [behind a proxy](hosting.md#behind-cloudflare) |
| `trusted_proxies` | `["127.0.0.1", "::1"]` | Where that proxy connects from: addresses, or networks such as `"172.18.0.0/16"` |
| `client_ip_header` | `"x-forwarded-for"` | The header in which the proxy names the browser's address. For Cloudflare: `"cf-connecting-ip"` |
| `only_allowed_ips` | `false` | [Direct connections only from chosen addresses](hosting.md#only-from-your-own-addresses). Needs `public_url` and `[login]` |
| `direct_video` | | [The picture skips the proxy](hosting.md#let-the-picture-skip-the-proxy). Needs `only_allowed_ips` and `self_signed` |
| `acme_directory`, `acme_root` | | Another certificate authority than Let's Encrypt, and its root certificate |

Set exactly one of `acme_email`, `cert` with `key`, or `self_signed`.

The [login](access.md#login) is a section of its own. It goes at the end of the file, as every key below `[login]` belongs to it:

```toml
[login]
user = "me"
password = "pbkdf2-sha256:600000:..."
```

Examples to start from: [`deploy/server.toml`](https://github.com/GhaziAlibi/Deskstream/blob/main/deploy/server.toml) and [`deploy/server-cloudflare.toml`](https://github.com/GhaziAlibi/Deskstream/blob/main/deploy/server-cloudflare.toml).

## Logs and data

`journalctl -u deskstream-server`, or `docker logs deskstream`.

Keep `/var/lib/deskstream`, or the Docker volume. It holds the key of the server and the list of computers. Without it, every computer has to join again.
