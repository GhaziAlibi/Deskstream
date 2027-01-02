// The native viewer against a machine sharing a test picture. Without a window: SDL draws in memory.
//   node tests/view.mjs [name part|other]     another PORT lets parts run side by side
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { inflateSync } from 'node:zlib';
import assert from 'node:assert';

const root = new URL('..', import.meta.url).pathname;
const bin = (n) => join(process.env.CARGO_TARGET_DIR ?? join(root, 'target'), 'release', n);
const only = process.argv[2];
const dir = mkdtempSync(join(tmpdir(), 'deskstream-view-'));
const PORT = +(process.env.PORT ?? 18743), URL_ = `https://127.0.0.1:${PORT}`;
const relayToml = join(dir, 'server.toml'), clientToml = join(dir, 'desk/client.toml'), home = join(dir, 'home');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const kids = [];
function start(name, args, env = {}, input) {
  const p = spawn(bin(name), args, { env: { ...process.env, ...env } });
  p.log = '';
  for (const s of [p.stdout, p.stderr]) s.on('data', (d) => { p.log += d; if (process.env.V) process.stderr.write(`[${name}] ${d}`); });
  p.over = new Promise((ok) => p.on('close', (c) => ok(c)));
  p.stdin.on('error', () => {});
  p.stdin.end(input ?? '');
  kids.push(p);
  return p;
}
async function until(what, f, ms = 15000) {
  for (const end = Date.now() + ms; ;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await sleep(100);
  }
}
let failed = 0;
async function check(name, f, always) {
  if (!always && only && !only.split('|').some((o) => name.includes(o))) return;
  try { const r = await f(); console.log(`ok    ${name}${r ? `  (${r})` : ''}`); }
  catch (e) { failed++; console.log(`FAIL  ${name}\n      ${e.message}`); }
}
const run = (n, args, input) => execFileSync(bin(n), args, { encoding: 'utf8', input, stdio: ['pipe', 'pipe', 'pipe'] });

/** Size and pixels of a PNG with 8 bits per channel. */
function png(file) {
  const b = readFileSync(file), w = b.readUInt32BE(16), h = b.readUInt32BE(20), n = { 2: 3, 6: 4 }[b[25]], parts = [];
  for (let i = 8; i < b.length; i += 12 + b.readUInt32BE(i)) if (b.toString('latin1', i + 4, i + 8) === 'IDAT') parts.push(b.subarray(i + 8, i + 8 + b.readUInt32BE(i)));
  const raw = inflateSync(Buffer.concat(parts)), out = Buffer.alloc(w * h * n), row = w * n;
  for (let y = 0; y < h; y++) {
    const kind = raw[y * (row + 1)];
    for (let x = 0; x < row; x++) {
      const at = y * row + x, a = x >= n ? out[at - n] : 0, up = y ? out[at - row] : 0, c = x >= n && y ? out[at - row - n] : 0;
      const p = a + up - c, d = [a, up, c].map((v) => Math.abs(p - v));
      const guess = [0, a, up, (a + up) >> 1, d[0] <= d[1] && d[0] <= d[2] ? a : d[1] <= d[2] ? up : c][kind];
      out[at] = raw[y * (row + 1) + 1 + x] + guess;
    }
  }
  /** The average of an area. */
  return { w, h, at: (x, y, aw, ah) => [0, 1, 2].map((c) => {
    let s = 0;
    for (let j = y; j < y + ah; j++) for (let i = x; i < x + aw; i++) s += out[(j * w + i) * n + c];
    return Math.round(s / aw / ah);
  }) };
}

