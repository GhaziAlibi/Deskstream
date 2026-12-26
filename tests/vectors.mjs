// Checks that web/wire.js reads what crates/wire writes.  node tests/vectors.mjs
import { execFileSync } from 'node:child_process';
import assert from 'node:assert';
import { readFileSync } from 'node:fs';
const src = readFileSync(new URL('../web/wire.js', import.meta.url));
const { Assembly, HEADER, Key, VIDEO, b64, unb64, videoAad, videoHeader } = await import('data:text/javascript;base64,' + src.toString('base64'));

const out = execFileSync('cargo', ['run', '-q', '--release', '-p', 'wire', '--example', 'vectors'], { maxBuffer: 1 << 28 });
const key = await Key.from(new Uint8Array(32).fill(7));
let n = 0;
for (const { plain, packets } of JSON.parse(out)) {
  let a, done = false;
  for (const p of packets.map(unb64).reverse()) {
    const h = videoHeader(p);
    a ??= new Assembly(h);
    done = a.add(h.idx, p.subarray(HEADER)) || done;
    assert(!a.add(h.idx, p.subarray(HEADER)), 'duplicates are ignored');
  }
  assert(done, `frame ${n} did not complete`);
  const got = await key.open(VIDEO, a.h.frame, videoAad(a.h), a.bytes());
  assert.equal(b64(got), plain);
  n++;
}
// How long the worst repair takes: 8 of 38 shards missing at 40 Mbps.
const a = new Assembly({ len: 41000, parity: 25 });
for (let i = 8; i < a.l.total; i++) a.add(i, new Uint8Array(i < a.l.data ? Math.min(1100, 41000 - i * 1100) : 1100));
const t = performance.now();
a.bytes();
console.log(`${n} frames match; repairing 8 lost shards took ${(performance.now() - t).toFixed(2)} ms`);
