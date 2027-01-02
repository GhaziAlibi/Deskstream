# How it works

```mermaid
flowchart LR
    A["<b>Computer</b><br/>capture, encode, encrypt"]
    B["<b>Relay on your server</b>"]
    C["<b>Browser</b><br/>decrypt, decode, draw"]
    A -- QUIC --> B -- QUIC --> C
```

There is no WebRTC. Media goes over QUIC (WebTransport in the browser), and over a WebSocket on TCP where UDP is blocked. Both use the same port.

## Keeping the frame rate

- The computer sends a frame as soon as the screen changes, and repeats the last one when it does not.
- Lost packets are rebuilt from 10 to 60 % Reed-Solomon redundancy that follows the measured loss.
- When packets start to queue, the bitrate drops, then the resolution. The frame rate is never lowered.
- With several viewers, everyone gets the stream that the slowest one can take. Guests do not count.

## Sound

Sound travels in 5 ms packets, each sent twice. The browser holds only as much as the unevenness of the network calls for. **Statistics** in the sidebar shows how much.

## Files and the microphone

Files go over a second encrypted connection, so that a large one never blocks the mouse and keyboard. Each packet of the microphone carries a copy of the one before, so that single losses are not heard.

For keys and who trusts whom, see [Security](security.md).
