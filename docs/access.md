# Who gets in

There are three ways to let a browser open a computer, and a PIN to go with them:

| | How it works | Good for |
|---|---|---|
| [Pairing](#pairing) | Each browser is let in once, with a code or a link | A few devices of your own. Always available |
| [Login instead of pairing](#login-instead-of-pairing) | Whoever logs in to the server's page sees all computers | Many computers, or changing devices |
| [Guest links](guests.md) | Somebody else watches for as long as you share with them | Showing your screen to others |

A [login](#login) for the page works with each of them. Without one, anybody who knows the address can open the page, but no computer.

## Pairing

`deskstream join` prints a code and a link. For one more browser, run this on the computer you share, or click **Pair a browser** in the window under **Servers**:

```sh
deskstream pair
```

On the device to watch from, open the link. Or open the server's page, click **Add computer** and type the code.

- A code works once, for 5 minutes, and only while the screen is shared.
- Whoever has it can use it, so keep it private.
- The browser stays paired until you remove it, with `deskstream unpair FINGERPRINT` or in the window under **Servers**. `deskstream viewers` lists the paired browsers. A browser shows its own fingerprint on the page under **This browser**.

## Login

To make the page ask for a user and a password, make the login on your computer, with the program that shares the screen:

```sh
deskstream password USER
```

In the window, this is **Make a login** under **More**. The password has at least 8 characters.

Put what it prints at the end of `/etc/deskstream/server.toml` **on the server**:

```toml
[login]
user = "me"
password = "pbkdf2-sha256:600000:..."   # a hash; the password itself is refused here
```

Then restart it there: `sudo systemctl restart deskstream-server`. With the [Docker Compose files](hosting.md#with-docker-compose), put the two values in `deploy/.env` instead, as `LOGIN_USER` and `LOGIN_PASSWORD`.

- A browser stays logged in for 30 days, or until you click **Log out**. Changing the user or the password logs out all of them.
- After 10 wrong tries, an address has to wait 15 minutes.
- A pairing or guest link works without the login, for its computer only. That browser can return to it for 12 hours after its last visit. A code typed by hand needs the login.
- Computers that share need no login. With one, a new computer can join at any time, [with a code from the page](server.md#let-a-computer-join).
- Behind Cloudflare Access, people pass that first and then this one. Leave `[login]` out to have only Access.

## Login instead of pairing

With this line in `server.toml`, above `[login]`, every browser that logs in sees the computers on the server and can open them, without pairing:

```toml
login_opens = true
```

With Docker Compose, set `LOGIN_OPENS=true` in `deploy/.env`.

**Each computer has to agree.** Joining such a server counts as that. A computer that joined before keeps to pairing until you run `deskstream join` with that server again, or:

```sh
deskstream login-opens on       # `off` to stay out
```

In the window, this is **Logging in there is enough** under **Servers**. With several servers, name the one you mean: `deskstream login-opens on SERVER`.

**What this means for safety.** The login then protects your computers as well as the page: whoever has the password, or controls the server, can see and use every computer that agreed. A [PIN](#pin) on the computer helps against a stolen password. It helps less against somebody who controls the server, as they could change the page and read the PIN as you type it.

`deskstream unpair` does not keep out a browser that can log in. Change the password for that.

## PIN

A paired browser is enough to control the computer, and so is the login with `login_opens`. To ask for a PIN as well, on every visit:

```sh
deskstream pin              # deskstream pin --remove to stop
```

In the window, this is **Set a PIN** under **Settings**. It has 6 to 64 characters.

- The computer checks it, not the server.
- After 10 wrong tries in a row, that browser is no longer paired.
- Browsers that only logged in share 10 tries among them. After that, none of them gets in until you set the PIN again.
- A page that loses its connection can return within 5 minutes without the PIN.
- Guests are not asked.

The [Windows service](windows-service.md) and the [Linux login screen](linux-login-screen.md) always have a PIN of their own.
