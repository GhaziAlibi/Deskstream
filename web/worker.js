// Network, decryption, decoding and drawing, away from the page's main thread.

import {
  Assembly, AUDIO, HEADER, INPUT, Key, VIDEO, b64, checkHost, codeSecret, concat, handshake, layout, pairId, publicKey, sign, text, unb64, untext,
  videoAad, videoHeader,
} from './wire.js';

import { download } from './probe.js';
import { Files } from './files.js';
import { Recorder, Shrinker } from './record.js';
import { Voice } from './voice.js';

const post = (t, d = {}) => postMessage({ t, ...d });
const problem = (e) => ({ error: String(e?.message ?? e), login: !!e?.login, offline: !!e?.offline, unpaired: !!e?.unpaired });
const none = new Uint8Array(0);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
/** What `p` gives, unless that takes longer. */
const within = async (ms, p) => {
  let timer;
  try { return await Promise.race([p, new Promise((_, no) => { timer = setTimeout(() => no(new Error('The server does not answer.')), ms); })]); } finally { clearTimeout(timer); }
};
/** How long a server may take for each of its answers. */
const PATIENCE = 8000;
let live = null, files = null;
/** Whether the page has said that there is no direct connection. Once is enough. */
let told = false;

onmessage = async ({ data: m }) => {
  if (m.t === 'list') {
    try { post('list', { hosts: await list(m) }); } catch (e) { post('list', problem(e)); }
  } else if (m.t === 'code') {
    try { post('code', await joinCode(m)); } catch (e) { post('code', problem(e)); }
  } else if (m.t === 'way') {
    // Whether this is refused, and why, shows when the machine is opened.
    try { const secret = m.secret && unb64(m.secret); (await connect(m, 'way', { host: m.name, pair: secret && await pairId(secret) }))[0].close(); post('way', { ok: true }); } catch { post('way', { ok: false }); }
  } else if (m.t === 'find') {
    try { post('found', await find(m)); } catch (e) { post('found', problem(e)); }
  } else if (m.t === 'test') {
    try {
      const [net, r] = await connect(m, 'test');
      const link = await download(net, r.max_mbps, (mbps) => post('testing', { mbps }));
      net.close();
      post('tested', { link: { ...link, via: net.kind, cap: r.max_mbps } });
    } catch (e) { post('tested', problem(e)); }
  } else if (m.t === 'open') {
    live?.stop();
    const v = live = new Viewer(m);
    let end;
    try { await v.run(); } catch (e) { end = problem(e); }
    v.post('end', end);
    v.stop();
    // Another one may have taken its place meanwhile.
    if (live === v) live = null;
  } else if (m.t === 'files') (files ??= new Files(connect, post)).onPage(m);
  else if (m.t === 'close') live?.leave();
  else live?.onPage(m);
};

// ---------------------------------------------------------------- transport

/** Reads length-prefixed messages from a byte stream that arrives in arbitrary pieces. */
class Messages {
  constructor(next, write) { this.next = next; this.raw = write; this.buf = none; this.tail = Promise.resolve(); }
  async #fill(n) {
    while (this.buf.length < n) {
      const c = await this.next();
      if (!c) throw new Error('The connection was closed.');
      this.buf = this.buf.length ? concat(this.buf, c) : c;
    }
  }
  async read() {
    await this.#fill(4);
    const n = new DataView(this.buf.buffer, this.buf.byteOffset).getUint32(0);
    if (n > 1 << 20) throw new Error('The connection sent something unreadable.');
    await this.#fill(4 + n);
    const m = this.buf.slice(4, 4 + n);
    this.buf = this.buf.subarray(4 + n);
    return m;
  }
  /** Writes go out in call order. */
  write(body) {
    const head = new Uint8Array(4);
    new DataView(head.buffer).setUint32(0, body.length);
    return this.tail = this.tail.then(() => this.raw(concat(head, body)));
  }
  readJson = async () => JSON.parse(untext(await this.read()));
  writeJson = (v) => this.write(text(JSON.stringify(v)));
}

