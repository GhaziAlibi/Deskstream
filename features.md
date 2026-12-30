# Planned features

Status: all five steps are built. Steps 2 to 5 compile for Windows but have not been tested there yet. Points marked **Check** still need testing.

Build order: guests, displays, files, recording, microphone. Guests come first because the other features need their permissions.

## Rules for all steps

- The relay's own logic needs no changes, but it must be rebuilt, because `web/` is compiled into it.
- The machine enforces every permission. Hiding a button in the page is never the protection.
- `ToViewer::Info` announces what the machine supports, and the page sends new messages only then. An older client ends the connection when it gets a message it does not know.
- Each step adds tests: `cargo test`, `tests/vectors.mjs` when a format changes, and `tests/e2e.mjs`.

## 1. View-only guests and kick

**Use**

- The owner opens the machine in the web UI as now. The sidebar has a Share tab.
- Share turns on guest access. The page shows "You are sharing" and generates an invite link with a Copy button and the time left.
- Each link lets in one guest and expires after 5 minutes if unused. The owner can generate more.
- A list shows the guests who are watching, each with a Kick button.
- Stop sharing disconnects all guests and cancels their access and any unused links. The owner stays connected.
- `deskstream invite` and `deskstream kick FINGERPRINT` do the same on the machine, as an extra. `invite` works only while sharing is on.

**Behaviour**

- Browsers paired with `deskstream pair`, including all existing ones, are owners.
- Guests get picture and sound only: no clipboard, files, microphone, display switching or Share controls. An owner can give a guest mouse and keyboard under Members, and take them back. That ends with their access.
- A kick cuts the guest off, revokes the key and changes the media key. The used link cannot let them back in.
- "Sharing" here means guest access, not the `deskstream share` program, which must already be running. Sharing is off until the owner clicks Share, and no guest can join while it is off.
- Sharing also stops when the owner who started it closes the browser or loses the connection, and when `deskstream share` ends.
- Guest access ends when the guest is kicked or when sharing stops, whichever comes first. There is no time limit.
- Guests do not lower the bitrate or resolution for others. A guest on a slow connection sees freezes instead.
- Guests do not change the codec. A guest whose browser cannot play the current one is refused with a clear message, also if the codec changes while they watch.
- Each guest adds a full copy of the stream to the VPS upload.

**Work**

- `crates/client/src/trust.rs`: store a role with each viewer and each offer. A missing role means owner.
- `crates/client/src/trust.rs`: remove all guests and unused guest invites when sharing stops, and again when `deskstream share` starts, in case it crashed.
- `crates/client/src/share.rs`:
  - Keep the role in `ViewerState`.
  - Keep whether sharing is on and which owner started it. Stop it when that owner's connection ends.
  - Refuse guest input on both paths, the stream and datagrams.
  - Refuse the clipboard in both directions.
  - Leave guests out of `budget()` and `full_size()`.
  - Leave guests out of the codec choice, and refuse those who cannot play the current codec.
  - Limit how often a guest can request a keyframe.
- `crates/wire/src/msg.rs`: messages to start and stop sharing, and for the list of guests, invite and kick.
- Web invite: the owner's page asks over the encrypted connection, the machine checks that the sender is an owner and that sharing is on, creates the guest offer and returns its secret. The page builds the link from it.
- Kick reuses the existing `HostCmd::Revoke` and `HostCmd::Drop`.
- `web/`: a sidebar that collapses, with tabs for the invite link, the members, files and recordings, and a viewer without controls for guests.

**Done when** an owner can share, invite, kick and stop from the web UI alone, closing the owner's browser disconnects all guests, a guest can watch, each forbidden action is refused by the machine in a test, and neither a kicked guest nor one from an earlier share can return with the same link or key.

## 2. Display switching

**Use:** a display menu in the viewer, shown when there is more than one. It changes the picture for everyone watching, guests included. Owners only.

**Behaviour**

- The choice lasts until `deskstream share` ends. `display` in the config sets the one to begin with.
- Input goes to the display in the picture, so it moves over only once the new picture is there.
- If no picture comes within 5 seconds, it goes back to the display before.
- A display connected later appears after `deskstream share` is restarted.

**Work**

- Messages for the list of displays and the choice.
- Windows (`crates/media/src/windows.rs`): list the displays and reopen capture and input on the chosen one.
- Wayland (`crates/media/src/portal.rs`): request several monitors in the permission dialog, keep all returned streams, and switch the PipeWire node, input target and size together.
- Release held keys and buttons before switching.

