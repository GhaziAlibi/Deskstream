# Watching in a browser

Open the server's page and choose the computer under **Your computers**. The controls show when you move the pointer to the top of the picture. In full screen, point at the small handle there, or click it. **Sidebar** opens more.

What you can do there is decided on the computer you share. Mouse and keyboard are on for a new computer. Text, files and the microphone are off until you turn them on in its [settings](settings.md).

## Picture

The two menus in the controls limit the resolution and the bitrate, for a slow connection. The page has the same under **This browser**, for every computer you open.

There, **Test this connection** measures the download, what the browser says it can decode, and how fast the screen refreshes. **Use these settings** saves the result for that browser.

A browser can only lower what the computer's settings allow. With several paired viewers, the lowest choice applies to all.

**Full screen** also sends keys such as Alt+Tab to the computer, where the browser allows that.

**Statistics** shows the frame rate, the delay, and whether the connection uses QUIC or TCP.

While the page is in a hidden tab or window, the picture stops, to save data and work on both sides. Sound goes on, and so does the picture while you record.

## Mouse and keyboard

**Capture mouse** is for games: it sends movement instead of a position, so that you can turn without end. Escape or Ctrl+Alt+G gives the mouse back. In full screen, hold Escape, as a short press goes to the computer. Without it, a game that turns the view with the mouse can spin wildly. Some games on Windows still ignore it, see [Games on Windows](windows-games.md).

**Ctrl+Alt+Del** is there only for the [Windows service](windows-service.md).

The browser keeps some keys for itself, such as Ctrl+W, which closes the tab. It asks first. In full screen, browsers based on Chromium pass these on too.

These belong to the page. Hold Ctrl+Alt and press:

| Key | What it does |
|---|---|
| **F** | Full screen |
| **G** | Capture the mouse, or give it back |
| **D** | Next display |
| **S** | Statistics |
| **Q** | Disconnect |

## Text

With `clipboard = true`, text that you copy on one side can be pasted on the other, both ways. At most 200,000 characters at a time.

## Several displays

With more than one, a menu switches between them. This changes the picture for everyone watching.

On Wayland, select every display you want to use if the permission dialog asks. If one of them goes away, sharing starts again by itself. On KDE, a display that you connect later is added once nobody is watching. On other desktops, run `deskstream share stop` and then `deskstream share start` for that. Your desktop may ask for permission again.

## Files

With `files = true`, the sidebar has a **Files** tab. Drop files on the picture to upload them, or download what is in the folder `Downloads/Deskstream` of the computer.

- Only that folder can be reached, not its subfolders or links in it. To send a folder, pack it first.
- Nothing in it is ever replaced: a second `a.txt` becomes `a (1).txt`.
- Downloads start slowly and give way to the video.
- Transfers end when you leave the viewer, and an unfinished one has to start again.
- Guests have no access, and the [Windows service](windows-service.md) has no files.

## Recording

**Record** saves picture and sound as MP4. Set the size, frame rate and quality in the sidebar under **Recordings**, for each browser. They are 720p, 60 fps and high quality unless you change them.

- The browser encodes the recording itself, which takes some processor time on the device you watch from.
- When you stop, the file goes to your downloads. A copy stays in the browser, listed under **Recordings** in the sidebar and on the page, until you delete it. In a private window, it is kept in memory only.
- If the browser is closed in the middle, what was recorded so far is in that list too, except for about the last second.
- After a lost connection, recording goes on in a new file.

The size **As received** saves the stream without encoding it again. A change of size or codec then starts a new file, for example when you switch displays or a slow network lowers the resolution. The computer also sends a full picture once a minute, so that players can jump, and small text blurs for a moment each time. Browsers that cannot encode H.264 always record this way.

## Sound

Browsers stay silent until you click the page or press a key.

**Mute sound** silences the computer in that browser only, and stays set for the next visit. Recordings keep their sound.

## Microphone

With `microphone = true`, there is a **Microphone** button, and programs on the computer can choose "Deskstream microphone". It is there for as long as the screen is shared, and silent unless somebody speaks.

- One viewer speaks at a time: whoever turns theirs on last.
- It goes off when that viewer leaves or loses the connection.
- Guests cannot speak, and your own voice is not in recordings.

**On Windows**, programs only see microphones that a driver provides. Install a virtual cable such as VB-CABLE, and choose its "CABLE Output" as the microphone in the program. For a cable with another name, set `microphone_device`.
