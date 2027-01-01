# Commands

`deskstream` runs on the computer you share. [The window](window.md) runs the same commands for you. The commands of the server are on [its own page](server.md#commands), and those of `deskstream-view` on [that one](desktop-viewer.md#commands-and-options).

Plain `deskstream` says how things are. `deskstream help` lists everything.

`SERVER` is the number of a server in `deskstream list`, or its address. Where it stands in brackets, you need it only with [several servers](several-servers.md). `FINGERPRINT` is what `deskstream viewers` prints for a browser.

## Servers and sharing

| Command | What it does |
|---|---|
| `deskstream join SERVER` | Puts this computer on a server, by its address, and shares its screen |
| `deskstream share start` | Shares it in the background. Also applies an update or a change to the settings file. Windows: also starts a [service that was stopped](windows-service.md#stop-it-for-a-while) |
| `deskstream share stop` | Stops that. Windows: also stops the service, until `share start` |
| `deskstream share` | Shares in this terminal, until Ctrl+C |
| `deskstream share log` | Prints what sharing had to say, when something is wrong |
| `deskstream status` | Whether this screen is shared, and who is watching. Windows: also whether the service runs |
| `deskstream list` | Lists your servers |
| `deskstream leave SERVER` | Leaves one |
| `deskstream enroll URL CODE [--server-key KEY]` | Joins with a code from [`deskstream-server enroll`](server.md#let-a-computer-join) |

An address is an IP address, a name, or a full `https://...`. An IP address, a name without a dot, and names that end in `.local` or `.lan` mean port 8443 and a server that made its own certificate. Any other name means port 443 and a real certificate. With `https://`, the port is 443 unless you name another one.

## Who gets in

| Command | What it does |
|---|---|
| `deskstream pair [SERVER]` | Prints a code and a link for [one more browser](access.md#pairing) |
| `deskstream viewers` | Lists the paired browsers and the guests |
| `deskstream unpair FINGERPRINT` | Removes a browser |
| `deskstream pin` | Sets a [PIN](access.md#pin). `--remove` removes it |
| `deskstream login-opens on [SERVER]` | [Logging in is enough](access.md#login-instead-of-pairing) to open this computer. `off` stops that |
| `deskstream password USER` | Prints a [login](access.md#login) to put in the server's config |
| `deskstream invite` | Prints a link for one [guest](guests.md), while sharing with guests is on |
| `deskstream kick FINGERPRINT` | Removes a guest |

## Settings and speed

| Command | What it does |
|---|---|
| `deskstream set` | Lists the [settings](settings.md) |
| `deskstream set KEY=VALUE...` | Changes some, such as `fps=60 clipboard=true` |
| `deskstream set on_start=true` | [Shares after every login](install.md#share-without-being-asked), and whenever Deskstream starts |
| `deskstream tune [--apply]` | Suggests [the best settings](settings.md#find-the-best-settings), or saves them |
| `deskstream bench [SECONDS]` | Measures capture and encoding of the real screen, for 10 seconds unless you say otherwise |
| `deskstream log` | Prints [how long each step took](troubleshooting.md#a-delay) |

`tune` and `bench` take `--pause`, to stop sharing meanwhile.

## The whole computer

| Command | What it does |
|---|---|
| `deskstream service on [SERVER]` | Windows, as administrator: [the service](windows-service.md). Name the server the first time |
| `deskstream service pair` | Prints a code for one more browser |
| `deskstream service games on` | Lets [games](windows-games.md) hear viewers. `off` removes that |
| `deskstream service off` | Removes the service. `share stop` only stops it |
| `deskstream login-screen on [SERVER]` | Linux: [the login screen](linux-login-screen.md). Name the server the first time |
| `deskstream login-screen pair` | Prints a code for one more browser |
| `deskstream login-screen off` | Removes that |

## Others

| Command | What it does |
|---|---|
| `deskstream open [SERVER]` | Opens the server's page in the browser |
| `deskstream view NAME [SERVER]` | Opens another machine in the browser |
| `deskstream version` | Prints the version |

`--config FILE` makes any of them use another settings file.

## For programs

With `--json`, `deskstream` prints a line of JSON for each thing it has to say. `deskstream --json status --follow` prints one whenever something changes, until its input ends.

Each line has one of these keys: `ask`, `joined`, `offer`, `used`, `expired`, `text`, `status`, `done`, `error`. After `ask`, the next line of the input is the answer. The last line is always `done` or `error`. The window works this way.