let count = 0;
const quiet = { SDL_VIDEO_DRIVER: 'offscreen', SDL_AUDIO_DRIVER: 'dummy' };
const state = (n) => join(dir, `${n}.json`);
/** Saves a picture of the machine and returns it, with what the viewer said. */
async function look(who, args, { env = {}, input } = {}) {
  const file = join(dir, `${++count}.png`);
  const p = start('deskstream-view', ['--state', state(who), '--picture', file, '--statistics', ...args], { ...quiet, ...env }, input);
  const t = setTimeout(() => p.kill(), 20000), code = await p.over;
  clearTimeout(t);
  assert(code === 0, `it ended with ${code}: ${p.log}`);
  const i = png(file), m = p.log.match(/(\d+) fps, (\S+), (\w+) with (\w+), .*\n.*over (\w+)/);
  // The test picture goes from blue to red, up to its last column.
  const [left, right, edge] = [i.at(0, 460, 80, 200), i.at(i.w - 80, 460, 80, 200), i.at(i.w - 1, 460, 1, 200)];
  assert(left[2] > left[0] + 20 && right[0] > right[2] - 10 && right[0] > left[0] + 30, `wrong colours: ${left} and ${right}`);
  assert(m, p.log);
  // Some HEVC encoders let what they add beyond the edge show in the last columns.
  assert(m[3] === 'Hevc' || edge[0] > left[0] + 20 && edge[1] < right[1] + 20, `the last column is ${edge}, near it ${right}`);
  return { fps: +m[1], size: m[2], codec: m[3], with: m[4], via: m[5], log: p.log, line: m[0].split('\n')[0] };
}
async function refused(who, args, text, o = {}) {
  await assert.rejects(look(who, args, o), (e) => text.test(e.message) || assert.fail(`it said: ${e.message}`));
}

