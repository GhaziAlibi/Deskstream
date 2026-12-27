// Recording to MP4 files. The video is either encoded again at a chosen size, or written as it came.
// Sound is always written as it came.
// The files are fragmented: a piece for each second, so what was written is playable even if this
// page is cut short.

import { concat, text } from './wire.js';

// ---------------------------------------------------------------- MP4

const u16 = (...v) => { const b = new Uint8Array(v.length * 2), d = new DataView(b.buffer); v.forEach((x, i) => d.setUint16(i * 2, x)); return b; };
const u32 = (...v) => { const b = new Uint8Array(v.length * 4), d = new DataView(b.buffer); v.forEach((x, i) => d.setUint32(i * 4, x)); return b; };
const u64 = (v) => u32(Math.floor(v / 2 ** 32), v % 2 ** 32);
const bytes = (...v) => Uint8Array.from(v);
const zeros = (n) => new Uint8Array(n);
function box(type, ...parts) {
  const body = concat(...parts);
  return concat(u32(body.length + 8), text(type), body);
}
/** A box with a version and flags. */
const full = (type, version, flags, ...parts) => box(type, u32(version * 2 ** 24 + flags), ...parts);
const MATRIX = u32(0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000);

const VIDEO = 1, SOUND = 2;            // track numbers
const VRATE = 90000, ARATE = 48000;    // ticks per second
// 5 ms of silence, in the same mode of Opus as the machine sends.
const SILENCE = bytes(0xec, 0xff, 0xfe), SILENCE_TICKS = 240;

/** The units of a frame, which come separated by start codes. */
export function units(b) {
  const out = [];
  let from = -1;
  for (let i = 2; i < b.length; i++) {
    if (b[i] > 1) { i += 2; continue; }
    if (b[i] !== 1 || b[i - 1] || b[i - 2]) continue;
    if (from >= 0) out.push(b.subarray(from, i - 2));
    from = i + 1;
  }
  if (from >= 0) out.push(b.subarray(from));
  // Zeros before the next start code are not part of a unit.
  return out.map((u) => { let n = u.length; while (n && !u[n - 1]) n--; return u.subarray(0, n); }).filter((u) => u.length);
}

/** Splits AV1 into its units (OBUs), which carry their own length. */
export function obus(b) {
  const out = [];
  for (let at = 0; at < b.length;) {
    let i = at + 1 + (b[at] >> 2 & 1), n = b.length - i;
    if (b[at] & 2) {
      n = 0;
      for (let k = 0; k < 8; k++) { const x = b[i++]; n += (x & 127) * 2 ** (7 * k); if (!(x & 128)) break; }
    }
    out.push(b.subarray(at, at = i + n));
  }
  return out;
}

const CODECS = {
  h264: { split: units, kind: (u) => u[0] & 31, sets: [7, 8], delimiter: 9 },
  hevc: { split: units, kind: (u) => u[0] >> 1 & 63, sets: [32, 33, 34], delimiter: 35 },
  av1: { split: obus, kind: (u) => u[0] >> 3 & 15, sets: [1], delimiter: 2 },
};

/** What an AV1 sequence header says about the pictures. Their size can be larger than asked for. */
export function av1(u) {
  let from = 1 + (u[0] >> 2 & 1);
  if (u[0] & 2) while (u[from++] & 128);
  let at = from * 8;
  const f = (n) => { let v = 0; for (; n > 0; n--, at++) v = v * 2 + (u[at >> 3] >> 7 - (at & 7) & 1); return v; };
  const out = { profile: f(3), tier: 0 };
  f(1);
  if (f(1)) out.level = f(5);
  else {
    let delays = 0;
    if (f(1)) {
      f(64);
      if (f(1)) { let z = 0; while (!f(1)) z++; f(z); }
      if (f(1)) { delays = f(5) + 1; f(42); }
    }
    const display = f(1);
    for (let i = 0, n = f(5); i <= n; i++) {
      f(12);
      const level = f(5), tier = level > 7 ? f(1) : 0;
      if (!i) Object.assign(out, { level, tier });
      if (delays && f(1)) f(2 * delays + 1);
      if (display && f(1)) f(4);
    }
  }
  const w = f(4) + 1, h = f(4) + 1;
  return { ...out, w: f(w) + 1, h: f(h) + 1 };
}