async function quic({ origin, certHash }, ms = 4000) {
  const opt = { congestionControl: 'low-latency' };
  if (certHash) opt.serverCertificateHashes = [{ algorithm: 'sha-256', value: unb64(certHash) }];
  const wt = new WebTransport(origin, opt);
  wt.closed.catch(() => {});
  const limit = sleep(ms).then(() => { throw new Error('timeout'); });
  limit.catch(() => {});
  let stream;
  try {
    await Promise.race([wt.ready, limit]);
    ({ value: stream } = await Promise.race([wt.incomingBidirectionalStreams.getReader().read(), limit]));
  } catch (e) { try { wt.close(); } catch {} throw e; }
  const r = stream.readable.getReader(), w = stream.writable.getWriter();
  const d = wt.datagrams;
  d.incomingHighWaterMark = 1024;
  const dr = d.readable.getReader();
  const dw = (d.writable ?? d.createWritable()).getWriter();
  return {
    kind: 'QUIC',
    io: new Messages(async () => (await r.read()).value, (b) => w.write(b)),
    async datagrams(f) { for (;;) { const { value, done } = await dr.read(); if (done) return; f(value); } },
    send: (b) => dw.write(b).catch(() => {}),
    close: () => { try { wt.close(); } catch {} },
  };
}

async function socket({ origin }) {
  const ws = new WebSocket(`${origin.replace('https', 'wss')}/ws`);
  ws.binaryType = 'arraybuffer';
  const waiting = [], got = [];
  let onDatagram = null, ended = false;
  const deliver = (b) => (waiting.length ? waiting.shift()(b) : got.push(b));
  ws.onmessage = ({ data }) => {
    const b = new Uint8Array(data);
    if (b[0] === 0) deliver(b.subarray(1)); else onDatagram?.(b.subarray(1));
  };
  let finish;
  const closed = new Promise((ok) => finish = ok);
  ws.onclose = () => { ended = true; while (waiting.length) waiting.shift()(null); finish(); };
  try {
    await within(PATIENCE, new Promise((ok, no) => {
      ws.onopen = ok;
      closed.then(() => no(new Error('The server cannot be reached.')));
    }));
  } catch (e) { ws.close(); throw e; }
  const tagged = (tag, b) => { const m = new Uint8Array(b.length + 1); m[0] = tag; m.set(b, 1); if (!ended) ws.send(m); };
  return {
    kind: 'TCP',
    io: new Messages(() => (got.length ? got.shift() : ended ? null : new Promise((ok) => waiting.push(ok))), async (b) => tagged(0, b)),
    async datagrams(f) { onDatagram = f; await closed; },
    send: (b) => { if (ws.bufferedAmount < 1 << 16) tagged(1, b); },
    close: () => ws.close(),
  };
}

/**
 * Until when not to try the way past the proxy again: a server that does not allow this address gives
 * no answer. Where it has worked, it is always tried, as the server may only have started again.
 */
let deaf = 0;
async function straight({ direct }) {
  if (!direct || !self.WebTransport || performance.now() < deaf) return null;
  try {
    const net = Object.assign(await quic(direct, 2500), { direct: true });
    deaf = -Infinity;
    return net;
  } catch (e) {
    console.info('No direct connection:', e?.message);
    if (deaf >= 0) deaf = performance.now() + 60000;
    return null;
  }
}

async function connect(m, role, extra = {}) {
  let net = await straight(m);
  if (!net && self.WebTransport && !m.forceTcp) try { net = await quic(m); } catch (e) { console.info('QUIC failed, using TCP:', e?.message); }
  net ??= await socket(m);
  try { return await introduce(net, m, role, extra); } catch (e) { net.close(); throw e; }
}

