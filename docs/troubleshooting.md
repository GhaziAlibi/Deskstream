# When something is wrong

## Where to look

| What | Where |
|---|---|
| How things are | `deskstream status` |
| What sharing had to say | `deskstream share log`, or **Show the log** in the window under **More** |
| The same on Linux with systemd | `journalctl --user -u deskstream` |
| The [Windows service](windows-service.md) | `C:\Program Files\Deskstream\service\log.txt`, as administrator |
| The [Linux login screen](linux-login-screen.md) | `journalctl -u deskstream-login` |
| The server | On the server: `journalctl -u deskstream-server`, or `docker logs` |

## Joining

| What happens | What to do |
|---|---|
| The server asks for a code, or refuses a new computer | More than 10 minutes have passed since it was opened for new computers. See [Let a computer join](server.md#let-a-computer-join) |
| The server does not answer | Is its port open, for TCP and UDP? See [Ports](server.md#ports) |
| Linux says that `libavcodec.so` is missing | The download fits another FFmpeg version. [Compile it](development.md#build-for-linux) |

## Opening a computer

| The page says | What to do |
|---|---|
| "Open this page over HTTPS." | Use the address with `https://` |
| "This browser is not paired with NAME" | Run `deskstream pair` on the computer and type the code |
| "NAME is not here" | Is it shared? Run `deskstream share start` on it |
| "NAME is busy" | Somebody watches through [another server](several-servers.md) |
| "This browser has no WebCodecs support." | Update the browser, or use another one |
| "The server calls itself ..." | The `domain` in `server.toml` is not the name you opened |

A code works once, for 5 minutes, and only while the screen is shared.

## Sharing

| What happens | What to do |
|---|---|
| "Waiting for permission" | The desktop of the shared computer asks whether its screen may be shared. Answer its dialog there |
| Sharing ended by itself | `deskstream status` and the window say why. `deskstream share log` says more |
| "no GPU encoder works, using the CPU" in the log | The lines below it say what each encoder answered. Sharing works, but takes more of the processor, and may not reach 120 fps |

## Mouse, keyboard and sound

- **Only watching:** turn on **Use the mouse and keyboard** in the [settings](settings.md).
- **Windows ignores you while some program is in front:** it runs as administrator. Use the [service](windows-service.md).
- **A game ignores you:** see [Games on Windows](windows-games.md).
- **The view spins or jumps in a game:** click [**Capture mouse**](watching.md#mouse-and-keyboard). Without it, the page sends where the pointer is, and such games take that for a large movement.
- **A click works only while you hold another button:** the server is older than 0.1.25, which lost clicks while the mouse was captured. [Update the server](server.md#update) and reload the page.
- **No sound:** click the page once. Browsers stay silent until then.
- **No microphone on Windows:** it needs a [virtual cable](watching.md#microphone).

## The frame rate

- It cannot be higher than what the display of the shared computer runs at. Set that to 120 Hz or more.
- The frame rate in **Statistics** counts frames drawn. Your screen shows no more than its refresh rate.
- Safari draws at most 60 fps until "Prefer Page Rendering Updates near 60fps" is turned off in its feature flags.
- [Find the best settings](settings.md#find-the-best-settings) for this computer and its line.

## A delay

1. On the computer you share, turn on **Log how long each step takes** in the window's settings, or run `deskstream set timing_log=true`.
2. Watch for a minute or two.
3. On that computer, click **Show the times** under **More**, or run `deskstream log > log.txt`.

It shows every two seconds how long capture, encoding, sending and input took, and what the viewer measured.

The server can log the traffic to each viewer too, with `timing_log = true` in `server.toml`, above `[login]`, or `TIMING_LOG=true` in `deploy/.env`. It goes to the log of the server.

Both hold numbers only, nothing that was on the screen or typed, and are off by default.

## More detail

Set these in the environment before `deskstream share`:

- `DESKSTREAM_DEBUG=1` logs frame counts and what viewers report.
- `DESKSTREAM_FFMPEG_LOG=1` shows FFmpeg's messages.
