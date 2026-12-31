# The Linux login screen

Ordinary programs can neither see nor use the login screen. A service can, on Linux with systemd. It is **a second machine on your server**, beside the normal one. Its name ends in `-login`, and it has its own paired browsers and always a PIN.

It shows the login screen, and a black picture while somebody is logged in. Your own session is never shown or controlled this way: use the normal machine for that.

## Turn it on

In the window, choose **Turn it on** under **More**, **Login screen**. Or in a terminal, with the address of your server:

```sh
deskstream login-screen on 203.0.113.5
```

It asks for your password, as it runs as root, and for a new PIN. Then it joins the server like [any new computer](server.md#let-a-computer-join).

`deskstream login-screen pair` prints a code for one more browser, and `deskstream login-screen off` removes the service.

If `deskstream` is in a place that others can write to, the service runs a copy, and `on` says so. Then run `deskstream login-screen on` again after an update.

## Good to know

- It reads the screen from the graphics card and types through a virtual keyboard, which needs `/dev/uinput`.
- It has no sound, text, files or microphone, and at most 60 fps.
- Its settings are in `/etc/deskstream/login/client.toml`. After a change, run `deskstream login-screen on` again.
- After `off`, its key, PIN and browsers stay in that folder.
- When it does not work: `journalctl -u deskstream-login`.
- The lock screen of a session that is not shared cannot be reached this way.