async function introduce(net, m, role, extra) {
  const { nonce, domain } = await within(PATIENCE, net.io.readJson());
  // Signing for another name would let one relay log in to another as us.
  if ((net.direct || !m.certHash) && domain.toLowerCase() !== new URL(m.origin).hostname) {
    throw new Error(`The server calls itself ${domain}. Fix "domain" in server.toml.`);
  }
  const sig = await sign(m.identity, 'ds/relay/v1', concat(text(`${domain}\0${role}\0`), unb64(nonce)));
  await net.io.writeJson({ role, key: b64(await publicKey(m.identity)), sig: b64(sig), login: m.ticket, ...extra });
  const r = await within(PATIENCE, net.io.readJson());
  // On the list of those who stream, but not of those who watch.
  if (!r.ok && net.direct && r.elsewhere) {
    net.close();
    deaf = performance.now() + 60000;
    return connect({ ...m, direct: null }, role, extra);
  }
  if (!r.ok) throw Object.assign(new Error(r.error ?? 'The server refused.'), { login: r.login, offline: r.offline, unpaired: r.unpaired });
  return [net, r];
}

/** A code with which a new machine may join. */
async function joinCode(m) {
  const [net, { code }] = await connect(m, 'code');
  net.close();
  return { code };
}

/** Finds the machine that made a code. */
async function find(m) {
  const secret = await codeSecret(m.code);
  const [net, { hosts: [h], proof }] = await connect(m, 'find', { pair: await pairId(secret) });
  net.close();
  // The relay names the machine; only the machine itself can prove it knows the code.
  if (!await checkHost(secret, h.name, unb64(h.key), proof)) throw new Error('The computer could not prove that this code is its own.');
  return { machine: { name: h.name, hostKey: h.key }, secret: b64(secret) };
}

async function list(m) {
  const [net, r] = await connect(m, 'list');
  net.close();
  return r.hosts ?? [];
}

// ---------------------------------------------------------------- codecs

const CODECS = { h264: 'avc1.640034', hevc: 'hev1.1.6.L156.B0', av1: 'av01.0.14M.08' };
const CODEC_BY_ID = { 1: 'h264', 2: 'hevc', 3: 'av1' };
const videoConfig = (name, w, h) => ({ codec: CODECS[name], codedWidth: w, codedHeight: h, optimizeForLatency: true });

async function playable() {
  const can = async (name, more) => {
    try { return (await VideoDecoder.isConfigSupported({ ...videoConfig(name, 1920, 1080), ...more })).supported; } catch { return false; }
  };
  const those = async (names, more) => { const out = []; for (const n of names) if (await can(n, more)) out.push(n); return out; };
  // Decoding AV1 on the processor is too slow where the graphics card can do another one instead.
  const quick = await those(['av1', 'hevc', 'h264'], { hardwareAcceleration: 'prefer-hardware' });
  return {
    codecs: await those(['hevc', 'h264']),
    // Apart, as machines that do not know AV1 would refuse the whole list.
    more: quick.includes('av1') || !quick.length ? await those(['av1']) : [],
  };
}

// ---------------------------------------------------------------- viewer

class Viewer {
  constructor(m) {
    this.m = m;
    this.canvas = m.canvas;
    this.g = m.canvas.getContext('2d', { alpha: false, desynchronized: true });
    this.sound = m.sound;
    this.keys = new Map();      // epoch -> Key
    this.parts = new Map();     // frame -> Assembly
    this.ready = new Map();     // frame -> complete Assembly, waiting for its turn
    this.next = 0;              // next frame to decode
    this.newest = 0;
    this.tally = new Map();     // frame -> packets sent and seen
    this.needKey = true;
    this.asked = 0;
    this.stuckSince = 0;
    this.pumping = false;
    this.ctr = 0;
    this.nOut = 0;
    this.window = { expected: 0, got: 0, bytes: 0, delay: [], at: performance.now() };
    this.base = [];             // [time, offset] minima for one-way delay
    this.sounds = new Map();    // sequence number -> Opus packet and its time, waiting for its turn
    this.soundAt = 0;           // microseconds of sound decoded
    this.stats = { fps: 0, shown: 0, mbps: 0, lost: 0, repaired: 0, rtt: 0, decode: 0, delay: 0, size: '', codec: '', freezes: 0 };
    this.decodeStart = new Map();
    this.timers = [];
    this.silent = 0;            // seconds without an answer
    this.still = 0;             // seconds without a new picture
    /** Settled with the first picture, or when there will be none. */
    this.begun = new Promise((ok) => { this.begin = ok; });
    this.left = new Promise((_, no) => { this.leave = () => no(new Error('Left.')); });
    this.left.catch(() => {});
  }