/** Without the bytes put in to keep start codes unique. */
function unescape(u) {
  const out = [];
  for (let i = 0, z = 0; i < u.length; i++) {
    if (z >= 2 && u[i] === 3) { z = 0; continue; }
    z = u[i] ? 0 : z + 1;
    out.push(u[i]);
  }
  return Uint8Array.from(out);
}

// Numbers from ISO 23091-2.
const COLORS = {
  primaries: { bt709: 1, bt470bg: 5, smpte170m: 6 },
  transfer: { bt709: 1, smpte170m: 6, 'iec61966-2-1': 13 },
  matrix: { rgb: 0, bt709: 1, bt470bg: 5, smpte170m: 6 },
};
/** Tells players how colors were converted, where the stream itself does not. */
function colors(c) {
  const [p, t, m] = ['primaries', 'transfer', 'matrix'].map((k) => COLORS[k][c?.[k]]);
  return p && t && m !== undefined ? box('colr', text('nclx'), u16(p, t, m), bytes(c.fullRange ? 0x80 : 0)) : zeros(0);
}

/** How to decode the video. It always has 8 bits and 4:2:0. */
function describe(codec, w, h, sets, color) {
  const sized = (u) => concat(u16(u.length), u);
  const of = (k) => sets.filter((u) => CODECS[codec].kind(u) === k);
  let config, crop = zeros(0), size = [w, h];
  if (codec === 'av1') {
    const s = av1(sets[0]);
    size = [s.w, s.h];
    config = box('av1C', bytes(0x81, s.profile << 5 | s.level, s.tier << 7 | 0x0c, 0), sets[0]);
    // Some encoders round the size up. The part to show begins at the top left.
    if (s.w !== w || s.h !== h) crop = box('clap', u32(w, 1, h, 1, w - s.w, 2, h - s.h, 2));
  } else if (codec === 'h264') {
    const sps = of(7), pps = of(8), [, profile, compatible, level] = sps[0];
    config = box('avcC', bytes(1, profile, compatible, level, 0xff, 0xe0 | sps.length), ...sps.map(sized), bytes(pps.length), ...pps.map(sized),
      [66, 77, 88].includes(profile) ? zeros(0) : bytes(0xfd, 0xf8, 0xf8, 0));
  } else {
    const profile = unescape(of(33)[0]).subarray(3, 15);
    config = box('hvcC', bytes(1), profile, bytes(0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3),
      ...[32, 33, 34].map((k) => concat(bytes(0x80 | k), u16(of(k).length), ...of(k).map(sized))));
  }
  return box({ h264: 'avc1', hevc: 'hvc1', av1: 'av01' }[codec], zeros(6), u16(1), zeros(16), u16(...size), u32(0x480000, 0x480000, 0), u16(1), zeros(32), u16(24, 0xffff), config, crop, colors(color));
}