**Checked**

- KDE, with control allowed: shares every monitor without asking which, and the permission saved before still works. Tested with KDE's own portal and two virtual monitors.
- **Check** on other desktops, and on KDE without control: they ask once more, and the dialog must allow several monitors.

**Done when** switching keeps the connection open and the pointer lands correctly on each display.

## 3. File transfer

**Use:** drag files into the viewer to upload, or pick from a list to download. Owners only.

**Behaviour**

- Off by default, like the clipboard.
- Limited to one folder, `Downloads/Deskstream`.
- Downloads are throttled so that the video keeps its bandwidth.
- Transfers end when the owner leaves the viewer, and cannot be resumed. Folders have to be packed first.
- Downloads above 1 GB go straight to disk where the browser allows it. Otherwise the browser collects the file first.

**Work**

- A second encrypted connection with the existing viewer handshake. The machine never marks it active, so it gets no media, and large files do not block input.
- Transfer in chunks below the 1 MiB message limit, with progress and cancel.
- File names: refuse paths, `..`, links that leave the folder, and names reserved on Windows. Never overwrite; add a number instead.
- Write to a temporary name and rename when complete.
- `[share]` gets a `files` setting.

**Checked**

- 60 MB both ways, intact, with the video at 120 fps, over QUIC. 20 MB both ways over TCP.
- Over a 12 Mbps link, a download leaves the video at 120 fps with a queue of at most 14 ms.
- An upload over the same link uses 11 Mbps, with the video at 116 fps and a round trip of at most 73 ms.
- **Check** on Windows.

**Done when** a large file arrives intact both ways while the video runs, and tests cannot leave the folder.

## 4. Recording

**Use:** a Record button in the viewer that saves picture and sound as MP4.

**Behaviour**

- Encodes the video again in the browser, at 720p and 60 fps unless set otherwise. Sound is saved as received.
- "As received" saves the video without encoding again. A resolution or codec change then starts a new file.
- Lost frames leave a short freeze.
- The button is hidden for guests, but nothing can stop them from recording their own screen.

**Work**

- A small fragmented MP4 writer in plain JavaScript, as the page has no build step.
- Encoding again needs no keyframes from the machine. Those break up small text for a moment, in the live picture too.
- As received: start at a keyframe, requesting one when recording begins.
- Write to the browser's own storage on disk while recording, then start a download. Asking where to save would need a click for every new file. Browsers without that storage keep the recording in memory.
- Packets of sound carry the machine's clock in two bytes that were unused, as frames already do. This keeps both in sync. `ToViewer::Info` announces it with `record`.
- Pauses and lost packets become silence, and drift between the clocks is evened out.

**Checked**

- Picture and sound are within 12 ms of each other, also with 2% loss.
- H.264 with sound plays, and can be jumped in, in Chromium, Firefox, mpv and VLC. HEVC in Firefox, mpv and VLC, made from FFmpeg's video.
- **Check** QuickTime, Safari and Windows' own player, HEVC from a real browser, and recordings of an hour or more.

**Done when** a recording with sound plays in sync in common players.

## 5. Microphone

**Use:** a microphone button in the viewer, off by default. Owners only, one microphone at a time.

**Work**

- Browser: capture with echo cancellation, encode to Opus, and send as encrypted datagrams. The relay drops viewer datagrams above 256 bytes, so packets must stay below that.
- Machine: decode, hide small losses, and play into a microphone.
- Linux: a virtual PipeWire microphone.
- Windows: needs a virtual audio cable such as VB-CABLE, because apps only see a microphone if a driver provides one. A setting names the device.
- `[share]` gets `microphone`, off by default, and `microphone_device` for Windows.
- Each packet carries a copy of the one before, so that single losses are not heard. The machine keeps as little sound waiting as the network allows, as the browser does for its sound.
- Turning a microphone on takes over from another viewer. After a lost connection it stays off.

**Checked**

- On Linux, a separate app records the viewer's voice without holes, over QUIC and TCP, and silence when it is off. A guest is refused, also with a tampered page.
- Opus encoding works in Chromium and Firefox.
- **Check** Windows with VB-CABLE, Safari, a real microphone in a real call, and echo through speakers.

**Done when** a call app on the machine picks up the viewer's voice.

## Other ideas, not planned

- Touch controls: on-screen keyboard, right-click, two-finger scroll, pinch zoom.
- Gamepad support.
- Wake-on-LAN, through another online device on the same network.
- From the README: a native viewer, AV1, and the Windows UAC prompt and lock screen.