  /** To the page, which can tell by the number whether it still shows this one. */
  post(t, d = {}) { if (!this.stopped) post(t, { ...d, visit: this.m.visit }); }

  run() { return Promise.race([this.work(), this.left]); }

  async work() {
    const { m } = this;
    if (!self.VideoDecoder) throw new Error('This browser has no WebCodecs support. Update it, or use another one.');
    const secret = m.secret && unb64(m.secret);
    const [net] = await connect(m, 'viewer', { host: m.name, pair: secret && await pairId(secret) });
    // Left while that was going on.
    if (this.stopped) return net.close();
    this.net = net;
    this.k = await within(PATIENCE * 2, handshake(net.io, m.identity, unb64(m.hostKey), secret));
    await this.send({ t: 'hello', ...await playable(), unlock: m.unlock });
    this.quality(m.quality);
    this.stats.via = net.kind;
    const every = (ms, f) => this.timers.push(setInterval(f, ms));
    every(50, () => this.report());
    every(12, () => this.check());
    every(500, () => this.publish());
    every(2000, () => this.tell());
    every(1000, () => {
      // A network can go away without a word, and TCP then waits for it for many minutes. Counted in
      // pings, as none go out while the computer sleeps. None are answered before the PIN.
      if (this.welcome && ++this.silent > 8) return net.close();
      this.pingAt = performance.now();
      this.pingId = (this.pingId ?? 0) + 1;
      this.send({ t: 'ping', id: this.pingId });
    });
    await Promise.race([this.control(), net.datagrams((d) => this.onDatagram(d)).then(() => { throw new Error('The connection was closed.'); })]);
  }

  stop() {
    this.stopped = true;
    this.begin();
    this.stopRecording();
    this.voice?.stop();
    this.timers.forEach(clearInterval);
    clearTimeout(this.soundTimer);
    this.net?.close();
    if (this.decoder?.state !== 'closed') this.decoder?.close();
    if (this.audio?.state !== 'closed') this.audio?.close();
  }

  // Counters are taken in call order and Messages keeps writes in the same order.
  send(v) { return this.sendRaw(v instanceof Uint8Array ? v : text(JSON.stringify(v))); }
  sendRaw(b) {
    const n = this.nOut++;
    const sealed = this.k.v2h.seal(0, n, none, b);
    return this.outTail = (this.outTail ?? Promise.resolve()).then(async () => this.net.io.write(await sealed)).catch(() => {});
  }
  async sendDatagram(b) {
    const n = ++this.ctr;
    const head = new Uint8Array(5);
    head[0] = INPUT;
    new DataView(head.buffer).setUint32(1, n);
    this.net.send(concat(head, await this.k.dgram.seal(INPUT, n, head.subarray(0, 1), b)));
  }

  async control() {
    for (let n = 0; ; n++) {
      const m = JSON.parse(untext(await this.k.h2v.open(0, n, none, await this.net.io.read())));
      if (m.t === 'key') {
        this.keys.set(m.epoch, await Key.from(unb64(m.key)));
        // Keep the previous key for packets still on their way.
        for (const e of this.keys.keys()) if (e !== m.epoch && e !== (m.epoch + 255) % 256) this.keys.delete(e);
        this.pump();
      } else if (m.t === 'pong') {
        this.silent = 0;
        if (m.id === this.pingId) this.stats.rtt = performance.now() - this.pingAt;
      } else if (m.t === 'error') {
        this.post('notice', { text: m.text, bad: true });
      } else {
        if (m.t === 'info') [this.hasSound, this.log, this.canPause, this.welcome] = [m.audio, m.log, m.pause, true];
        // The machine reads nothing else while it waits for the PIN.
        if (m.t === 'unlocked') this.quality(this.m.quality);
        this.post(m.t, m);
        // Guests can do nothing about it.
        if (m.t === 'info' && this.m.direct && this.m.ticket && !this.net.direct && !told) {
          told = true;
          this.post('notice', { text: 'No direct connection, so the video goes through the proxy. On the first page, allow the IPv4 address of this network to watch, or turn direct video off.' });
        }
      }
    }
  }