/** The start of a file. Its length does not depend on `secs`, so it can be replaced at the end. */
function header(v, sound, secs) {
  const ticks = Math.round(secs * 1000);
  const track = (id, w, h, volume) => full('tkhd', 0, 3, u32(0, 0, id, 0, ticks, 0, 0), u16(0, id - 1, volume, 0), MATRIX, u32(w * 65536, h * 65536));
  const media = (rate, type, name, head, entry) => box('mdia',
    full('mdhd', 0, 0, u32(0, 0, rate, 0), u16(0x55c4, 0)),
    full('hdlr', 0, 0, u32(0), text(type), zeros(12), text(`${name}\0`)),
    box('minf', head, box('dinf', full('dref', 0, 0, u32(1), full('url ', 0, 1))),
      box('stbl', full('stsd', 0, 0, u32(1), entry), full('stts', 0, 0, u32(0)), full('stsc', 0, 0, u32(0)), full('stsz', 0, 0, u32(0, 0)), full('stco', 0, 0, u32(0)))));
  // 120: how many samples the encoder is behind, as set by the mode it runs in.
  const opus = () => box('Opus', zeros(6), u16(1), zeros(8), u16(2, 16, 0, 0), u32(ARATE * 65536), box('dOps', bytes(0, 2), u16(120), u32(ARATE), zeros(3)));
  const extend = (id) => full('trex', 0, 0, u32(id, 1, 0, 0, 0));
  return concat(
    box('ftyp', text('isom'), u32(512), text('isomiso6mp41')),
    box('moov',
      full('mvhd', 0, 0, u32(0, 0, 1000, ticks, 0x10000), u16(0x100, 0), zeros(8), MATRIX, zeros(24), u32(sound ? 3 : 2)),
      box('trak', track(VIDEO, v.w, v.h, 0), media(VRATE, 'vide', 'Video', full('vmhd', 0, 1, zeros(8)), v.entry)),
      ...(sound ? [box('trak', track(SOUND, 0, 0, 0x100), media(ARATE, 'soun', 'Sound', full('smhd', 0, 0, zeros(4)), opus()))] : []),
      box('mvex', full('mehd', 0, 0, u32(ticks)), extend(VIDEO), ...(sound ? [extend(SOUND)] : []))));
}

/** Samples of one track, collected for the next piece. */
class Track {
  constructor(id) { this.id = id; this.clear(0); }
  clear(at) { this.at = at; this.rows = []; this.data = []; this.size = 0; }
  add(data, ticks, key) {
    this.rows.push(ticks, data.length, key ? 0x2000000 : 0x1010000);
    this.data.push(data);
    this.size += data.length;
  }
}

function fragment(n, tracks) {
  const build = (start) => {
    let at = start;
    return box('moof', full('mfhd', 0, 0, u32(n)), ...tracks.map((t) => {
      const run = full('trun', 0, 0x701, u32(t.rows.length / 3, at), u32(...t.rows));
      at += t.size;
      return box('traf', full('tfhd', 0, 0x20000, u32(t.id)), full('tfdt', 1, 0, u64(t.at)), run);
    }));
  };
  const size = tracks.reduce((a, t) => a + t.size, 0);
  return concat(build(build(0).length + 8), u32(size + 8), text('mdat'), ...tracks.flatMap((t) => t.data));
}

/** One MP4 file. `out` has write(bytes), rewrite(bytes at the start) and close(). */
class Movie {
  constructor(out, { codec, w, h, sets, sound, ts, color }) {
    Object.assign(this, { out, codec, w, h, t0: ts, began: performance.now(), last: null, n: 0, size: 0, keys: [], slip: 0 });
    this.sets = sets;
    this.v = { w, h, entry: describe(codec, w, h, sets, color) };
    this.video = new Track(VIDEO);
    this.sound = sound ? new Track(SOUND) : null;
    this.heard = 0;   // ticks of sound so far
    this.put(header(this.v, sound, 0));
  }

  get secs() { return this.last ? this.last.at / VRATE : 0; }

  put(b) { this.size += b.length; this.out.write(b); }

  frame(data, ts, key) {
    // Two frames can have the same millisecond.
    const at = Math.max((ts - this.t0) * 90, this.last ? this.last.at + 90 : 0);
    if (this.last) this.video.add(this.last.data, at - this.last.at, this.last.key);
    if (this.last && (key || at - this.video.at >= VRATE)) this.flush(at);
    this.last = { data, at, key };
  }

  /** Whether the machine's clock and ours agree on how long this has been going. */
  plausible(ts) { return Math.abs(ts - this.t0 - (performance.now() - this.began)) < 10000; }

