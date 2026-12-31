# Security

The picture is encrypted on the computer you share and decrypted on the device you watch from. The server passes on ciphertext.

## Who can do what

- **A computer** joins a server during the 10 minutes after `deskstream-server start` or `allow`, or with a one-time code. **A browser** pairs with a computer through a one-time code or link. Each has its own Ed25519 key. The browser stores its key so that scripts cannot read it.
- **The computer checks every viewer itself.** A server that somebody has broken into cannot let anyone in, unless the computer agreed to [`login_opens`](access.md#login-instead-of-pairing). Then the computer trusts the server's word that a browser has logged in, and the browser takes the computer's key from the server the first time.
- **Guests** are limited by the computer, not by the page: it ignores their input, voice, text and commands, and refuses them files. Nothing can stop a guest from recording what they see.
- **With a PIN**, a stolen browser or pairing code is not enough. The PIN is stored only as a salted hash, on the computer.
- **The login** is checked on every connection of a browser, not only for the page. The password is stored only as a salted hash.

## Encryption

- The viewer and the computer agree on keys with X25519, signed by both, then use AES-256-GCM.
- A pairing link carries the computer's public key, and with a code the computer proves its key to the browser. So the server cannot pose as the computer.
- The media key changes whenever somebody joins or leaves.

## One limit

The browser gets its page from the server. So a server that somebody has broken into could serve a page that leaks what you see and the PIN you type. Behind Cloudflare, the same goes for Cloudflare. [`deskstream-view`](desktop-viewer.md) does not use the page.
