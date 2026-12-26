// Browser side of crates/wire. Formats must match; tests/vectors.mjs checks FEC and packets.

export const SHARD = 1100;
export const HEADER = 20;
export const VIDEO = 1, AUDIO = 2, INPUT = 3;
const te = new TextEncoder(), td = new TextDecoder();
export const text = (s) => te.encode(s);
export const untext = (b) => td.decode(b);

export function b64(b) {
  let s = '';
  for (const x of new Uint8Array(b)) s += String.fromCharCode(x);
  return btoa(s).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
}
export function unb64(s) {
  return Uint8Array.from(atob(s.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0));
}
export function concat(...parts) {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) { out.set(p, at); at += p.length; }
  return out;
}

// ---------------------------------------------------------------- GF(256) and FEC

const EXP = new Uint8Array(512), LOG = new Uint8Array(256);
for (let i = 0, x = 1; i < 255; i++) {
  EXP[i] = EXP[i + 255] = x;
  LOG[x] = i;
  x <<= 1;
  if (x & 256) x ^= 0x11d;
}
const inv = (a) => EXP[255 - LOG[a]];
const cauchy = (j, c) => inv((128 + j) ^ c);
const tables = new Array(256);
function table(k) {
  if (!tables[k]) {
    const t = tables[k] = new Uint8Array(256);
    if (k) for (let i = 1; i < 256; i++) t[i] = EXP[LOG[k] + LOG[i]];
  }
  return tables[k];
}
function mulAdd(dst, src, k) {
  const t = table(k);
  for (let i = 0; i < dst.length; i++) dst[i] ^= t[src[i]];
}

export function layout(len, parityPct) {
  const data = Math.max(1, Math.ceil(len / SHARD));
  const blocks = Math.ceil(data / 100);
  const widest = Math.ceil(data / blocks);
  const pct = Math.min(parityPct, 100);
  const parity = Math.max(Math.ceil((widest * pct) / 100), pct === 0 ? 0 : pct < 20 ? 1 : 2);
  return { len, data, blocks, parity, total: data + blocks * parity };
}
const blockData = (l, b) => Math.ceil((l.data - b) / l.blocks);

/** Collects the shards of one frame. */
export class Assembly {
  constructor(h) {
    this.h = h;
    const l = this.l = layout(h.len, h.parity);
    this.buf = new Uint8Array(l.total * SHARD);
    this.have = new Uint8Array(l.total);
    this.got = 0;
    this.dataGot = 0;
    this.need = Array.from({ length: l.blocks }, (_, b) => blockData(l, b));
    this.open = l.blocks;
    this.done = false;
  }
  /** Returns true when this shard completes the frame. */
  add(idx, shard) {
    const l = this.l;
    if (this.done || idx >= l.total || this.have[idx]) return false;
    const want = idx < l.data ? Math.min(SHARD, l.len - idx * SHARD) : SHARD;
    if (shard.length !== want) return false;
    this.have[idx] = 1;
    this.got++;
    this.buf.set(shard, idx * SHARD);
    if (idx < l.data) this.dataGot++;
    const b = (idx < l.data ? idx : idx - l.data) % l.blocks;
    if (--this.need[b] === 0) this.open--;
    return (this.done = this.open === 0);
  }
  /** The frame's bytes, rebuilding what was lost. */
  bytes() {
    const l = this.l;
    if (this.dataGot < l.data) for (let b = 0; b < l.blocks; b++) this.#repair(b);
    return this.buf.subarray(0, l.len);
  }
  #repair(b) {
    const l = this.l, buf = this.buf;
    const at = (i) => buf.subarray(i * SHARD, (i + 1) * SHARD);
    const cols = blockData(l, b), missing = [], present = [];
    for (let c = 0; c < cols; c++) (this.have[c * l.blocks + b] ? present : missing).push(c);
    const n = missing.length;
    if (!n) return;
    const rows = [];
    for (let j = 0; rows.length < n; j++) if (this.have[l.data + j * l.blocks + b]) rows.push(j);
    const rhs = rows.map((j) => {
      const r = at(l.data + j * l.blocks + b).slice();
      for (const c of present) mulAdd(r, at(c * l.blocks + b), cauchy(j, c));
      return r;
    });
    const m = rows.map((j) => Uint8Array.from(missing, (c) => cauchy(j, c)));
    for (let i = 0; i < n; i++) {
      const t = table(inv(m[i][i]));
      for (let x = 0; x < n; x++) m[i][x] = t[m[i][x]];
      for (let x = 0; x < SHARD; x++) rhs[i][x] = t[rhs[i][x]];
      for (let r = 0; r < n; r++) {
        const k = m[r][i];
        if (r !== i && k) { mulAdd(m[r], m[i], k); mulAdd(rhs[r], rhs[i], k); }
      }
    }
    missing.forEach((c, i) => at(c * l.blocks + b).set(rhs[i]));
  }
}