  silence(n) {
    for (; n > 0; n--) { this.sound.add(SILENCE, SILENCE_TICKS, true); this.heard += SILENCE_TICKS; }
  }

  /** Sound that began at `ts`, after `missing` packets that were lost. */
  packet(data, ts, ticks, missing) {
    const at = (ts - this.t0) * 48;
    if (missing < 200) this.silence(Math.min(missing, Math.floor((at - this.heard) / SILENCE_TICKS)));
    let off = at - this.heard;
    // Nothing was played on the machine for a while, or this file is new.
    if (off > ARATE / 10 || (!this.started && off > 0)) {
      this.silence(Math.floor(off / SILENCE_TICKS));
      this.slip = off = 0;
    }
    if (off < -ARATE / 10 || (!this.started && off < 0)) return;
    this.started = true;
    // The clocks of the sound device and the machine drift apart. Catching up by single ticks
    // cannot be heard.
    this.slip += (off - this.slip) / 100;
    if (Math.abs(this.slip) > 96) ticks += Math.sign(this.slip);
    this.sound.add(data, ticks, true);
    this.heard += ticks;
  }

  /** Writes what has been collected. The next piece starts at `at`. */
  flush(at) {
    const t = this.sound, now = at / VRATE * ARATE;
    // Sound comes a little after the picture. When it is far behind, there is none.
    if (t && this.heard < now - ARATE) this.silence(Math.floor((now - ARATE / 2 - this.heard) / SILENCE_TICKS));
    if (this.video.rows[2] === 0x2000000) this.keys.push([this.video.at, this.size]);
    this.put(fragment(++this.n, [this.video, t].filter((x) => x?.rows.length)));
    this.video.clear(at);
    t?.clear(this.heard);
  }

  /** Ends the file. With a full disk it keeps what was written before. */
  close() {
    try { this.finish(); } catch (e) { this.problem = e; }
    return this.out.close();
  }

  finish() {
    const { last } = this;
    if (last) {
      const end = last.at + VRATE / 60;
      this.video.add(last.data, VRATE / 60, last.key);
      if (this.sound) this.silence(Math.floor((end / VRATE * ARATE - this.heard) / SILENCE_TICKS));
      this.flush(end);
      last.at = end;
    }
    // Where to find each keyframe, for players that look here to jump.
    const index = full('tfra', 1, 0, u32(VIDEO, 0, this.keys.length), ...this.keys.map(([at, from]) => concat(u64(at), u64(from), bytes(1, 1, 1))));
    this.put(box('mfra', index, full('mfro', 0, 0, u32(index.length + 24))));
    this.out.rewrite(header(this.v, !!this.sound, this.secs));
  }
}

// ---------------------------------------------------------------- where it goes

export const FOLDER = 'recordings';

/** In the browser's own storage on disk, which needs no question for each file. */
async function onDisk(name) {
  const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle(FOLDER, { create: true });
  const h = await (await dir.getFileHandle(name, { create: true })).createSyncAccessHandle();
  let at = 0;
  return {
    write(b) {
      for (let n = 0; n < b.length;) {
        const more = h.write(b.subarray(n), { at });
        if (!more) throw new Error('The disk is full.');
        n += more;
        at += more;
      }
    },
    rewrite(b) { h.write(b, { at: 0 }); },
    close() { h.flush(); h.close(); return null; },
  };
}

/** For browsers without that storage, as in private windows. */
function inMemory() {
  let first = null, blobs = [], loose = [], n = 0;
  return {
    write(b) {
      if (!first) { first = b; return; }
      loose.push(b);
      // The browser can keep blobs on disk, unlike loose pieces.
      if ((n += b.length) > 8 << 20) { blobs.push(new Blob(loose)); loose = []; n = 0; }
    },
    rewrite(b) { first = b; },
    close: () => new Blob([first, ...blobs, ...loose], { type: 'video/mp4' }),
  };
}

