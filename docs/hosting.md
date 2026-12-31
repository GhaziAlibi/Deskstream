# Hosting on the internet

On a home network or a VPN, the setup of the [quick start](quick-start.md) is enough. On a VPS, choose one of two:

| | [Direct](#direct) | [Behind Cloudflare](#behind-cloudflare) |
|---|---|---|
| Browsers use | QUIC, or TCP where UDP is blocked | TCP only: more delay, and stutter on bad networks. [This can be avoided](#let-the-picture-skip-the-proxy) |
| Computers that share use | QUIC, or TCP where UDP is blocked | TCP through Cloudflare, or [QUIC past it](#less-delay-for-computers) |
| Open to the internet | Port 443, TCP and UDP | Nothing |
| Login | [User and password](access.md#login), if you set them | The same, and Cloudflare Access before it |
| Guests | Open the link | Also have to pass Cloudflare Access |
| Who could alter the page | Whoever runs the VPS | Also Cloudflare |

Set a [login](access.md#login) and a [PIN](access.md#pin) with either one.

## Direct

With a real certificate, the browser shows no warning.

1. Point the domain at the server, with an A record, and an AAAA record if it has IPv6.
2. Open port 443 for TCP and UDP.
3. Put this in `/etc/deskstream/server.toml`, with your own name and address:

   ```toml
   domain = "stream.example.com"
   acme_email = "you@example.com"
   ```

4. Run `deskstream-server start`. If the server was running already, run `sudo systemctl restart deskstream-server` instead, and then `deskstream-server allow`.
5. On each computer, `deskstream join stream.example.com`.

**Behind a proxy of your own**, keep the speed by passing TCP and UDP through unchanged: nginx `stream`, or Traefik TCP and UDP routers with TLS passthrough.

## Behind Cloudflare

This also works with any other HTTP proxy that carries WebSockets. HTTP proxies do not pass on QUIC, so browsers and computers use TCP.

1. Put [`deploy/server-cloudflare.toml`](https://github.com/GhaziAlibi/Deskstream/blob/main/deploy/server-cloudflare.toml) in `/etc/deskstream/server.toml` with your own name, and run `deskstream-server start`. If the server was running already, restart it as above.
2. In Cloudflare, create a tunnel and an Access application for that name. [`deploy/cloudflared.yml`](https://github.com/GhaziAlibi/Deskstream/blob/main/deploy/cloudflared.yml) shows the settings of the tunnel.
3. Add a second Access application for the path `/computer` of that name, with a **Bypass** policy for everyone. Computers connect there and cannot log in to Access. The relay refuses browsers at that path. It lets in only computers it knows, and [new ones](server.md#let-a-computer-join).
4. On each computer, `deskstream join https://stream.example.com`. No port has to be open. A computer that joined by IP address before moves to this address, and stays paired with its browsers.

With `public_url` set, browsers get in only through the proxy. The relay refuses their connections over TCP from any address that is not in `trusted_proxies`, and over QUIC unless you turn on [direct video](#let-the-picture-skip-the-proxy). If the proxy runs in another container, add its network there and do not publish the TCP port, because Docker can make outside connections look as if they came from that network.

### Less delay for computers

A computer can go past Cloudflare over QUIC. Let it reach UDP port 8443 of the server, through a VPN such as Tailscale or by opening the port in the firewall, and use `deskstream join ADDRESS`. Links still have the public name.

### Only from your own addresses

If that UDP port is open to the internet, add this to `server.toml`, above `[login]`, which it needs:

```toml
only_allowed_ips = true
```

The page then has a section **Access** for whoever has logged in, with a **Stream** switch for each address. Computers can connect directly only from those addresses, at first from none. All others get no answer on the UDP port, so nobody can find the server behind Cloudflare by trying addresses. It does not stop a flood of traffic.

The list holds up to 64 addresses, or networks such as `203.0.113.0/24`. When your own address changes, open the page from that network and allow the new one.

### Let the picture skip the proxy

With `only_allowed_ips = true` and `self_signed = true`, browsers can go past the proxy too. Add the address of the server, with that port:

```toml
direct_video = "203.0.113.5:8443"
```

- **Who can use it.** Browsers that have logged in get picture, sound and input over QUIC straight from the server, if **Watch and control**, a second switch under **Access**, is on for their address. An address with only one of the two switches can do only that. Whoever loses it is cut off at once, and a browser goes on through the proxy.
- **Guests** with a link need not be on a list. Once the proxy has let them through and the link is good, the server answers their address too, until a minute after they leave, or until you kick them or stop sharing. A guest who opened the page over IPv6 while the server's address is IPv4 goes through the proxy.
- **IPv6.** The page may be opened over IPv6 while the server's address is IPv4. Then allow the IPv4 address of your network by hand.
- **Off for one browser:** **Direct video** under **This browser** on the page. **Statistics** in the viewer shows which way is in use, QUIC or TCP.
- Only those who have logged in, and guests, are told the server's address.

## With Docker Compose

This needs Docker Compose 2.23.1 or later, and a copy of the [repository](https://github.com/GhaziAlibi/Deskstream). Copy `deploy/.env.example` to `deploy/.env` and fill it in. Then:

```sh
docker compose -f deploy/compose.direct.yaml up -d          # or deploy/compose.cloudflare.yaml
docker exec deskstream-relay-1 deskstream-server allow
```

| In `deploy/.env` | For | What it is |
|---|---|---|
| `DOMAIN` | both | The name of the server |
| `LOGIN_USER`, `LOGIN_PASSWORD` | both | The [login](access.md#login). Empty: none |
| `LOGIN_OPENS` | both | `true`: [login instead of pairing](access.md#login-instead-of-pairing) |
| `TIMING_LOG` | both | `true`: log the traffic of every viewer, to [find a delay](troubleshooting.md#a-delay) |
| `ACME_EMAIL` | direct | Your address, for Let's Encrypt |
| `TUNNEL_TOKEN` | Cloudflare | The token of a tunnel made in Cloudflare's dashboard |
| `BIND` | Cloudflare | The address that computers can reach over UDP, such as that of a VPN. All of them by default |
| `UDP_PORT` | Cloudflare | The UDP port there. `8443` by default |

After a change, run the first command again.

`compose.cloudflare.yaml` replaces steps 1 and 2 on the server. In the settings of the tunnel in the dashboard, send the domain to `https://relay:8443`, and turn on "No TLS Verify" and "Protect with Access". Above it, add the same domain with the path `computer`, without "Protect with Access". Steps 3 and 4 stay the same.

It publishes UDP port 8443 on all addresses of the server. Set `BIND` to limit that. For `only_allowed_ips` and `direct_video`, add the lines to the config in `compose.cloudflare.yaml`, above `[login]`.