export function videoHeader(d) {
  const v = new DataView(d.buffer, d.byteOffset, d.byteLength);
  return {
    key: (d[1] & 1) === 1, epoch: d[2], parity: d[3], frame: v.getUint32(4), len: v.getUint32(8),
    idx: v.getUint16(12), ts: v.getUint32(16),
  };
}
export function videoAad(h) {
  const a = new Uint8Array(11), v = new DataView(a.buffer);
  a[0] = VIDEO; a[1] = h.key ? 1 : 0; a[2] = h.epoch;
  v.setUint32(3, h.frame); v.setUint32(7, h.len);
  return a;
}

// ---------------------------------------------------------------- encryption

const nonce = (kind, n) => {
  const b = new Uint8Array(12);
  b[0] = kind;
  new DataView(b.buffer).setBigUint64(4, BigInt(n));
  return b;
};
export class Key {
  static async from(raw) {
    const k = new Key();
    k.key = await crypto.subtle.importKey('raw', raw, 'AES-GCM', false, ['encrypt', 'decrypt']);
    return k;
  }
  async seal(kind, n, aad, data) {
    return new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv: nonce(kind, n), additionalData: aad }, this.key, data));
  }
  async open(kind, n, aad, data) {
    return new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: nonce(kind, n), additionalData: aad }, this.key, data));
  }
}

export const sign = async (pair, label, msg) =>
  new Uint8Array(await crypto.subtle.sign('Ed25519', pair.privateKey, concat(text(label), msg)));
export async function verify(raw, label, msg, sig) {
  const k = await crypto.subtle.importKey('raw', raw, 'Ed25519', false, ['verify']);
  return crypto.subtle.verify('Ed25519', k, sig, concat(text(label), msg));
}
export const publicKey = async (pair) => new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
const sha256 = async (d) => new Uint8Array(await crypto.subtle.digest('SHA-256', d));
export const pairId = async (secret) => b64((await sha256(concat(text('ds/pair-id/v1'), secret))).subarray(0, 16));
/** Pairing by typed code: the same as code_secret and host_proof in crates/wire/src/e2e.rs. */
export const cleanCode = (s) => s.toUpperCase().replace(/[^A-Z0-9]/g, '');
export async function codeSecret(code) {
  const k = await crypto.subtle.importKey('raw', text(cleanCode(code)), 'PBKDF2', false, ['deriveBits']);
  return new Uint8Array(await crypto.subtle.deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: text('ds/code/v1'), iterations: 600_000 }, k, 128));
}
export async function checkHost(secret, name, key, proof) {
  const k = await crypto.subtle.importKey('raw', secret, { name: 'HMAC', hash: 'SHA-256' }, false, ['verify']);
  return crypto.subtle.verify('HMAC', k, unb64(proof), concat(text('ds/pair-host/v1'), key, text(name)));
}
export async function fingerprint(raw) {
  const d = await sha256(raw);
  return [...d.subarray(0, 8)].map((x) => x.toString(16).padStart(2, '0')).join('').match(/..../g).join('-');
}

const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);

/** Viewer half of the handshake in crates/wire/src/e2e.rs. */
export async function handshake(io, pair, hostKey, secret) {
  const id = await publicKey(pair);
  const eph = await crypto.subtle.generateKey('X25519', false, ['deriveBits']);
  const ephRaw = await publicKey(eph);
  await io.writeJson({ eph: b64(ephRaw), id: b64(id) });
  const r = await io.readJson();
  if (!same(unb64(r.id), hostKey)) throw new Error('This machine has a new identity. Pair with it again.');
  const eh = unb64(r.eph);
  const t = await sha256(concat(text('ds/transcript/v1'), ephRaw, eh, id, hostKey));
  if (!await verify(hostKey, 'ds/host/v1', t, unb64(r.sig))) throw new Error('This machine could not prove its identity.');
  const fin = { sig: b64(await sign(pair, 'ds/viewer/v1', t)) };
  if (secret) {
    const k = await crypto.subtle.importKey('raw', secret, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
    fin.mac = b64(await crypto.subtle.sign('HMAC', k, concat(text('ds/pair/v1'), t)));
  }
  const peer = await crypto.subtle.importKey('raw', eh, 'X25519', false, []);
  const shared = await crypto.subtle.deriveBits({ name: 'X25519', public: peer }, eph.privateKey, 256);
  const base = await crypto.subtle.importKey('raw', shared, 'HKDF', false, ['deriveBits']);
  const derive = async (label) => Key.from(await crypto.subtle.deriveBits(
    { name: 'HKDF', hash: 'SHA-256', salt: t, info: text(label) }, base, 256));
  const keys = { v2h: await derive('ds/v2h'), h2v: await derive('ds/h2v'), dgram: await derive('ds/v2h-dgram') };
  await io.writeJson(fin);
  return keys;
}
