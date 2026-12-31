# The Windows service

Ordinary programs can neither see nor use the login screen, the lock screen and questions about administrator rights. Windows also ignores what viewers type and click while a program that runs as administrator is in front. A service can do all of this.

The service is **a second machine on your server**, beside the normal one. Its name ends in `-service`.

## Service or normal sharing?

| | Normal sharing | The service |
|---|---|---|
| Name on the server | The name of the computer | The same, with `-service` at the end |
| Runs | From when you share until you stop it or log out | From the start of Windows, before anybody logs in, until you [stop it](#stop-it-for-a-while) |
| Login and lock screen | No | Yes |
| Administrator questions and programs | Seen or used only at the computer itself | Yes |
| [Games that ignore viewers](windows-games.md) | No | With a driver, off by default |
| Ctrl+Alt+Del button | No | Yes |
| Files | Yes, if turned on | No |
| PIN | If you set one | Always, its own |
| Paired browsers | Its own | Its own |
| Settings | The window and `deskstream set` | [A file of its own](#its-settings) |
| Needs an administrator | No | To turn on, change and remove. Not to stop and start |

**Which one?**

- To work on a computer where you are logged in, or to send files: normal sharing.
- To reach a computer after a restart, to unlock it, to install programs, or for a game that ignores normal sharing: the service.
- You can have both, and choose one on the server's page each time.

Whoever opens the service can do anything on the computer, so choose its PIN well.

## Turn it on

In the window, choose **Turn it on** under **More**, **Login and lock screen**. Or right-click the Start button, choose **Terminal (Admin)**, and run this with the address of your server:

```sh
deskstream service on 203.0.113.5
```

It asks for a new PIN and joins the server like [any new computer](server.md#let-a-computer-join). Then it prints a code to pair a browser, or tells you to log in if [that is enough](access.md#login-instead-of-pairing) on your server.

| Command, as administrator | What it does |
|---|---|
| `deskstream service pair` | Prints a code for one more browser |
| `deskstream service games on` | Lets [games](windows-games.md) hear viewers |
| `deskstream service on` | Without an address: applies an update or a change to its settings, and starts it if it was stopped |
| `deskstream service off` | Removes the service and the driver for games. Its key, PIN and browsers stay in its folder |

**After an update of Deskstream, run `deskstream service on` again.** The service runs a copy of its own in `C:\Program Files\Deskstream`.

## Stop it for a while

**Stop sharing** in the window, **Stop sharing** or **Quit** in the menu of the icon, and `deskstream share stop` end normal sharing and the service together. This works without administrator rights, for whoever is logged in at the computer.

The service then stays off, also after a restart. **If you stop it from afar, you cannot get back in.** Somebody at the computer has to start it again, with **Share this screen** or `deskstream share start`. Both also start normal sharing, if this user has joined a server.

- Normal sharing that starts [at login](install.md#share-without-being-asked) does not bring the service back. The icon does, when it starts and **Share when Deskstream starts** is on.
- While only the service runs, the window and the icon say "Shared by the service". `deskstream status` tells whether it runs. None of them shows who is watching through it.
- Turning off **Sharing is allowed** in the window's settings while the screen is shared stops the service too.
- If this user has joined no server, the window has no button to stop it. Use the icon or the command.
- A service from an older version can be stopped this way only after you have run `deskstream service on` again, as administrator.

## Its settings

They are in `C:\Program Files\Deskstream\service\client.toml`, with the same [keys](settings.md#all-settings) as the normal ones. Only administrators can open that folder. The window's **Settings** page changes only normal sharing.

To change them, open the file in an editor that you started as administrator, save it, and run `deskstream service on` in a terminal as administrator.

`files` has no effect there.

## When it does not work

It writes to `C:\Program Files\Deskstream\service\log.txt`.
