// The window of the native viewer: what is typed, clicked, copied and heard there, and what the shared
// desktop gets of it.
//   tests/portal/desktop.sh node tests/window.mjs
// Also needs: Xwayland libxtst
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import assert from 'node:assert';

const root = new URL('..', import.meta.url).pathname;
const bin = (n) => join(process.env.CARGO_TARGET_DIR ?? join(root, 'target'), 'release', n);
const dir = mkdtempSync(join(tmpdir(), 'deskstream-window-'));
const PORT = +(process.env.PORT ?? 18843), URL_ = `https://127.0.0.1:${PORT}`;
const relayToml = join(dir, 'server.toml'), clientToml = join(dir, 'desk/client.toml'), home = join(dir, 'home');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const kids = [];
function start(name, cmd, args, env = {}) {
  const p = spawn(cmd, args, { env: { ...process.env, ...env } });
  p.log = '';
  for (const s of [p.stdout, p.stderr]) s.on('data', (d) => { p.log += d; if (process.env.V) process.stderr.write(`[${name}] ${d}`); });
  p.over = new Promise((ok) => p.on('close', ok));
  kids.push(p);
  return p;
}
async function until(what, f, ms = 8000) {
  for (const end = Date.now() + ms; ;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await sleep(50);
  }
}
let failed = 0;
async function check(name, f) {
  try { const r = await f(); console.log(`ok    ${name}${r ? `  (${r})` : ''}`); }
  catch (e) { failed++; console.log(`FAIL  ${name}\n      ${e.message}`); }
}
const run = (cmd, args, o = {}) => execFileSync(cmd, args, { encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'], ...o });
const calls = () => readFileSync(process.env.PORTAL, 'utf8');

try {
  assert(process.env.PORTAL, 'run this through tests/portal/desktop.sh');
  writeFileSync(relayToml, `domain = "127.0.0.1"\nlisten = "[::]:${PORT}"\nself_signed = true\nstate_dir = "${dir}/state"\n`);
  const relay = start('relay', bin('deskstream-server'), ['--config', relayToml, 'run']);
  const key = (await until('relay', () => relay.log.match(/server_key = "(.+)"/)))[1];
  const code = run(bin('deskstream-server'), ['--config', relayToml, 'enroll', 'desk']).match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
  run(bin('deskstream'), ['--config', clientToml, 'enroll', URL_, code, '--server-key', key]);
  writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('enabled = false', 'enabled = true').replace('allow_input = false', 'allow_input = true').replace('clipboard = false', 'clipboard = true').replace('"auto"', '"software"'));
  let share;
  const startShare = async () => {
    share = start('share', bin('deskstream'), ['--config', clientToml, 'share'], { HOME: home });
    await until('share online', () => share.log.includes('sharing as desk'), 15000);
  };
  await startShare();
  const pair = start('pair', bin('deskstream'), ['--config', clientToml, 'pair']);
  const link = (await until('link', () => pair.log.match(/https:\S+#pair=\S+/)))[0];
  await sleep(1000);

  // An X server as large as the first window, itself a window of the shared desktop. Without a
  // desktop in it, as those keep simulated input for themselves.
  const x11 = start('x', 'Xwayland', ['-shm', '-geometry', '1280x720', '-ac', '-noreset', '-displayfd', '1']);
  const x = { DISPLAY: `:${(await until('X', () => x11.log.match(/^(\d+)$/m)))[1]}`, SDL_VIDEO_DRIVER: 'x11' };
  const hand = start('hands', 'python3', [join(root, 'tests/window.py')], x);
  const said = createInterface(hand.stdout)[Symbol.asyncIterator]();
  assert.equal((await said.next()).value, 'ready', hand.log);
  /** Returns the last answer. */
  const hands = async (...lines) => { let r; for (const l of lines) { hand.stdin.write(`${l}\n`); r = (await said.next()).value; } return r; };

  const heard = join(dir, 'heard.raw');
  const open = async (args, env) => {
    const from = share.log.length;
    const v = start('view', bin('deskstream-view'), ['--state', join(dir, 'view.json'), ...args], { ...x, ...env });
    await until('watching', () => share.log.slice(from).includes('is watching')).catch((e) => { throw new Error(e.message + v.log); });
    return v;
  };
  let v = await open([link], { SDL_AUDIO_DRIVER: 'disk', SDL_AUDIO_DISK_OUTPUT_FILE: heard });
  await until('the window', () => hands('focus')).catch((e) => { throw new Error(`${e.message}: ${hand.log} ${v.log} ${x11.log}`); });
  await sleep(1000);
  /** What the shared desktop got from something done in the window. */
  const does = async (what, lines, wanted) => {
    const from = calls().length;
    await hands(...lines);
    return (await until(what, () => calls().slice(from).match(wanted), 4000).catch((e) => { throw new Error(`${e.message}; it got:\n${calls().slice(from)}`); }));
  };

  await check('mouse', async () => {
    const m = await does('click', ['move 640 360', 'button 1 1', 'button 1 0'], /abs ([\d.]+) ([\d.]+) ok\nbutton 0x110 1\n(abs.*\n)?button 0x110 0/);
    assert(Math.abs(m[1] - 640) < 2 && Math.abs(m[2] - 360) < 2, m[0]);
    await does('right click in the corner', ['move 1279 719', 'button 3 1', 'button 3 0'], /abs 127[89].* 71[89].* ok\nbutton 0x111 1\n(abs.*\n)?button 0x111 0/);
    await does('back button', ['button 8 1', 'button 8 0'], /button 0x113 1\n(abs.*\n)?button 0x113 0/);
    await does('wheel', ['button 5 1', 'button 5 0'], /wheel 0 1/);
    await does('wheel up', ['button 4 1', 'button 4 0'], /wheel 0 -1/);
    assert(!/WRONG/.test(calls()));
  });
  await check('keyboard', async () => {
    await does('Shift+A', ['key 42 1', 'key 30 1', 'key 30 0', 'key 42 0'], /key 42 1\nkey 30 1\nkey 30 0\nkey 42 0/);
    await does('AltGr, arrows and the number pad', ['key 100 1', 'key 100 0', 'key 103 1', 'key 103 0', 'key 79 1', 'key 79 0'], /key 100 1\nkey 100 0\nkey 103 1\nkey 103 0\nkey 79 1\nkey 79 0/);
  });
  await check('capturing the mouse, and nothing held after a shortcut', async () => {
    await does('shortcut', ['key 29 1', 'key 56 1', 'key 34 1', 'key 34 0', 'key 56 0', 'key 29 0'], /key 29 1\nkey 56 1\n(key 29 0\nkey 56 0|key 56 0\nkey 29 0)/);
    assert(!/key 34/.test(calls()), 'the machine must not see the G');
    const from = calls().length;
    await hands('by 30 -20', 'by 5 5');
    await sleep(500);
    const sum = [...calls().slice(from).matchAll(/rel (-?\d+) (-?\d+)/g)].reduce((s, m) => [s[0] + +m[1], s[1] + +m[2]], [0, 0]);
    assert(!/abs/.test(calls().slice(from)) && sum[0] > 0 && sum[1] < 0, calls().slice(from));
    await does('click without a place', ['button 1 1', 'button 1 0'], /^button 0x110 1\nbutton 0x110 0/m);
    await hands('key 29 1', 'key 56 1', 'key 34 1', 'key 34 0', 'key 56 0', 'key 29 0');
    await does('free again', ['move 600 300'], /abs/);
    return `moved by ${sum}`;
  });
  await check('another display', async () => {
    await hands('key 29 1', 'key 56 1', 'key 32 1', 'key 32 0', 'key 56 0', 'key 29 0');
    await until('display 2', () => /showing display 2/.test(share.log));
    await sleep(1500);
    // 1024x768 in a window of 1280x720: 160 pixels are black on both sides.
    const m = await does('click', ['move 640 360', 'button 1 1', 'button 1 0'], /abs ([\d.]+) ([\d.]+) second\nbutton 0x110 1/);
    assert(Math.abs(m[1] - 512) < 2 && Math.abs(m[2] - 384) < 2, m[0]);
    const l = await does('its left edge', ['move 161 360', 'button 1 1', 'button 1 0'], /abs ([\d.]+) ([\d.]+) second\nbutton 0x110 1/);
    assert(l[1] < 3, l[0]);
    await hands('key 29 1', 'key 56 1', 'key 32 1', 'key 32 0', 'key 56 0', 'key 29 0');
    await until('display 1', () => /showing display 1/.test(share.log));
    return `pointer at ${m[1]}, ${m[2]}`;
  });
  await check('copying there and pasting here, and the other way', async () => {
    run('wl-copy', ['from the shared one'], { stdio: 'ignore' });
    await until('the clipboard here', async () => await hands('paste') === '"from the shared one"');
    await hands('copy "typed at home, \u00e9"');
    await sleep(100);
    await does('Ctrl+V', ['key 29 1', 'key 47 1', 'key 47 0', 'key 29 0'], /key 29 1\nkey 47 1\nkey 47 0\nkey 29 0/);
    assert.equal(run('wl-paste', ['-n']), 'typed at home, \u00e9');
  });
  await check('sound', async () => {
    const n = 48000 * 3, b = Buffer.alloc(44 + n * 2);
    b.write('RIFF', 0); b.writeUInt32LE(36 + n * 2, 4); b.write('WAVEfmt ', 8); b.writeUInt32LE(16, 16); b.writeUInt16LE(1, 20); b.writeUInt16LE(1, 22);
    b.writeUInt32LE(48000, 24); b.writeUInt32LE(96000, 28); b.writeUInt16LE(2, 32); b.writeUInt16LE(16, 34); b.write('data', 36); b.writeUInt32LE(n * 2, 40);
    for (let i = 0; i < n; i++) b.writeInt16LE(Math.round(Math.sin(i * 0.0576) * 16000), 44 + i * 2);
    writeFileSync(join(dir, 'tone.wav'), b);
    const from = readFileSync(heard).length;
    run('pw-play', [join(dir, 'tone.wav')]);
    await sleep(500);
    // Loud parts, and how often they cross zero: twice in each of the 440 waves a second.
    const h = readFileSync(heard), s = [];
    for (let i = from - from % 8; i + 8 <= h.length; i += 8) s.push(h.readFloatLE(i));
    const first = s.findIndex((v) => Math.abs(v) > 0.2), last = s.findLastIndex((v) => Math.abs(v) > 0.2);
    assert(first > 0, 'nothing was heard');
    let zero = 0, gaps = 0, still = 0;
    for (let i = first + 1; i < last; i++) { zero += s[i - 1] < 0 !== s[i] < 0; still = Math.abs(s[i]) < 0.02 ? still + 1 : 0; gaps += still === 200; }
    const secs = (last - first) / 48000, hz = zero / 2 / secs;
    assert(secs > 2.7 && secs < 3.3 && Math.abs(hz - 440) < 8 && gaps <= 2, `${secs.toFixed(2)} s of ${hz.toFixed(0)} Hz with ${gaps} gaps`);
    return `${secs.toFixed(2)} s of ${hz.toFixed(0)} Hz, ${gaps} gaps`;
  });
  await check('leaving lets go of everything', async () => {
    await does('held', ['key 42 1'], /key 42 1/);
    await does('released', ['key 29 1', 'key 56 1', 'key 16 1', 'key 16 0', 'key 56 0', 'key 29 0', 'key 42 0'], /key 42 0/);
    assert.equal(await Promise.race([v.over, sleep(3000).then(() => 'still there')]), 0);
  });
  await check('leaving while the PIN is asked for again', async () => {
    const pin = async (args, input) => {
      share.kill(); await share.over;
      run(bin('deskstream'), ['--config', clientToml, 'pin', ...args], { input });
      await startShare();
    };
    v = await open([]);
    await pin([], '482915\n482915\n');
    await until('the question', () => v.log.includes('PIN of desk'), 15000);
    await until('the window', () => hands('focus'));
    await hands('key 29 1', 'key 56 1', 'key 16 1', 'key 16 0', 'key 56 0', 'key 29 0');
    const end = await Promise.race([v.over, sleep(3000).then(() => 'still there')]);
    await pin(['--remove']);
    assert.equal(end, 0);
  });
  await check('a Wayland window', async () => {
    const file = join(dir, 'w.png');
    v = await open(['--picture', file, '--statistics'], { SDL_VIDEO_DRIVER: 'wayland' });
    assert.equal(await Promise.race([v.over, sleep(8000).then(() => 'still there')]), 0, v.log);
    assert(existsSync(file));
    return v.log.match(/.*fps.*/)?.[0];
  });
} catch (e) { failed++; console.log(`FAIL  ${e.stack}`); } finally {
  for (const k of kids) k.kill();
  await Promise.race([Promise.all(kids.map((k) => k.over)), sleep(3000)]);
  rmSync(dir, { recursive: true, force: true });
}
console.log(failed ? `${failed} failed` : 'all passed');
process.exit(failed ? 1 : 0);