// ---------------------------------------------------------------- recorder

// ms. Players can jump only to keyframes, which otherwise come just when needed. A keyframe from the
// machine has to be small to arrive in time, so text falls apart for a moment. Hence not often.
const KEY_EVERY = 60000;

/**
 * Takes frames and sound in the order they are decoded. `askKey` requests a keyframe, and `post`
 * tells the page: 'started', 'file' for each finished one, and 'stopped' after the last.
 */
export class Recorder {
  constructor({ name, sound, askKey, post }) {
    Object.assign(this, { name, sound, askKey, post, movie: null, part: 0, asked: performance.now(), clock: null, opening: null, held: [] });
    askKey();
  }

  video({ key, ts }, codec, w, h, data, color) {
    if (this.stopped) return;
    try {
      this.clock = ts;
      if (this.opening) { this.held.push(() => this.video({ key, ts }, codec, w, h, data, color)); return; }
      let m = this.movie;
      if (m && !m.plausible(ts)) { this.end(); m = null; this.ask(); }
      if (performance.now() - this.asked > KEY_EVERY) this.ask();
      if (!m && !key) return;
      const c = CODECS[codec], all = c.split(data).filter((u) => c.kind(u) !== c.delimiter);
      const sets = all.filter((u) => c.sets.includes(c.kind(u)));
      if (key) this.asked = performance.now();
      if (key && (!m || m.codec !== codec || m.w !== w || m.h !== h)) {
        this.end();
        return this.begin({ codec, w, h, sets, sound: this.sound, ts, color }, () => this.video({ key, ts }, codec, w, h, data, color));
      }
      // A changed bitrate can change these too. They then stay in the stream, where decoders look as well.
      if (codec === 'av1') return m.frame(concat(...all), ts, key);
      const known = sets.every((s) => m.sets.some((k) => k.length === s.length && k.every((x, i) => x === s[i])));
      const kept = known ? all.filter((u) => !sets.includes(u)) : all;
      m.frame(concat(...kept.flatMap((u) => [u32(u.length), u])), ts, key);
    } catch (e) { this.fail(e); }
  }

  /** `stamp` is the low 16 bits of the machine's clock when this packet began. */
  audio(data, stamp, micros, missing) {
    if (this.stopped || !this.sound) return;
    if (this.opening) { this.held.push(() => this.audio(data, stamp, micros, missing)); return; }
    if (!this.movie || this.clock === null) return;
    // Whichever time with these bits is nearest to the picture.
    const ts = this.clock + ((stamp - this.clock) << 16 >> 16);
    try { this.movie.packet(data, ts, micros * 0.048, missing); } catch (e) { this.fail(e); }
  }

  ask() { this.asked = performance.now(); this.askKey(); }

  begin(about, first) {
    const now = new Date(), two = (n) => String(n).padStart(2, '0');
    this.stamp ??= `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())} ${two(now.getHours())}.${two(now.getMinutes())}.${two(now.getSeconds())}`;
    const part = ++this.part > 1 ? ` part ${this.part}` : '';
    const file = `${this.name.replace(/[\\/:*?"<>|\x00-\x1f]/g, '_')} ${this.stamp}${part}.mp4`;
    // What arrives meanwhile waits.
    this.held = [first];
    this.opening = onDisk(file).catch(() => inMemory()).then((out) => {
      this.opening = null;
      this.movie = new Movie(out, about);
      this.movie.file = file;
      if (this.part === 1) this.post('started');
      const { held } = this;
      this.held = [];
      for (const f of held) f();
    }).catch((e) => this.fail(e));
  }

  end() {
    const m = this.movie;
    this.movie = null;
    if (!m) return;
    this.post('file', { name: m.file, blob: m.close(), size: m.size });
    if (m.problem) throw m.problem;
  }

