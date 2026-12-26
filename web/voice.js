// The viewer's voice, on its way from the microphone to the machine.

import { concat } from './wire.js';

const none = new Uint8Array(0);
const TAG = 17;
// The relay drops datagrams above 256 bytes. 21 of them are for encryption, 6 for our header.
const ROOM = 256 - 21 - 6;

const config = {
  codec: 'opus', sampleRate: 48000, numberOfChannels: 1, bitrate: 40000,
  opus: { frameDuration: 10000, application: 'voip' },
};

/** Encodes what comes in through `port`, and gives `send` one packet at a time. */
export class Voice {
  static async supported() {
    try { return (await AudioEncoder.isConfigSupported(config)).supported; } catch { return false; }
  }

  constructor(port, send, failed) {
    this.port = port;
    this.send = send;
    this.seq = 0;
    this.at = 0;
    this.before = none;
    this.encoder = new AudioEncoder({ output: (c) => this.packet(c), error: (e) => { console.info('microphone:', e); failed(); } });
    this.encoder.configure(config);
    port.onmessage = ({ data }) => this.sound(data);
  }

  sound(data) {
    if (this.encoder.state !== 'configured') return;
    const a = new AudioData({ format: 'f32-planar', sampleRate: 48000, numberOfFrames: data.length, numberOfChannels: 1, timestamp: this.at, data });
    this.at += data.length / 0.048;
    this.encoder.encode(a);
    a.close();
  }

  /** Each packet goes along with the one before, so that a single loss is not heard. */
  packet(chunk) {
    const now = new Uint8Array(chunk.byteLength);
    chunk.copyTo(now);
    if (now.length > ROOM) { this.seq++; this.before = none; return; }
    const copy = this.before.length + now.length <= ROOM && this.before.length < 256 ? this.before : none;
    const head = new Uint8Array(6);
    head[0] = TAG;
    new DataView(head.buffer).setUint32(1, this.seq++);
    head[5] = copy.length;
    this.send(concat(head, copy, now));
    this.before = now;
  }

  stop() {
    this.port.onmessage = null;
    this.port.close();
    if (this.encoder.state !== 'closed') this.encoder.close();
  }
}