try {
  const base = `domain = "127.0.0.1"\nlisten = "[::]:${PORT}"\nself_signed = true\nstate_dir = "${dir}/state"\n`;
  writeFileSync(relayToml, base);
  const startRelay = async () => {
    const r = start('deskstream-server', ['--config', relayToml, 'run']);
    r.key = (await until('relay', () => r.log.match(/server_key = "(.+)"/)))[1];
    return r;
  };
  let relay = await startRelay();
  const code = run('deskstream-server', ['--config', relayToml, 'enroll', 'desk']).match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
  run('deskstream', ['--config', clientToml, 'enroll', URL_, code, '--server-key', relay.key]);
  const edit = (f) => writeFileSync(clientToml, f(readFileSync(clientToml, 'utf8')));
  edit((t) => t.replace('enabled = false', 'enabled = true').replace('"primary"', '"test:1366x768"').replace('"auto"', '"software"').replace('max_mbps = 40', 'max_mbps = 20').replace(/^codecs = .*$/m, 'codecs = ["h264"]').replace('audio = true', 'audio = false'));
  const startShare = async () => {
    const s = start('deskstream', ['--config', clientToml, 'share'], { HOME: home, XDG_CONFIG_HOME: join(home, '.config') });
    await until('share online', () => s.log.includes('sharing as desk'));
    return s;
  };
  let share = await startShare();
  const again = async (f = () => {}) => { share.kill(); await share.over; await f(); share = await startShare(); };
  const pair = async () => {
    const p = start('deskstream', ['--config', clientToml, 'pair']);
    await until('link', () => /#pair=\S+/.test(p.log));
    // The machine hears of it a moment later.
    await sleep(1000);
    return { link: p.log.match(/https:\S+#pair=\S+/)[0], code: p.log.match(/\b[A-Z0-9]{4}-[A-Z0-9]{4}\b/)[0] };
  };

  {
    const { link } = await pair();
    await check('a pairing link opens the machine', async () => (await look('a', [link])).line, true);
    await check('the link works once', () => refused('b', [link], /not paired|expired/));
  }
  if (!existsSync(state('a'))) throw new Error('nothing can be tested without that');
  await check('it is remembered', async () => {
    assert.match(run('deskstream-view', ['--state', state('a'), 'list']), /^desk\n$/);
    await look('a', []);
    await look('a', [URL_, 'desk']);
    await refused('a', [URL_, 'other'], /no machine other/);
  });
  await check('a pairing code opens the machine', async () => {
    const { code } = await pair();
    await refused('c', ['pair', URL_, 'AAAA-AAAA'], /wrong, was already used/);
    await look('c', ['pair', URL_, code.toLowerCase()]);
    await look('c', []);
  });
  await check('without QUIC', async () => assert.equal((await look('a', ['--tcp'])).via, 'TCP'));
  await check('smaller, as asked', async () => assert.equal((await look('a', ['--height', '480'])).size, '854x480'));
  await check('decoding on the processor', async () => {
    const r = await look('a', [], { env: { DESKSTREAM_SOFTWARE: '1' } });
    assert.equal(r.with, 'software');
    return r.line;
  });
  for (const codec of ['hevc', 'av1']) await check(`playing ${codec}`, async () => {
    const before = readFileSync(clientToml, 'utf8');
    await again(() => edit((t) => t.replace('codecs = ["h264"]', `codecs = ["${codec}", "h264"]`).replace('"software"', '"auto"')));
    try {
      const r = await look('a', []);
      // Not every computer can encode or decode it.
      return `${r.codec.toLowerCase() === codec ? '' : 'NOT TESTED, this computer cannot: '}${r.line}`;
    } finally { await again(() => writeFileSync(clientToml, before)); }
  });
  await check('it connects again by itself', async () => {
    const from = share.log.length, v = start('deskstream-view', ['--state', state('a'), URL_, 'desk'], quiet);
    await until('watching', () => share.log.slice(from).includes('is watching'));
    await again();
    await until('watching again', () => share.log.includes('is watching'), 20000);
    assert.equal(v.exitCode, null);
    v.kill();
    await v.over;
  });
  await check('the PIN is asked for', async () => {
    await again(() => run('deskstream', ['--config', clientToml, 'pin'], '482915\n482915\n'));
    await refused('a', [], /nobody is there to answer|PIN is needed/);
    const r = await look('a', [], { input: '111111\n482915\n' });
    assert.match(r.log, /not the PIN. Tries left/);
    await again(() => run('deskstream', ['--config', clientToml, 'pin', '--remove']));
  });
  await check('a server with a login', async () => {
    const login = run('deskstream', ['password', 'me'], 'correct horse\n');
    relay.kill(); await relay.over;
    writeFileSync(relayToml, `${base}${login}`);
    relay = await startRelay();
    await until('share is back', () => { try { return /desk/.test(run('deskstream-view', ['--state', state('a'), 'list'], 'me\nwrong\nme\ncorrect horse\n')); } catch { return false; } });
    await sleep(3000);
    await look('a', []);
    const kept = readFileSync(state('a'), 'utf8');
    assert(!kept.includes('horse'), 'the password must not be stored');
    await refused('c', [URL_], /user or the password is wrong[^]*nobody is there/, { input: 'me\nwrong\n' });
    const { link } = await pair();
    await look('d', [link]);
  });
  await check('another machine with its name is refused', async () => {
    const kept = readFileSync(state('a'), 'utf8'), s = JSON.parse(kept);
    s.servers[URL_].machines.desk = Buffer.alloc(32, 9).toString('base64url');
    writeFileSync(state('a'), JSON.stringify(s));
    try { await refused('a', [], /identity|prove/); } finally { writeFileSync(state('a'), kept); }
  });
  await check('another server at its address is refused', async () => {
    const kept = readFileSync(state('a'), 'utf8'), s = JSON.parse(kept);
    s.servers[URL_].key = Buffer.alloc(32, 9).toString('base64url');
    writeFileSync(state('a'), JSON.stringify(s));
    try { await refused('a', [], /key|certificate/); } finally { writeFileSync(state('a'), kept); }
  });
} catch (e) { failed++; console.log(`FAIL  ${e.stack}`); } finally {
  for (const k of kids) k.kill();
  await Promise.all(kids.map((k) => k.over));
  rmSync(dir, { recursive: true, force: true });
}
console.log(failed ? `${failed} failed` : 'all passed');
process.exit(failed ? 1 : 0);
