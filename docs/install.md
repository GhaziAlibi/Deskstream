# Install on a computer

This is for the computers whose screen you share. The device you only watch from needs nothing but a browser, or [the viewer](desktop-viewer.md#install), which is a download of its own. The server is [another program](server.md) and does not belong on these computers.

You get two programs: `deskstream` (the command) and `deskstream-ui` ([the window](window.md) and the icon beside the clock), which is also in the menu of programs, as **Deskstream**.

## Windows

Download `deskstream-windows-x86_64-setup.exe` from the [releases](https://github.com/GhaziAlibi/Deskstream/releases) and run it. It needs no administrator rights. It installs for your user, in `%LOCALAPPDATA%\Programs\Deskstream`, puts `deskstream` on the PATH and **Deskstream** in the Start menu, and can start sharing at login.

It is not signed, so Windows may warn about an unknown publisher. Check the file against `SHA256SUMS` on the same page, then choose More info, Run anyway.

`/S` installs it without questions, and `/D=C:\folder`, as the last option, to another folder.

Without an installer, take `deskstream-windows-x86_64.zip`. Keep `deskstream-input.dll` beside `deskstream.exe`, as [games](windows-games.md) need it.

To see the login screen, or to accept questions about administrator rights, you also need [the service](windows-service.md).

## Arch and CachyOS

From the AUR, [`deskstream-bin`](https://aur.archlinux.org/packages/deskstream-bin), or [`deskstream`](https://aur.archlinux.org/packages/deskstream) to compile it:

```sh
yay -S deskstream-bin
```

Or download `deskstream-linux-arch-x86_64.tar.gz` from the [releases](https://github.com/GhaziAlibi/Deskstream/releases) and install what it needs:

```sh
sudo pacman -S --needed ffmpeg pipewire opus libdrm libva libglvnd libxkbcommon-x11 wayland
```

## Ubuntu 24.04

Download `deskstream-linux-ubuntu-24.04-x86_64.tar.gz` from the [releases](https://github.com/GhaziAlibi/Deskstream/releases) and install what it needs:

```sh
sudo apt install libavcodec60 libavfilter9 libswscale7 libpipewire-0.3-0t64 libopus0 libdrm2 libva2 libegl1 libxkbcommon0 libwayland-egl1
```

## The files of a Linux download

In the unpacked folder:

```sh
sudo install -m755 deskstream deskstream-ui /usr/local/bin/
sudo install -Dm644 deskstream.desktop -t /usr/local/share/applications/
sudo install -Dm644 deskstream.svg -t /usr/local/share/icons/hicolor/scalable/apps/
```

The last two put the window in the menu of programs.

Each Linux download fits only the FFmpeg version of its system. If yours says that `libavcodec.so` is missing, [compile it](development.md#build-for-linux).

## Share without being asked

After `join`, or **Share this screen**, the computer is shared until you stop it, log out or restart. To have it shared again without asking:

Turn on **Share again by itself** in the window under **Sharing**, or run:

```sh
deskstream set on_start=true
```

The computer is then shared after every login, also if you stopped sharing before, and whenever the icon beside the clock starts. Whoever is watching is not cut off by this change.

- **Windows:** the installer offers it too. The icon beside the clock then starts at every login and begins to share. With the `.zip`, `windows-autostart.ps1` can make a scheduled task for it instead: run it once in PowerShell, from the folder that holds `deskstream-ui.exe`.
- **Linux without systemd:** only the icon starts it, so turn that on too.

The icon itself starts at login if you turn on **Show the icon beside the clock** under **More**.

## Update

- **Windows:** choose **Quit** in the menu of the icon beside the clock, which also stops sharing and [the service](windows-service.md). Then run the new installer. If you use the service, run `deskstream service on` afterwards, as administrator: it runs a copy of its own, which this updates and starts again.
- **Linux:** update the package or replace the files, then run `deskstream share start`, which starts sharing again with the new version. If you share the [login screen](linux-login-screen.md) from a copy, run `deskstream login-screen on` again.

Up to version 0.1.32, `deskstream-view` came with Deskstream. The Windows installer and the packages now take it away on an update. To keep it, [install it on its own](desktop-viewer.md#install). It still knows your servers and computers.

The server is [updated on its own](server.md#update), and with it the page you watch in. `deskstream version` prints the version of the computer you share.

## Remove

- **Windows:** first run `deskstream service off` as administrator, if you use the service, because the uninstaller cannot remove it, and stops when it is there. Then uninstall Deskstream in the settings of Windows. It asks whether to delete your settings too.
- **Linux:** run `deskstream share stop`, and `deskstream login-screen off` if you use that. Then remove the package or the files. Your settings stay in `~/.config/deskstream`.

`deskstream leave SERVER` takes a computer off a server. On the server, `deskstream-server remove NAME` does.
