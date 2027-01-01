# The window

**Deskstream** in the menu of programs, or `deskstream-ui`, does what the [`deskstream` command](commands.md) does, on the computer that is shared. It runs that command behind each button. Close it whenever you like: sharing goes on without it.

| Page | What is there |
|---|---|
| **Sharing** | Start and stop, [share again by itself](install.md#share-without-being-asked), who is watching, what viewers can do, and links for [guests](guests.md) |
| **Servers** | Join and leave [servers](several-servers.md), whether [logging in is enough](access.md#login-instead-of-pairing), and [paired browsers](access.md#pairing) |
| **Settings** | The [PIN](access.md#pin) and the [settings](settings.md). Only the lines you change are written, and your comments stay. Sharing starts again to use them |
| **More** | What starts at login, [the best settings](settings.md#find-the-best-settings), the [Windows service](windows-service.md) with [games](windows-games.md), the [Linux login screen](linux-login-screen.md), a [login](access.md#login) for the server, and [logs](troubleshooting.md) |

Ctrl+1 to Ctrl+4 open these pages, and Ctrl+W closes the window. Right-click a browser to copy its fingerprint.

## The icon beside the clock

It tells whether the computer is shared: grey when it is not, green when it is, with a red dot while somebody watches. It comes with the window and stays when you close that. A click opens the window again.

**Quit** in its menu ends everything: it closes the window and stops sharing, like `deskstream share stop`. On Windows, both also stop the [service](windows-service.md#stop-it-for-a-while).

To have the icon after every login, turn on **Show the icon beside the clock** under **More**. On Windows, it is there anyway while **Share again by itself** is on. `deskstream-ui tray` shows only the icon.

GNOME shows such icons only with an extension such as AppIndicator.
