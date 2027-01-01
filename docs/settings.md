# Settings

These are the settings of the computer you share. Those of the server are on [another page](server.md#the-config).

Change them in the window under **Settings**, or in a terminal:

```sh
deskstream set                          # list them
deskstream set fps=60 clipboard=true    # change some
```

Both keep your comments in the file, and start sharing again if it runs. If you edit the file yourself, run `deskstream share start` afterwards.

The file is `~/.config/deskstream/client.toml`, or `%APPDATA%\deskstream\client.toml` on Windows. The [Windows service](windows-service.md) and the [Linux login screen](linux-login-screen.md) each have a file of their own, which neither the window nor `deskstream set` changes.

## All settings

They stand under `[share]` in the file.

| Key | Default | In the window | What it does |
|---|---|---|---|
| `enabled` | `false` | Sharing is allowed | Nothing is shared without it. `join` and `share start` turn it on |
| `on_start` | `false` | Share again by itself, under **Sharing** | [Share without being asked](install.md#share-without-being-asked) |
| `allow_input` | `false` | Use the mouse and keyboard | Viewers can use both. The first `join` turns it on |
| `clipboard` | `false` | Copy and paste text | Text only, both ways |
| `files` | `false` | Send and get files | To and from [`Downloads/Deskstream`](watching.md#files) |
| `audio` | `true` | Hear the sound | |
| `microphone` | `false` | Speak into a microphone here | [A viewer's voice](watching.md#microphone) for programs on this computer |
| `microphone_device` | `"CABLE Input"` | Output of the virtual cable | Windows: part of the name of the output to play the voice into |
| `resolution` | `"native"` | Largest resolution | Or a limit such as `"1440p"`. Never enlarges |
| `fps` | `120` | Frame rate | 1 to 480 |
| `max_mbps` | `40` | Highest bitrate | Includes error correction |
| `min_scale` | `0.5` | Lowest resolution | How far the resolution may drop on a slow network before the frame rate suffers. It drops to 75 % and 50 %, so less than `0.5` changes nothing |
| `display` | `"primary"` | Display to begin with | Or `"0"`, `"1"` and so on. Viewers can switch |
| `codecs` | `["hevc", "h264"]` | Formats | The first one that every viewer can play is used. Guests do not count |
| `timing_log` | `false` | Log how long each step takes | To [find a delay](troubleshooting.md#a-delay) |
| `encoder` | `"auto"` | Encoder | Linux: `"nvenc"`, `"vaapi"`, `"vulkan"` or `"software"` |
| `gpu` | `""` | Card | Linux, with more than one graphics card: such as `"/dev/dri/renderD129"` |
| `zero_copy` | `false` | Skip the copy through memory | Linux with AMD or Intel. Experimental |
| `input_devices` | `false` | | Only for the Windows service. [`deskstream service games`](windows-games.md) sets it |

With `deskstream set`, texts need no quotes, and a list is written as `codecs=av1,hevc,h264`.

At the top of the file, above `[share]`, stand the servers. `join`, `leave` and `login-opens` write them:

| Key | What it is |
|---|---|
| `server` | The address |
| `server_key` | The key of a server that made its own certificate |
| `login_opens` | Whether [logging in is enough](access.md#login-instead-of-pairing) to open this computer |
| `key_file` | The key of this computer. `"device.key"` beside the file by default |
| `[[also]]` | One section for each further server, with its own `server`, `server_key` and `login_opens` |

An example:

```toml
server = "https://203.0.113.5:8443"

[share]
enabled = true
allow_input = true
clipboard = true
resolution = "1440p"
```

## Find the best settings

```sh
deskstream tune            # test and suggest; --apply saves the result
```

In the window, this is **Find the best settings** under **More**.

It measures upload, download and round trip to the server, then how fast the encoder is at 720p to 2160p. It suggests the largest picture that keeps the frame rate, and says what stands in the way of a larger one. `--apply` saves `resolution`, `fps`, `max_mbps` and `codecs`, and leaves the rest of the file alone. Add `--pause` to stop sharing meanwhile, as both use the same link and encoder.

It cannot see past `max_mbps_per_session` of the server, so [raise that](server.md#the-config) first on a fast line.

For the device you watch from, use [Test this connection](watching.md#picture) on the page.

## AV1

AV1 looks better at the same bitrate, and needs a graphics card that encodes it. To use it wherever every viewer can play it:

```sh
deskstream set codecs=av1,hevc,h264
```

`deskstream tune` measures it too. A viewer says that it can play AV1 only if its graphics card decodes it.
