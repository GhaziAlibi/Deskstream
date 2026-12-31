# Games on Windows

Many games ignore mouse and keyboard input that a program makes. For those, the [Windows service](windows-service.md) can install a small driver. What viewers do then comes from a keyboard and a mouse that Windows treats like any other.

> **It is off by default, because an online game may refuse it or even ban you.** Read the rules of yours first. It has not been tested with a real game or with a program against cheating, so nobody can promise that it works with yours, or that your account is safe.

## Turn it on

You need the [service](windows-service.md) first.

In the window, turn on **Mouse and keyboard in games** under **More**, **Login and lock screen**. Or in a terminal opened as administrator:

```sh
deskstream service games on       # `off` removes the driver
```

This cuts off whoever is watching through the service for a moment. A service that you [stopped](windows-service.md#stop-it-for-a-while) stays stopped.

**Then open the machine whose name ends in `-service`.** Only its viewers get the driver. Normal sharing does not change.

In games that turn the view with the mouse, also use [Capture mouse](watching.md#mouse-and-keyboard) in the viewer.

## What it does

- It adds a "Deskstream keyboard" and a "Deskstream mouse". They are plugged in when somebody first uses them, and removed a minute after the last viewer has left.
- They hide from nothing, so a game can see them. Some games also forbid playing from afar.
- On a display that is not the main one, only the position of the mouse still comes from a program.
- The driver runs outside the kernel, and works with Secure Boot and Memory Integrity on.
- It is not signed by Microsoft. So the service makes a certificate on your computer, signs this driver with it, deletes the key, and lets Windows trust the certificate.
- `deskstream service games off` removes the driver, the devices and the certificate. `deskstream service off` does too.

## When a game still ignores you

- Check that you opened the machine with `-service` at the end.
- Without the installer, `deskstream-input.dll` has to be beside `deskstream.exe` when you run the command.
- Viewers must be allowed to use mouse and keyboard: `allow_input = true` in [the settings of the service](windows-service.md#its-settings).