  onPage(m) {
    if (!this.k) return;
    if (m.t === 'input') m.fast ? this.sendDatagram(m.b) : this.send(m.b);
    else if (m.t === 'pin') this.send({ t: 'pin', pin: m.pin });
    else if (m.t === 'quality') this.quality(m.quality);
    else if (m.t === 'clip') this.send({ t: 'clip', text: m.text });
    else if (m.t === 'share') this.send({ t: 'share', on: m.on });
    else if (m.t === 'invite') this.send({ t: 'invite' });
    else if (m.t === 'display') this.send({ t: 'display', id: m.id });
    else if (m.t === 'attention') this.send({ t: 'attention' });
    else if (m.t === 'pause') this.pause(m.on);
    else if (m.t === 'record') this.record(m);
    else if (m.t === 'mic') this.speak(m);
    else if (m.t === 'kick') this.send({ t: 'kick', guest: m.guest });
    else if (m.t === 'control') this.send({ t: 'control', guest: m.guest, on: m.on });
  }

  /** Goes without the picture while nobody sees the page. */
  pause(on) {
    if (!this.canPause || on === !!this.paused) return;
    this.paused = on;
    this.send({ t: 'pause', on });
    this.still = 0;
    // What was not sent is not lost. The machine begins again with a keyframe.
    this.needKey = true;
    this.asked = performance.now();
    this.stuckSince = 0;
    this.closed = undefined;
    this.newest = 0;
    this.base = [];
    for (const m of [this.tally, this.parts, this.ready]) m.clear();
    this.window = { expected: 0, got: 0, bytes: 0, delay: [], at: performance.now() };
  }

  async speak({ on, port }) {
    this.voice?.stop();
    this.voice = null;
    if (on && !await Voice.supported()) { port.close(); return this.post('mic', { failed: 'This browser cannot send sound from a microphone.' }); }
    // The machine ignores packets until it has read this.
    this.send({ t: 'mic', on });
    if (on) this.voice = new Voice(port, (b) => this.sendDatagram(b), () => this.post('mic', { failed: 'The microphone stopped.' }));
  }

  /** `size` is the height to encode at, or 0 to keep the video as it comes. */
  async record({ on, name, size, fps, quality }) {
    const say = (op, d = {}) => post('recording', { op, ...d });
    const turn = this.turn = (this.turn ?? 0) + 1;
    if (!on) {
      // Asked to stop before it had begun.
      if (this.waits) say('stopped');
      this.waits = false;
      return this.stopRecording();
    }
    // The size is not known before the first picture is there.
    this.waits = true;
    await this.begun;
    const { width, height } = this.canvas;
    const shrinker = size && !this.stopped && this.turn === turn ? await Shrinker.make({ size, fps, quality }, width, height) : null;
    if (this.turn !== turn) return;
    this.waits = false;
    if (this.stopped) return say('stopped');
    if (size && !shrinker) say('as it comes');
    const recorder = this.recorder = new Recorder({
      name, sound: this.hasSound, post: say,
      askKey: shrinker ? () => {} : () => this.send({ t: 'idr', after: Math.max(this.next, 0) }),
    });
    // Also true while the last pictures are being encoded.
    recorder.encoded = !!shrinker;
    shrinker?.start(recorder);
    this.shrinker = shrinker;
  }

  async stopRecording() {
    const { shrinker, recorder } = this;
    this.shrinker = null;
    await shrinker?.finish();
    recorder?.stop();
  }