  fail(e) {
    console.info('recording:', e);
    this.stop(e?.name === 'QuotaExceededError' ? 'The disk is full.' : String(e?.message ?? e));
  }

  async stop(error) {
    if (this.stopped) return;
    // A file that is just being opened gets what is waiting for it.
    if (this.opening) await this.opening;
    if (this.stopped) return;
    this.stopped = true;
    try { this.end(); } catch (e) { error ??= String(e?.message ?? e); }
    this.post('stopped', { error });
  }
}

// ---------------------------------------------------------------- encoding again

const RATES = { high: 8e6, medium: 4e6, low: 2e6 };  // for 720p at 60 fps
const OWN_KEY_EVERY = 5000;                          // ms. These cost only a little room in the file

/** Encodes decoded pictures at one size and gives them to a recorder. */
export class Shrinker {
  /** Returns null when this browser cannot encode H.264. `w` and `h` are of the picture now. */
  static async make({ size, fps, quality }, w, h) {
    if (!self.VideoEncoder) return null;
    // The shorter side counts, for upright displays.
    const k = size / Math.min(w, h), even = (x) => Math.max(2, Math.round(x * k / 2) * 2);
    const width = even(w), height = even(h);
    const bitrate = Math.round(RATES[quality] * (width * height / 921600) * Math.sqrt(fps / 60));
    for (const codec of ['avc1.640033', 'avc1.4d0033', 'avc1.42e033']) {
      const config = { codec, width, height, bitrate, framerate: fps, bitrateMode: 'variable', latencyMode: 'realtime', avc: { format: 'annexb' } };
      try { if ((await VideoEncoder.isConfigSupported(config)).supported) return new Shrinker(config); } catch {}
    }
    return null;
  }

  constructor(config) {
    this.config = config;
    this.period = 1000 / config.framerate;
    this.canvas = new OffscreenCanvas(config.width, config.height);
    this.g = this.canvas.getContext('2d', { alpha: false });
    this.g.imageSmoothingQuality = 'high';
  }

  start(recorder) {
    const { width, height } = this.config;
    this.encoder = new VideoEncoder({
      output: (chunk, about) => {
        this.color = about?.decoderConfig?.colorSpace ?? this.color;
        const data = new Uint8Array(chunk.byteLength);
        chunk.copyTo(data);
        recorder.video({ key: chunk.type === 'key', ts: Math.round(chunk.timestamp / 1000) }, 'h264', width, height, data, this.color);
      },
      error: (e) => recorder.fail(e),
    });
    this.encoder.configure(this.config);
  }

  /** `ts` is the machine's clock in ms, and `area` the part to show: x, y, width and height. */
  picture(frame, ts, area) {
    if (this.encoder.state !== 'configured' || ts < this.due - 4) return;
    this.due = Math.max(this.due ?? ts, ts - this.period) + this.period;
    // This device encodes too slowly. The picture before stays a little longer.
    if (this.encoder.encodeQueueSize > 8) return;
    // The file keeps its size when the picture changes its own, with a border if the shape differs.
    const { width, height } = this.canvas, [x, y, w, h] = area;
    const k = Math.min(width / w, height / h);
    let dw = Math.round(w * k), dh = Math.round(h * k);
    if (width - dw < 4) dw = width;
    if (height - dh < 4) dh = height;
    if (dw < width || dh < height) this.g.fillRect(0, 0, width, height);
    this.g.drawImage(frame, x, y, w, h, (width - dw) >> 1, (height - dh) >> 1, dw, dh);
    const key = !(ts - this.keyAt < OWN_KEY_EVERY);
    if (key) this.keyAt = ts;
    const f = new VideoFrame(this.canvas, { timestamp: ts * 1000 });
    this.encoder.encode(f, { keyFrame: key });
    f.close();
  }

  /** Waits for what is still being encoded. */
  async finish() {
    try { await this.encoder.flush(); } catch {}
    if (this.encoder.state !== 'closed') this.encoder.close();
  }
}
