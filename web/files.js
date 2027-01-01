// File transfer, in a worker and over a connection of its own, so that neither gets in the way of
// the picture. Uploads go one after another, and so do downloads.

import { concat, handshake, text, unb64, untext } from './wire.js';

const none = new Uint8Array(0);
const PIECE = 1;
const CHUNK = 32 << 10;
const MOST = 4 << 20, LEAST = 64 << 10; // bytes on the way during an upload

export class Files {
  constructor(connect, post) {
    this.connect = connect;
    this.post = (op, d = {}) => post('files', { op, ...d });
    this.jobs = new Map(); // id -> transfer, waiting or running
    this.queue = { put: Promise.resolve(), get: Promise.resolve() };
  }

  onPage(m) {
    if (m.op === 'open') this.m = m.machine;
    else if (m.op === 'list') this.ask({ t: 'list' }).catch((e) => this.post('problem', { text: e.message }));
    else if (m.op === 'cancel') this.cancel(this.jobs.get(m.id));
    else {
      const job = { ...m, sent: 0, got: 0 };
      job.end = new Promise((ok, no) => Object.assign(job, { ok, no }));
      job.end.catch(() => {});
      this.jobs.set(m.id, job);
      this.queue[m.op] = this.queue[m.op].then(() => this.run(job));
    }
  }

  cancel(job) {
    if (!job) return;
    if (job.begun) this.ask({ t: 'cancel', id: job.id }).catch(() => {});
    else {
      // Its turn may come much later.
      this.jobs.delete(job.id);
      this.post('failed', { id: job.id, text: 'Cancelled.' });
    }
    this.fail(job, new Error('Cancelled.'));
  }

  fail(job, error) {
    job.stopped = true;
    job.no(error);
    job.wake?.();
  }

  // ---- connection, opened when first needed and again after it was lost

  link() { return this.opening ??= this.open().catch((e) => { this.opening = null; throw e; }); }

  async open() {
    const [net] = await this.connect(this.m, 'viewer', { host: this.m.name });
    const k = await handshake(net.io, this.m.identity, unb64(this.m.hostKey));
    const link = { net, k, n: 0, tail: Promise.resolve() };
    this.read(link).catch((e) => {
      net.close();
      this.opening = null;
      const lost = link.refused ?? new Error('The connection was lost.');
      for (const job of this.jobs.values()) if (job.begun) this.fail(job, lost);
      if (link.refused) this.post('problem', { text: e.message });
    });
    await this.write(link, text(JSON.stringify({ t: 'files', unlock: this.m.unlock })));
    return link;
  }

  /** Counters are taken in call order, and messages leave in the same order. */
  write(link, b) {
    const sealed = link.k.v2h.seal(0, link.n++, none, b);
    return link.tail = link.tail.then(async () => link.net.io.write(await sealed));
  }

  async ask(m) { return this.write(await this.link(), text(JSON.stringify(m))); }

  async read(link) {
    for (let n = 0; ; n++) {
      const b = await link.k.h2v.open(0, n, none, await link.net.io.read());
      if (b[0] === PIECE) {
        await this.piece(this.jobs.get(new DataView(b.buffer, b.byteOffset).getUint32(1)), b.subarray(5));
        continue;
      }
      const m = JSON.parse(untext(b)), job = this.jobs.get(m.id);
      if (m.t === 'list') this.post('list', { folder: m.folder, list: m.list });
      else if (m.t === 'bye') throw link.refused = new Error(m.text);
      else if (!job) continue; // cancelled meanwhile
      else if (m.t === 'ready') job.size = m.size;
      else if (m.t === 'got') this.confirmed(job, m.bytes);
      else if (m.t === 'done') job.ok(m.name);
      else if (m.t === 'failed') this.fail(job, new Error(m.text));
    }
  }

  // ---- transfers

  async run(job) {
    if (job.stopped) return;
    try {
      if (!job.stopped) await this.link();
      if (!job.stopped) {
        job.begun = true;
        await (job.op === 'put' ? this.put(job) : this.get(job));
      }
      const name = await job.end;
      if (job.op === 'get' && job.got !== job.size) throw new Error('The file is incomplete.');
      await job.disk?.close();
      const blob = job.op === 'get' && !job.disk ? new Blob([...job.blobs, ...job.parts]) : null;
      this.post('done', { id: job.id, name, blob });
    } catch (e) {
      // The machine does not know yet when the problem is on this side.
      if (job.begun && !job.stopped) this.ask({ t: 'cancel', id: job.id }).catch(() => {});
      job.stopped = true;
      job.disk?.abort().catch(() => {});
      this.post('failed', { id: job.id, text: String(e?.message ?? e) });
    }
    this.jobs.delete(job.id);
  }

  async put(job) {
    const { id, file } = job, link = await this.link();
    job.size = file.size;
    job.window = 128 << 10;
    job.marks = []; // [bytes sent, when], to see how long confirmations take
    await this.ask({ t: 'put', id, name: file.name, size: file.size });
    while (job.sent < file.size) {
      while (!job.stopped && job.sent - job.got >= job.window) await new Promise((ok) => job.wake = ok);
      if (job.stopped) return;
      const data = new Uint8Array(await file.slice(job.sent, job.sent + CHUNK).arrayBuffer());
      const head = new Uint8Array(5);
      head[0] = PIECE;
      new DataView(head.buffer).setUint32(1, id);
      job.sent += data.length;
      job.marks.push([job.sent, performance.now()]);
      await this.write(link, concat(head, data));
    }
  }

  /**
   * Sends more at once while confirmations come quickly, and less when they begin to queue, as a
   * queue would hold up the mouse and keyboard.
   */
  confirmed(job, bytes) {
    const now = performance.now(), more = bytes - job.got;
    let at;
    while (job.marks.length && job.marks[0][0] <= bytes) at = job.marks.shift()[1];
    job.got = bytes;
    if (at !== undefined) {
      const took = now - at;
      job.best = Math.min(job.best ?? took, took);
      if (took < job.best * 1.5 + 25) job.window = Math.min(MOST, job.window + more);
      else if (took > job.best * 2 + 50 && now - (job.cut ?? 0) > took) {
        job.window = Math.max(LEAST, job.window * 0.7);
        job.cut = now;
      }
    }
    this.progress(job);
    job.wake?.();
  }

  async get(job) {
    job.parts = [];
    job.blobs = [];
    job.loose = job.told = 0;
    if (job.handle) job.disk = await job.handle.createWritable();
    await this.ask({ t: 'get', id: job.id, name: job.name });
  }

  async piece(job, data) {
    if (!job || job.stopped) return;
    try {
      if (job.disk) await job.disk.write(data);
      else {
        job.parts.push(data);
        job.loose += data.length;
        // The browser can keep blobs on disk, unlike loose pieces.
        if (job.loose > 8 << 20) { job.blobs.push(new Blob(job.parts)); job.parts = []; job.loose = 0; }
      }
    } catch (e) {
      this.ask({ t: 'cancel', id: job.id }).catch(() => {});
      return this.fail(job, e); // most likely a full disk
    }
    job.got += data.length;
    if (job.got - job.told >= 128 << 10) {
      job.told = job.got;
      this.ask({ t: 'got', id: job.id, bytes: job.got }).catch(() => {});
    }
    this.progress(job);
  }

  progress(job) {
    const now = performance.now();
    if (now - (job.shown ?? 0) < 150) return;
    job.shown = now;
    this.post('progress', { id: job.id, got: job.got, size: job.size });
  }
}