  quality(q) { return this.send({ t: 'quality', max_height: q?.height || null, max_mbps: q?.mbps || null }); }

  onDatagram(d) {
    if (d[0] === VIDEO) { if (!this.paused) this.onShard(d); }
    else if (d[0] === AUDIO) this.onSound(d);
  }

  onShard(d) {
    if (d.length <= HEADER) return;
    const h = videoHeader(d), now = performance.now();
    if (h.len > 8 << 20) return;
    this.window.bytes += d.length;
    this.closed ??= h.frame - 1;
    if (h.frame > this.newest) this.newest = h.frame;
    // Arrivals are counted apart from decoding: a frame is usable before its last packet is in,
    // and what comes after that was not lost.
    if (h.frame > this.closed) {
      const t = this.tally.get(h.frame);
      if (t) t.got++; else this.tally.set(h.frame, { total: layout(h.len, h.parity).total, got: 1 });
    }
    if (h.frame < this.next || this.ready.has(h.frame)) return;
    let a = this.parts.get(h.frame);
    if (!a) {
      a = new Assembly(h);
      this.parts.set(h.frame, a);
      // The first packet of a frame shows how long the queue on the way is.
      if (!h.key) this.window.delay.push(this.queueDelay(now, h.ts));
    }
    if (a.h.len !== h.len || a.h.parity !== h.parity || a.h.epoch !== h.epoch) return;
    if (a.add(h.idx, d.subarray(HEADER))) {
      this.ready.set(h.frame, a);
      a.at = now;
      this.pump();
    }
  }

  /** Time above the fastest trip in the last 20 s, which also cancels clock differences. */
  queueDelay(now, ts) {
    const off = now - ts, b = this.base;
    if (!b.length || now - b.at(-1)[0] > 1000) b.push([now, off]);
    else if (off < b.at(-1)[1]) b.at(-1)[1] = off;
    while (now - b[0][0] > 20000) b.shift();
    return off - Math.min(...b.map((x) => x[1]));
  }

  /** Decodes complete frames strictly in order. */
  async pump() {
    if (this.pumping) return;
    this.pumping = true;
    try {
      for (;;) {
        if (this.needKey || !this.ready.has(this.next)) {
          // A complete keyframe further on makes everything before it unnecessary.
          const keys = [...this.ready.values()].filter((a) => a.h.key && a.h.frame >= this.next && this.keys.has(a.h.epoch));
          if (!keys.length) return;
          this.next = Math.max(...keys.map((a) => a.h.frame));
          this.needKey = false;
        }
        const a = this.ready.get(this.next);
        const key = this.keys.get(a.h.epoch);
        if (!key) { this.lost(); return; }
        if (a.dataGot < a.l.data) this.stats.repaired++;
        this.ready.delete(this.next);
        this.parts.delete(this.next);
        this.next++;
        this.stuckSince = 0;
        for (const f of this.ready.keys()) if (f < this.next) this.ready.delete(f);
        let plain;
        try { plain = await key.open(VIDEO, a.h.frame, videoAad(a.h), a.bytes()); } catch { this.lost(); continue; }
        if (!this.needKey) this.decode(a.h, plain);
      }
    } finally { this.pumping = false; }
  }

  /** Runs often: gives up on a frame once later ones have arrived and it still has not. */
  check() {
    const now = performance.now();
    if (!this.needKey) {
      const later = [...this.ready.values()].filter((a) => a.h.frame > this.next);
      if (later.length) {
        this.stuckSince ||= Math.min(...later.map((a) => a.at));
        if (later.length >= 4 || now - this.stuckSince > 30) this.lost();
      }
    }
    if (this.needKey && this.newest && now - this.asked > 250) {
      // Still none: it was lost as well, or sent before the relay let this viewer have any. The
      // newest frame may be one, and still arriving.
      const after = this.asked ? Math.max(this.next, this.newest - 1) : this.next;
      this.asked = now;
      this.send({ t: 'idr', after });
    }
    // Late packets of a finished frame would otherwise keep a stale entry alive.
    if (this.parts.size > 60) for (const f of this.parts.keys()) if (f < this.newest - 40) this.parts.delete(f);
  }

  lost() {
    if (this.needKey) return;
    this.needKey = true;
    this.stats.lost++;
    this.stuckSince = 0;
    this.asked = 0;
    for (const f of this.parts.keys()) if (f <= this.next) this.parts.delete(f);
    this.check();
    this.pump();
  }

  decode(h, plain) {
    const codec = CODEC_BY_ID[plain[0]];
    const v = new DataView(plain.buffer, plain.byteOffset);
    const w = v.getUint16(1), ht = v.getUint16(3), id = `${codec} ${w}x${ht}`;
    if (this.recorder && !this.recorder.encoded) this.recorder.video(h, codec, w, ht, plain.subarray(5));
    if (this.decoder?.state !== 'configured' || (h.key && this.config !== id)) {
      if (!h.key) return this.lost();
      if (this.decoder && this.decoder.state !== 'closed') this.decoder.close();
      this.decoder = new VideoDecoder({ output: (f) => this.show(f), error: (e) => { console.warn(e); this.lost(); } });
      this.decoder.configure(videoConfig(codec, w, ht));
      this.config = id;
      this.size = [w, ht];
      this.stats.codec = codec;
      this.stats.size = `${w}x${ht}`;
      this.decodeStart.clear();
    }
    if (this.decoder.decodeQueueSize > 12) {
      // This device decodes too slowly. Showing the present beats showing everything.
      this.stats.freezes++;
      return this.lost();
    }
    const stamp = h.frame * 1000;
    this.decodeStart.set(stamp, { at: performance.now(), ts: h.ts });
    this.decoder.decode(new EncodedVideoChunk({ type: h.key ? 'key' : 'delta', timestamp: stamp, data: plain.subarray(5) }));
  }

  show(f) {
    // Some AV1 encoders round the size up, and put nothing useful in the rest.
    const [w, h] = this.size, r = f.visibleRect;
    const area = [0, 0, Math.min(1, w / r.width) * f.displayWidth, Math.min(1, h / r.height) * f.displayHeight].map(Math.round);
    const t = this.decodeStart.get(f.timestamp);
    if (t) this.stats.decode += (performance.now() - t.at - this.stats.decode) / 16;
    // A mistake here must not cost the picture.
    if (t && this.shrinker) try { this.shrinker.picture(f, t.ts, area); } catch (e) { this.recorder.fail(e); }
    for (const k of this.decodeStart.keys()) { if (k > f.timestamp) break; this.decodeStart.delete(k); }
    const c = this.canvas;
    if (c.width !== area[2] || c.height !== area[3]) {
      [, , c.width, c.height] = area;
      this.post('size', { w: c.width, h: c.height });
    }
    this.g.drawImage(f, ...area, ...area);
    this.begin();
    f.close();
    this.stats.shown++;
  }

  report() {
    if (this.paused) return;
    const w = this.window, now = performance.now();
    // The last few frames may still have packets on the way.
    for (let f = this.closed + 1; f <= this.newest - 4; f++) {
      const t = this.tally.get(f);
      if (t) this.usual = t.total;
      w.expected += t?.total ?? this.usual ?? 0; // not a single packet arrived
      w.got += t?.got ?? 0;
      this.tally.delete(f);
      this.closed = f;
    }
    const b = new Uint8Array(15), v = new DataView(b.buffer);
    const cap = (x) => Math.max(0, Math.min(65535, Math.round(x)));
    const delay = w.delay.length ? w.delay.reduce((a, x) => a + x, 0) / w.delay.length : 0;
    const kbps = (w.bytes * 8) / (now - w.at);
    b[0] = 16;
    v.setUint32(1, this.newest);
    v.setUint16(5, cap(w.expected));
    v.setUint16(7, cap(w.got));
    v.setUint16(9, cap(delay));
    v.setUint32(11, Math.round(kbps));
    if (this.newest) this.sendDatagram(b);
    this.stats.delay += (delay - this.stats.delay) / 8;
    this.stats.mbps += (kbps / 1000 - this.stats.mbps) / 8;
    this.window = { expected: 0, got: 0, bytes: 0, delay: [], at: now };
  }

  publish() {
    const now = performance.now(), s = this.stats;
    s.fps = ((s.shown - (this.shownBefore ?? 0)) * 1000) / (now - (this.publishedAt ?? now - 500));
    this.shownBefore = s.shown;
    this.publishedAt = now;
    this.still = this.welcome && !this.paused && s.shown === this.shownAt ? this.still + 0.5 : 0;
    this.shownAt = s.shown;
    this.post('stats', { s: { ...s, still: this.still } });
  }

  /** For the log of the machine, to find where a delay comes from. */
  tell() {
    if (!this.log) return;
    const { via, rtt, delay, fps, decode, lost, repaired } = this.stats;
    this.send({ t: 'stats', via, rtt, queue: delay, fps, decode, waiting: this.decoder?.decodeQueueSize ?? 0, lost, repaired });
  }

  async onSound(d) {
    if (!this.sound) return;
    const seq = new DataView(d.buffer, d.byteOffset).getUint32(4);
    // Every packet is sent twice.
    const seen = () => seq < this.soundNext || this.sounds.has(seq);
    const key = this.keys.get(d[2]);
    if (seen() || !key) return;
    let opus;
    try { opus = await key.open(AUDIO, seq, d.subarray(0, 8), d.subarray(8)); } catch { return; }
    if (seen()) return;
    this.soundNext ??= seq;
    this.sounds.set(seq, { opus, stamp: d[1] << 8 | d[3] });
    this.nextSounds();
  }

  /** Decodes packets in order. The second copy comes right after the following packet, so there is no point in waiting longer. */
  nextSounds(late = false) {
    clearTimeout(this.soundTimer);
    while (this.sounds.size) {
      let missing = 0;
      if (!this.sounds.has(this.soundNext)) {
        if (!late && Math.max(...this.sounds.keys()) < this.soundNext + 2) {
          this.soundTimer = setTimeout(() => this.nextSounds(true), 8);
          return;
        }
        const first = Math.min(...this.sounds.keys());
        missing = first - this.soundNext;
        this.soundNext = first;
        this.stats.soundLost = (this.stats.soundLost ?? 0) + missing;
      }
      const { opus, stamp } = this.sounds.get(this.soundNext);
      this.sounds.delete(this.soundNext++);
      // The first byte of an Opus packet tells its length in microseconds.
      const length = 2500 << ((opus[0] >> 3) & 3);
      this.recorder?.audio(opus, stamp, length, missing);
      if (self.AudioDecoder) this.decodeSound(opus, length, missing);
    }
  }

  decodeSound(opus, length, missing) {
    if (this.audio?.state !== 'configured') {
      this.audio = new AudioDecoder({ output: (a) => this.play(a), error: (e) => console.warn(e) });
      this.audio.configure({ codec: 'opus', sampleRate: 48000, numberOfChannels: 2 });
      this.gaps = new Map();
    }
    if (missing && missing * length <= 20000) this.gaps.set(this.soundAt, missing * length * 0.048);
    this.audio.decode(new EncodedAudioChunk({ type: 'key', timestamp: this.soundAt, data: opus }));
    this.soundAt += length;
  }

  play(a) {
    const ch = [0, 1].map((planeIndex) => {
      const f = new Float32Array(a.numberOfFrames);
      a.copyTo(f, { planeIndex: Math.min(planeIndex, a.numberOfChannels - 1), format: 'f32-planar' });
      return f;
    });
    const missing = this.gaps.get(a.timestamp) ?? 0;
    this.gaps.delete(a.timestamp);
    a.close();
    this.stats.sounds = (this.stats.sounds ?? 0) + 1;
    this.stats.peak = ch[0].reduce((m, x) => Math.max(m, Math.abs(x)), 0);
    this.sound.postMessage([...ch, missing], ch.map((c) => c.buffer));
  }
}
