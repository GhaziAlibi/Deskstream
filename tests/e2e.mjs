// The whole path on one machine: relay, a machine sharing a test picture, and a real Chrome.
//   node tests/e2e.mjs [seconds]
import { execFile, execFileSync, spawn } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, statSync, symlinkSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert';
import { createRequire } from 'node:module';

const { chromium } = createRequire(process.env.PLAYWRIGHT_DIR ?? import.meta.url)('playwright');
const root = new URL('..', import.meta.url).pathname;
const bin = (n) => join(root, 'target/release', n);
const seconds = +(process.argv[2] ?? 8);
const only = process.argv[3];
const dir = mkdtempSync(join(tmpdir(), 'deskstream-'));
const kids = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function start(name, cmd, args, env = {}) {
  const p = spawn(cmd, args, { env: { ...process.env, ...env } });
  p.log = '';
  for (const s of [p.stdout, p.stderr]) s.on('data', (d) => { p.log += d; if (process.env.V) process.stderr.write(`[${name}] ${d}`); });
  kids.push(p);
  return p;
}
async function until(what, f, ms = 15000) {
  const end = Date.now() + ms;
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await sleep(100);
  }
}
// A tone, 440 Hz, 16-bit mono. And one that comes and goes, as speech does: 300 ms on, 200 ms off.
for (const [name, on] of [['tone', () => 1], ['voice', (i) => i % 24000 < 14400 ? Math.min(1, (i % 24000) / 480, (14400 - i % 24000) / 480) : 0]]) {
  const n = 48000 * 8, b = Buffer.alloc(44 + n * 2);
  b.write('RIFF', 0); b.writeUInt32LE(36 + n * 2, 4); b.write('WAVEfmt ', 8); b.writeUInt32LE(16, 16); b.writeUInt16LE(1, 20); b.writeUInt16LE(1, 22);
  b.writeUInt32LE(48000, 24); b.writeUInt32LE(96000, 28); b.writeUInt16LE(2, 32); b.writeUInt16LE(16, 34); b.write('data', 36); b.writeUInt32LE(n * 2, 40);
  for (let i = 0; i < n; i++) b.writeInt16LE(Math.round(Math.sin(i * 0.0576) * 16000 * on(i)), 44 + i * 2);
  writeFileSync(join(dir, `${name}.wav`), b);
}
// Another PORT lets parts of this file run side by side.
const PORT = +(process.env.PORT ?? 18443), BAD = PORT + 1;
const size = process.env.SIZE ?? '640x360';
const relayToml = join(dir, 'server.toml'), clientToml = join(dir, 'desk/client.toml');
const run = (n, ...a) => execFileSync(bin(n), a, { encoding: 'utf8' });
const startRelay = () => start('relay', bin('deskstream-server'), ['--config', relayToml, 'run']);
// With a home of its own, so that file transfers stay out of the real one.
const home = join(dir, 'home'), folder = join(home, 'Downloads/Deskstream');
const startShare = (env) => start('share', bin('deskstream'), ['--config', clientToml, 'share'], { ...env, HOME: home, ...(process.env.PORTAL ? {} : { XDG_CONFIG_HOME: join(home, '.config') }) });

let browser, failed = 0;
async function check(name, f) {
  if (only && !only.split('|').some((o) => name.includes(o))) return;
  try { const r = await f(); console.log(`ok    ${name}${r ? `  (${r})` : ''}`); }
  catch (e) { failed++; console.log(`FAIL  ${name}\n      ${e.message}`); }
}
const stats = (page) => page.evaluate(() => window.__stats);
async function watch(page, secs) {
  await until('video', async () => (await stats(page))?.shown > 60, 20000).catch(async (e) => {
    throw new Error(`${e.message}; page says: ${await page.evaluate(() => document.getElementById('status-title').textContent + ' / ' + document.getElementById('status-detail').textContent)}`);
  });
  await sleep(1500);
  const a = await stats(page), t = Date.now();
  await sleep(secs * 1000);
  const b = await stats(page);
  return { ...b, fps: (b.shown - a.shown) / ((Date.now() - t) / 1000), lost: b.lost - a.lost, repaired: b.repaired - a.repaired, all: b };
}
const line = (s) => `${s.fps.toFixed(1)} fps, ${s.size} ${s.codec}, ${s.mbps.toFixed(1)} Mbps over ${s.via}, repaired ${s.repaired}, lost ${s.lost}, rtt ${s.rtt.toFixed(0)} ms`;

try {
  writeFileSync(relayToml, `domain = "127.0.0.1"\nlisten = "[::]:${PORT}"\nself_signed = true\nstate_dir = "${dir}/state"\n`);
  let relay = startRelay();
  const pin = (await until('relay', () => relay.log.match(/server_key = "(.+)"/)))[1];
  const url = `https://127.0.0.1:${PORT}`;
  const code = run('deskstream-server', '--config', relayToml, 'enroll', 'desk').match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
  run('deskstream', '--config', clientToml, 'enroll', url, code, '--server-key', pin);
  await check('a code works once', () => {
    assert.throws(() => execFileSync(bin('deskstream'), ['--config', join(dir, 'x/client.toml'), 'enroll', url, code, '--server-key', pin], { stdio: 'pipe' }), /wrong or was already used/);
  });
  await check('a wrong relay key is refused', () => {
    assert.throws(() => execFileSync(bin('deskstream'), ['--config', join(dir, 'y/client.toml'), 'enroll', url, code, '--server-key', 'A'.repeat(43)], { stdio: 'pipe' }), /does not match server_key/);
  });
  await check('nothing is shared by default', () => {
    assert.throws(() => execFileSync(bin('deskstream'), ['--config', clientToml, 'share'], { stdio: 'pipe' }), /sharing is off/);
  });
  const edit = (f) => writeFileSync(clientToml, f(readFileSync(clientToml, 'utf8')));
  edit((t) => t.replace('enabled = false', 'enabled = true').replace('"primary"', `"test:${size},960x540"`).replace('"auto"', '"software"').replace('max_mbps = 40', 'max_mbps = 20').replace('audio = true', 'audio = false'));
  let share = startShare();
  await until('share online', () => share.log.includes('sharing as desk'));

  browser = await chromium.launch({ args: ['--enable-quic', '--autoplay-policy=no-user-gesture-required', '--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', `--use-file-for-fake-audio-capture=${join(dir, 'voice.wav')}`], executablePath: process.env.CHROME_BIN });
  const ctx = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 760 } });
  const fresh = async (hash, c = ctx, port = PORT, q = '') => {
    const page = await c.newPage();
    page.errors = [];
    page.on('console', (m) => { if (m.type() === 'error' || m.type() === 'warning') page.errors.push(m.text()); if (process.env.V) console.error('[page]', m.text()); });
    page.on('pageerror', (e) => page.errors.push(String(e)));
    await page.goto(`https://127.0.0.1:${port}/${q}${hash}`);
    return page;
  };
  const pair = async () => {
    const p = start('pair', bin('deskstream'), ['--config', clientToml, 'pair']);
    return (await until('link', () => p.log.match(/#pair=\S+/)))[0];
  };

  // Lets a test send what the page has no button for.
  const spy = () => { const W = Worker; window.Worker = class extends W { constructor(...a) { super(...a); window.__worker ??= this; } }; };
  const person = async (hash) => {
    const c = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 760 } });
    await c.addInitScript(spy);
    return [c, await fresh(hash, c)];
  };
  const says = (p, text) => until(`page says ${text}`, () => p.evaluate((t) => document.getElementById('status').innerText.includes(t), text));
  const openTab = async (p, tab) => { if (await p.getAttribute(`#tab-${tab}`, 'aria-selected') !== 'true') await p.click(`#tab-${tab}`); };
  const shareOn = async (p) => {
    await p.mouse.move(640, 5);
    await openTab(p, 'share');
    await p.click('#share');
    return newLink(p, '');
  };
  const newLink = async (p, old) => (await until('invite link', async () => { const v = await p.inputValue('#link'); return v !== old && v; })).replace(/^[^#]*/, '');
  const watching = (p, n) => until(`${n} watching`, () => p.evaluate((n) => document.getElementById('share-badge').textContent.endsWith(`: ${n} watching`), n));

  if (process.env.PORTAL) {
    // A Wayland desktop from tests/portal/desktop.sh: real portal, PipeWire and input calls.
    const calls = () => readFileSync(process.env.PORTAL, 'utf8');
    share.kill('SIGTERM');
    edit((t) => t.replace(/"test:.*?"/, '"primary"').replace('allow_input = false', 'allow_input = true').replace('audio = false', 'audio = true').replace('clipboard = false', 'clipboard = true').replace('microphone = false', 'microphone = true'));
    share = startShare();
    await until('share online', () => share.log.includes('sharing as desk'));
    await ctx.grantPermissions(['clipboard-read', 'clipboard-write']);
    const l = await pair();
    await sleep(1300);
    const p = await fresh(l);
    await until('paired', () => new URL(p.url()).hash === '#view=desk', 20000);
    await check('screen through the portal', async () => {
      const s = await watch(p, seconds);
      if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT });
      // The fake screen is drawn on the CPU and slows down when Chrome needs it.
      assert(s.fps > 108, line(s));
      return line(s);
    });
    await check('mouse', async () => {
      const box = await p.locator('#screen').boundingBox();
      await p.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      await p.mouse.down(); await p.mouse.up();
      await p.mouse.click(box.x + box.width - 1, box.y + box.height - 1, { button: 'right' });
      await p.mouse.wheel(0, 120);
      await until('calls', () => /wheel 0 1/.test(calls()), 3000).catch(() => { throw new Error(calls()); });
      // Part of a notch, as from a touchpad.
      await p.evaluate(() => document.getElementById('screen').dispatchEvent(new WheelEvent('wheel', { deltaY: 40, wheelDeltaY: -40, cancelable: true })));
      await until('part of a notch', () => /scroll 0\.0 5\.0/.test(calls()), 3000).catch(() => { throw new Error(calls()); });
      const c = calls();
      const centre = c.match(/abs ([\d.]+) ([\d.]+) ok\nbutton 0x110 1/);
      assert(Math.abs(centre[1] - 640) < 3 && Math.abs(centre[2] - 360) < 3, centre[0]);
      assert(/button 0x110 0/.test(c) && /button 0x111 1/.test(c) && /button 0x111 0/.test(c) && !/WRONG/.test(c), c);
      return centre[0].replace('\n', ', ');
    });
    await check('a mouse button while another is held, as games use them', async () => {
      const from = calls().length;
      await p.mouse.down({ button: 'right' });
      await p.mouse.down(); await p.mouse.up();
      await p.mouse.down({ button: 'middle' });
      await p.mouse.up({ button: 'right' }); await p.mouse.up({ button: 'middle' });
      await sleep(500);
      assert.equal(calls().slice(from).match(/^button .*$/gm)?.join(', '),
        'button 0x111 1, button 0x110 1, button 0x110 0, button 0x112 1, button 0x111 0, button 0x112 0');
    });
    await check('a captured mouse moves and clicks, as games use it', async () => {
      await p.mouse.move(640, 5);
      await p.click('#lock');
      await until('capture', () => p.evaluate(() => document.pointerLockElement?.id === 'screen'), 3000);
      const from = calls().length;
      await p.mouse.move(700, 300); await p.mouse.move(710, 295);
      // What Chrome gives for the mouse of a test differs from version to version.
      await p.evaluate(() => { const c = document.getElementById('screen'); for (const t of ['pointerrawupdate', 'pointermove', 'mousemove']) c.dispatchEvent(new PointerEvent(t, { button: -1, movementX: 10, movementY: -5, pointerType: 'mouse', bubbles: true })); });
      await p.mouse.down(); await p.mouse.up();
      await p.evaluate(() => document.exitPointerLock());
      await sleep(500);
      const c = calls().slice(from);
      assert(/^rel 10 -5\b/m.test(c) && !/^abs/m.test(c), c);
      assert.equal(c.match(/^button .*$/gm)?.join(', '), 'button 0x110 1, button 0x110 0');
    });
    await check('keyboard, and keys let go when the viewer leaves', async () => {
      await p.keyboard.press('Shift+KeyA');
      await p.keyboard.down('ControlLeft');
      await until('calls', () => /key 29 1/.test(calls()), 3000);
      assert.match(calls().replace(/^(abs|wheel|button).*\n/gm, ''), /key 42 1\nkey 30 1\nkey 30 0\nkey 42 0\nkey 29 1/);
      const q = await fresh('#view=desk');
      await p.close();
      await until('release', () => /key 29 1[^]*key 29 0/.test(calls()), 20000);
      await q.close();
    });
    await check('AltGr, also as Windows reports it, and Ctrl as itself', async () => {
      const c = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 760 }, userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36' });
      const l = await pair();
      await sleep(1300);
      const q = await fresh(l, c);
      await until('paired', () => new URL(q.url()).hash === '#view=desk', 20000);
      await watch(q, 1);
      const typed = async (...events) => {
        const from = calls().length;
        await q.evaluate(async (events) => {
          for (const [type, code, key] of events) {
            if (type === 'wait') await new Promise((r) => setTimeout(r, 50));
            else document.body.dispatchEvent(new KeyboardEvent(`key${type}`, { code, key, bubbles: true, cancelable: true }));
          }
        }, events);
        await sleep(500);
        return calls().slice(from).match(/^key .*$/gm)?.join(', ');
      };
      const ctrl = (t) => [t, 'ControlLeft', 'Control'], altgr = (t) => [t, 'AltRight', 'AltGraph'], e = (t) => [t, 'KeyE', 'e'];
      assert.equal(await typed(ctrl('down'), altgr('down'), e('down'), e('up'), ctrl('up'), altgr('up')), 'key 100 1, key 18 1, key 18 0, key 100 0');
      assert.equal(await typed(ctrl('down'), e('down'), e('up'), ctrl('up')), 'key 29 1, key 18 1, key 18 0, key 29 0');
      assert.equal(await typed(ctrl('down'), ['wait'], ctrl('up')), 'key 29 1, key 29 0');
      assert.equal(await typed(altgr('down'), e('down'), e('up'), altgr('up')), 'key 100 1, key 18 1, key 18 0, key 100 0');
      await c.close();
    });
    await check('another display: its picture, its pointer, and nothing held on the way', async () => {
      const q = await fresh('#view=desk');
      await watch(q, 1);
      await q.keyboard.down('ShiftLeft');
      await until('key', () => /key 42 1\n(?!.*key 42 0)[^]*$/.test(calls()), 3000);
      const from = calls().length;
      await q.evaluate(() => { const s = document.getElementById('display'); s.value = 1; s.onchange(); });
      await until('display 2', async () => (await stats(q)).size === '1024x768', 8000).catch((e) => { throw new Error(e.message + share.log); });
      await until('release', () => /key 42 0/.test(calls().slice(from)), 3000);
      const s = await watch(q, 2);
      const click = async (what) => {
        const start = calls().length, box = await q.locator('#screen').boundingBox();
        await q.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
        return (await until('click', () => calls().slice(start).match(new RegExp(`abs ([\\d.]+) ([\\d.]+) ${what}\\nbutton 0x110 1`)), 3000).catch(() => { throw new Error(calls().slice(start)); })).slice(1).map(Number);
      };
      const two = await click('second');
      assert(Math.abs(two[0] - 512) < 3 && Math.abs(two[1] - 384) < 3, `${two}`);
      await q.evaluate(() => { const s = document.getElementById('display'); s.value = 0; s.onchange(); });
      await until('display 1', async () => (await stats(q)).size === '1280x720', 8000);
      await sleep(300);
      const one = await click('ok');
      assert(Math.abs(one[0] - 640) < 3 && Math.abs(one[1] - 360) < 3, `${one}`);
      await q.close();
      assert(s.fps > 100, line(s));
      return `${line(s)}; pointer at ${two}, then ${one}`;
    });
    await check('a guest gets mouse and keyboard from the owner, and loses them again', async () => {
      const owner = await fresh('#view=desk');
      await watch(owner, 1);
      const [c, g] = await person(await shareOn(owner));
      await watch(g, 1);
      const box = await g.locator('#screen').boundingBox();
      const act = async () => { await g.mouse.move(box.x + 300, box.y + 300); await g.mouse.move(box.x + box.width / 2, box.y + box.height / 2); await g.keyboard.press('KeyB'); };
      let from = calls().length;
      const got = () => calls().slice(from);
      // Also what the page would not send.
      const force = () => g.evaluate(() => { for (const [b, fast] of [[[5, 0, 46, 1]], [[1, 128, 0, 128, 0], true]]) window.__worker.postMessage({ t: 'input', b: Uint8Array.from(b), fast }); });
      await act(); await force(); await sleep(700);
      assert(!/key|abs/.test(got()), got());
      assert(await g.locator('#watch-only').evaluate((e) => !e.hidden) && await g.locator('#lock').evaluate((e) => e.hidden));

      await openTab(owner, 'members');
      const on = owner.locator('#guests input[role=switch]');
      assert(!await on.isChecked());
      await on.click();
      await until('told', () => g.evaluate(() => document.getElementById('watch-only').hidden), 3000);
      await act();
      await until('their input', () => /key 48 1\nkey 48 0/.test(got()) && /abs 6(39|40)/.test(got()), 3000).catch(() => { throw new Error(got()); });
      if (process.env.SHOT) await owner.screenshot({ path: process.env.SHOT.replace('.png', '-control.png') });
      // Nothing else comes with it.
      await g.evaluate(() => { for (const m of [{ t: 'clip', text: 'x' }, { t: 'share', on: false }, { t: 'invite' }]) window.__worker.postMessage(m); });
      for (const what of ['clipboard', 'share', 'invite']) await until(`refused ${what}`, () => share.log.includes(`refused ${what} from guest`), 3000);
      await g.reload();
      await watch(g, 1);
      await until('kept', () => g.evaluate(() => document.getElementById('watch-only').hidden), 3000);

      // Taken back in the middle: what was held is let go, and nothing follows.
      await g.keyboard.down('ShiftLeft');
      await until('held', () => /key 42 1/.test(got()), 3000);
      await until('on', () => on.isChecked(), 3000);
      await on.click();
      await until('let go', () => /key 42 0/.test(got()), 3000);
      await until('told', () => g.evaluate(() => !document.getElementById('watch-only').hidden), 3000);
      from = calls().length;
      await act(); await force(); await sleep(700);
      assert(!/key|abs/.test(got()), got());
      await c.close();
      await owner.close();
    });
    await check('sound', async () => {
      const q = await fresh('#view=desk');
      await watch(q, 1);
      const quiet = (await stats(q)).peak ?? 0;
      const tone = start('tone', 'pw-play', [join(dir, 'tone.wav')]);
      const s = await until('sound', async () => { const x = await stats(q); return x.peak > 0.2 && x; }, 6000).catch(async () => { throw new Error(JSON.stringify(await stats(q)) + tone.log + share.log); });
      const a = (await stats(q)).sounds;
      await sleep(3000);
      const rate = ((await stats(q)).sounds - a) / 3;
      await q.close();
      assert(quiet < 0.01 && rate > 180 && rate < 224, `quiet ${quiet}, ${rate} packets/s`);
      return `${rate.toFixed(0)} packets/s, peak ${s.peak.toFixed(2)}`;
    });
    /** What an app hears from the microphone: how loud it is every 10 ms, and how much of it is our tone. */
    const listen = async (secs) => {
      const wav = join(dir, 'heard.wav');
      const p = start('app', 'pw-record', ['--target', 'deskstream-microphone', '--rate', '48000', '--channels', '1', '--format', 's16', wav]);
      await sleep(secs * 1000);
      p.kill('SIGINT');
      await until('app done', () => p.exitCode !== null || p.signalCode);
      const b = readFileSync(wav), at = b.indexOf('data') + 8, pcm = new Int16Array(b.buffer.slice(b.byteOffset + at, b.byteOffset + at + ((b.length - at) & ~1)));
      if (process.env.KEEP) execFileSync('cp', ['-f', wav, process.env.KEEP]);
      const loud = [];
      let re = 0, all = 0;
      for (let i = 0; i + 480 <= pcm.length; i += 480) loud.push(Math.sqrt(pcm.subarray(i, i + 480).reduce((a, x) => a + x * x, 0) / 480) / 32768);
      // In short pieces, as the player changes its speed a little to keep the delay low.
      for (let i = 0; i + 960 <= pcm.length; i += 960) {
        let r = 0, m = 0;
        for (let k = i; k < i + 960; k++) { r += pcm[k] * Math.cos(k * 0.0576); m += pcm[k] * Math.sin(k * 0.0576); all += pcm[k] ** 2; }
        re += (r * r + m * m) * 2 / 960;
      }
      return { loud, secs: pcm.length / 48000, tone: all ? re / all : 0 };
    };
    const speaks = (h) => h.loud.filter((x) => x > 0.02).length / h.loud.length;
    const quiet = (h) => h.secs > 0.5 && h.loud.every((x) => x < 0.001);
    const micButton = async (p) => { await p.mouse.move(640, 5); await p.click('#mic'); };
    await check('an app here hears the viewer\'s microphone, and only while it is on', async () => {
      const q = await fresh('#view=desk');
      await watch(q, 1);
      const before = await listen(1.5);
      assert(quiet(before), `not quiet before: ${before.secs} s, ${Math.max(...before.loud)}`);
      await micButton(q);
      await until('on', () => share.log.includes('the microphone is on'), 5000);
      if (process.env.SHOT) { await sleep(300); await q.screenshot({ path: process.env.SHOT }); }
      await sleep(2500); // the browser's gain settles
      const a = await stats(q), h = await listen(6), b = await stats(q);
      // Each burst lasts 300 ms, without a hole.
      const runs = [];
      for (let i = 0, n = 0; i <= h.loud.length; i++) { if (h.loud[i] > 0.02) n++; else { if (n) runs.push(n * 10); n = 0; } }
      const whole = runs.slice(1, -1), said = `bursts of ${Math.min(...whole)} to ${Math.max(...whole)} ms, ${(h.tone * 100).toFixed(0)}% our tone, video at ${((b.shown - a.shown) / 6.3).toFixed(0)} fps`;
      assert(whole.length >= 8 && Math.min(...whole) >= 270 && Math.max(...whole) <= 340 && h.tone > 0.7, `${said}: ${runs}`);
      assert(await q.locator('#mic-badge').isVisible());
      await micButton(q);
      await until('off', () => share.log.includes('the microphone is off'), 5000);
      const after = await listen(1.5);
      assert(quiet(after), `not quiet after: ${after.secs} s, ${after.loud.map((x, i) => x && `${i * 10} ms: ${x.toFixed(4)}`).filter(Boolean)}`);
      assert(!await q.locator('#mic-badge').isVisible());
      assert.deepEqual(q.errors, []);
      await q.close();
      return said;
    });
    await check('the microphone over TCP', async () => {
      const q = await fresh('#view=desk', ctx, PORT, '?tcp');
      await watch(q, 1);
      await micButton(q);
      await sleep(2500);
      const h = await listen(3);
      assert.equal((await stats(q)).via, 'TCP');
      await q.close();
      assert(speaks(h) > 0.5 && speaks(h) < 0.7 && h.tone > 0.7, `loud ${speaks(h)} of the time, ${h.tone} our tone`);
    });
    await check('one microphone at a time, never a guest\'s, and off when its viewer leaves', async () => {
      const [a, b] = [await fresh('#view=desk'), await fresh('#view=desk')];
      await watch(a, 1); await watch(b, 1);
      const [c, g] = await person(await shareOn(a));
      await watch(g, 1);
      assert(!await g.evaluate(() => document.getElementById('mic').hidden === false));
      const n = () => share.log.split('the microphone is on').length - 1, was = n();
      // As a page that has been tampered with would do it.
      await g.evaluate(() => { const { port1, port2 } = new MessageChannel(); window.__p = port1; window.__worker.postMessage({ t: 'mic', on: true, port: port2 }, [port2]); setInterval(() => port1.postMessage(Float32Array.from({ length: 480 }, (_, i) => Math.sin(i * 0.0576))), 10); });
      await until('refusal', () => share.log.includes('refused microphone from guest'), 5000);
      assert(quiet(await listen(1.5)), 'a guest was heard');
      assert.equal(n(), was);
      await micButton(a);
      await until('a speaks', () => n() === was + 1, 5000);
      await micButton(b);
      await until('b speaks', () => n() === was + 2, 5000);
      await until('a is off', () => a.evaluate(() => document.getElementById('mic-badge').hidden && document.getElementById('notice').textContent.includes('Another of your browsers')), 3000);
      await sleep(1500);
      assert(speaks(await listen(2)) > 0.4, 'b is not heard');
      const offs = share.log.split('the microphone is off').length;
      await b.close();
      await until('off', () => share.log.split('the microphone is off').length === offs + 1, 5000);
      assert(quiet(await listen(1.5)), 'not quiet after leaving');
      await c.close(); await a.close();
    });
    await check('clipboard both ways', async () => {
      const q = await fresh('#view=desk');
      await watch(q, 1);
      execFileSync('sh', ['-c', 'printf "from the machine" | wl-copy >/dev/null 2>&1']);
      await until('to browser', () => q.evaluate(async () => (await navigator.clipboard.readText()) === 'from the machine'), 5000);
      await q.evaluate(() => navigator.clipboard.writeText('from the browser'));
      await q.keyboard.press('Control+KeyV');
      await until('to machine', () => execFileSync('wl-paste', ['-n'], { encoding: 'utf8' }) === 'from the browser', 5000);
      await q.close();
    });
    await check('pasting needs no permission to read the clipboard', async () => {
      const q = await fresh('#view=desk');
      await watch(q, 1);
      await q.evaluate(() => navigator.clipboard.writeText('without asking'));
      await q.evaluate(() => { navigator.clipboard.readText = () => { window.__asked = true; return Promise.reject(new Error('no')); }; });
      const from = calls().length;
      await q.keyboard.press('Control+KeyV');
      await until('to machine', () => execFileSync('wl-paste', ['-n'], { encoding: 'utf8' }) === 'without asking', 5000);
      assert(!await q.evaluate(() => window.__asked), 'the page asked');
      await until('the keys', () => /key 47 1\nkey 47 0\nkey 29 0/.test(calls().slice(from)), 3000);
      await q.close();
    });
    await check('a paste leaves no key held when the window is left meanwhile', async () => {
      const q = await fresh('#view=desk');
      await watch(q, 1);
      await q.evaluate(() => navigator.clipboard.writeText('left by then'));
      await q.evaluate(() => addEventListener('paste', () => setTimeout(() => dispatchEvent(new Event('blur')), 20)));
      const from = calls().length;
      await q.keyboard.down('Control'); await q.keyboard.down('KeyV');
      await until('release', () => /key 29 1\n[^]*key 29 0/.test(calls().slice(from)), 3000);
      await sleep(500);
      assert(!/key 47 1/.test(calls().slice(from)), calls().slice(from));
      await q.keyboard.up('KeyV'); await q.keyboard.up('Control');
      await q.keyboard.press('KeyA');
      await until('the next key', () => /key 30 1\nkey 30 0/.test(calls().slice(from)), 3000);
      await q.close();
    });
    await check('a text that is too long is not pasted, and the page says so', async () => {
      const q = await fresh('#view=desk');
      await watch(q, 1);
      execFileSync('sh', ['-c', 'printf "as before" | wl-copy >/dev/null 2>&1']);
      await until('to browser', () => q.evaluate(async () => (await navigator.clipboard.readText()) === 'as before'), 5000);
      await q.evaluate(() => navigator.clipboard.writeText('x'.repeat(200000)));
      await q.keyboard.press('Control+KeyV');
      await until('a word about it', () => q.evaluate(() => !document.getElementById('notice').hidden && document.getElementById('notice').innerText.includes('too long to paste')), 5000);
      assert.equal(execFileSync('wl-paste', ['-n'], { encoding: 'utf8' }), 'as before');
      await q.close();
    });
    await check('120 fps on a still screen, also for a second visit and after a change of rate', async () => {
      writeFileSync(process.env.STILL, '');
      const out = [];
      for (let i = 0; i < 2; i++) {
        const q = await fresh('#view=desk');
        const s = await watch(q, 3);
        await q.close();
        assert(s.fps > 115, line(s));
        out.push(s.fps.toFixed(0));
        await sleep(500);
      }
      rmSync(process.env.STILL);
      return out.join(' and ') + ' fps';
    });
    // KWin can change its displays while it runs, and tells everybody.
    const kscreen = (...a) => execFileSync('kscreen-doctor', a, { encoding: 'utf8', timeout: 8000, env: { ...process.env, QT_QPA_PLATFORM: 'wayland', KSCREEN_BACKEND_INPROCESS: '1' } });
    const kwin = () => { try { return [...kscreen('-o').replace(/\x1b\[[\d;]*m/g, '').matchAll(/^Output: (\d+) (\S+)/gm)].map((m) => [m[2], m[1]]); } catch { return null; } };
    const ids = Object.fromEntries(kwin() ?? []), closed = () => execFileSync('pkill', ['-USR1', '-f', `portal/backend[.]py .*${process.env.PORTAL}`]);
    if (ids['Virtual-1']) await check('the pointer stays in place when the scale of the display changes', async () => {
      const q = await fresh('#view=desk');
      await watch(q, 1);
      const put = async () => {
        const n = calls().length;
        for (let i = 0; i < 3; i++) { await q.mouse.move(400 + i, 300); await sleep(100); }
        const at = calls().slice(n).match(/abs ([\d.]+) ([\d.]+)/g).at(-1).split(' ').slice(1).map(Number);
        return at;
      };
      const [x, y] = await put();
      kscreen(`output.${ids['Virtual-0']}.scale.2`);
      await sleep(700);
      const [hx, hy] = await put();
      kscreen(`output.${ids['Virtual-0']}.scale.1`);
      await q.close();
      assert(Math.abs(hx - x / 2) < 1.5 && Math.abs(hy - y / 2) < 1.5, `${x} ${y}, then ${hx} ${hy}`);
    });
    if (ids['Virtual-1']) await check('a display that goes away does not end sharing, watched or not', async () => {
      for (const o of ctx.pages()) await o.close();
      // Only KDE gives all of them without asking again.
      share.kill('SIGTERM');
      share = startShare({ XDG_CURRENT_DESKTOP: 'KDE' });
      await until('share online', () => share.log.includes('sharing as desk'));
      const q = await fresh('#view=desk'), starts = () => calls().split('\nstart').length;
      await watch(q, 1);
      const turn = (on) => kscreen(`output.${ids['Virtual-1']}.${on ? 'enable' : 'disable'}`);
      const another = (n, why) => until(`another session ${why}`, () => starts() > n, 12000).catch((e) => { throw new Error(`${e.message}\n${share.log}`); });
      let n = starts();
      turn(false); closed();
      await another(n, 'without it');
      await q.evaluate(() => { window.__stats = null; });
      await until('the picture again', () => q.evaluate(() => window.__stats?.fps > 60), 15000);
      // It comes back. That is worth one more session, but not while somebody watches.
      n = starts();
      turn(true);
      await sleep(4000);
      assert.equal(starts(), n, 'whoever watches is not disturbed');
      await q.close();
      await another(n, 'once nobody watches');
      await sleep(3500);
      n = starts();
      turn(false); closed();
      await another(n, 'without it, unwatched');
      n = starts();
      turn(true);
      await another(n, 'with it, unwatched');
      assert.equal(share.exitCode, null);
    });
    await check('stopping from the desktop stays stopped', async () => {
      await sleep(3500); // or it could be because of the display
      // Only the one of this desktop, as others may run beside it.
      execFileSync('pkill', ['-USR1', '-f', `portal/backend[.]py .*${process.env.PORTAL}`]);
      await until('exit', () => share.exitCode === 0, 5000).catch(() => { throw new Error(share.log); });
      assert.match(share.log, /stopped from the desktop/);
    });
    await check('a dialog is waited for, and a no ends sharing for good', async () => {
      writeFileSync(`${process.env.PORTAL}.no`, '');
      const status = () => run('deskstream', '--config', clientToml, 'status');
      assert.match(status(), /Sharing ended: it was stopped from the desktop/);
      share = startShare();
      await until('waiting', () => /^Waiting for permission[^]*asks whether its screen may be shared/.test(status()), 10000);
      await until('the end', () => share.exitCode !== null, 10000);
      assert.equal(share.exitCode, 0, share.log);
      assert.match(status(), /^Not shared[^]*Sharing ended: the screen sharing request was declined/);
      rmSync(`${process.env.PORTAL}.no`);
    });
    throw 'done';
  }

  const link = await pair();
  await sleep(1300);
  let page = await fresh(link);
  await check('pair, then watch at 120 fps over QUIC', async () => {
    const s = await watch(page, seconds);
    if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT });
    if (process.env.SHOT) {
      await page.evaluate(() => document.getElementById('info').click());
      await page.mouse.move(640, 10);
      await sleep(800);
      await page.screenshot({ path: process.env.SHOT.replace('.png', '-bar.png') });
    }
    assert.equal(s.via, 'QUIC');
    assert(s.fps > 117 && s.fps < 123, line(s));
    assert.deepEqual(page.errors, []);
    return line(s);
  });
  await until('paired', () => new URL(page.url()).hash === '#view=desk', 20000);
  await check('the pairing secret leaves the address bar', async () => assert.equal(new URL(page.url()).hash, '#view=desk'));
  await page.close();

  await check('a stranger gets nothing, a used link neither', async () => {
    const other = await browser.newContext({ ignoreHTTPSErrors: true });
    const p = await fresh(link, other);
    await says(p, 'This link no longer works');
    await other.close();
  });
  await check('a typed code pairs once, a wrong one does not', async () => {
    const p = start('pair', bin('deskstream'), ['--config', clientToml, 'pair']);
    const typed = (await until('code', () => p.log.match(/^  ([A-Z2-9]{4}-[A-Z2-9]{4})$/m)))[1];
    await sleep(1300);
    const enter = async (text) => {
      const c = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 760 } });
      const q = await fresh('', c);
      await q.locator('#code').fill(text);
      if (process.env.SHOT) await q.screenshot({ path: process.env.SHOT.replace('.png', '-code.png') });
      await q.locator('#code').press('Enter');
      return [c, q];
    };
    const refused = async (text) => {
      const [c, q] = await enter(text);
      await until('refusal', () => q.evaluate(() => document.getElementById('status-title').textContent === 'This code did not work'));
      await c.close();
    };
    await refused('AAAA-AAAA');
    const [c, q] = await enter(typed.toLowerCase().replace('-', ' '));
    const s = await watch(q, 2);
    assert.equal(new URL(q.url()).hash, '#view=desk');
    await c.close();
    await refused(typed);
    return line(s);
  });
  await check('guests watch, may do nothing else, and are kicked for good', async () => {
    const owner = await fresh('#view=desk');
    await watch(owner, 1);
    assert.throws(() => execFileSync(bin('deskstream'), ['--config', clientToml, 'invite'], { stdio: 'pipe' }), /sharing with guests is off/);
    const one = await shareOn(owner);
    const [c, g] = await person(one);
    const s = await watch(g, 2);
    await watching(owner, 1);
    assert(s.fps > 110, line(s));
    assert.deepEqual(await g.evaluate(() => ['side', 'height', 'mbps', 'lock', 'share-badge', 'watch-only'].map((i) => document.getElementById(i).checkVisibility())), [false, false, false, false, false, true]);
    if (process.env.SHOT) { await owner.screenshot({ path: process.env.SHOT.replace('.png', '-share.png') }); await g.screenshot({ path: process.env.SHOT.replace('.png', '-guest.png') }); }
    await until('used link gone', () => owner.evaluate(() => !document.getElementById('invite').checkVisibility()), 3000);
    // A second person cannot use the same link.
    const [c2, g2] = await person(one);
    await says(g2, 'This link no longer works');
    await c2.close();
    await openTab(owner, 'members');
    const fp = (await owner.locator('#guests .print').innerText()).match(/[0-9a-f]{4}(-[0-9a-f]{4}){3}/)[0];
    await g.evaluate((guest) => {
      const w = window.__worker;
      w.postMessage({ t: 'input', b: Uint8Array.of(5, 0, 30, 1) });
      w.postMessage({ t: 'input', b: Uint8Array.of(1, 0, 1, 0, 1), fast: true });
      w.postMessage({ t: 'clip', text: 'from a guest' });
      w.postMessage({ t: 'quality', quality: { height: 180, mbps: 1 } });
      w.postMessage({ t: 'invite' });
      w.postMessage({ t: 'kick', guest });
      w.postMessage({ t: 'share', on: false });
    }, fp);
    for (const what of ['input', 'clipboard', 'quality', 'invite', 'kick', 'share']) await until(`refused ${what}`, () => share.log.includes(`refused ${what} from guest ${fp}`), 5000);
    await sleep(1500);
    await watching(owner, 1);
    assert.equal((await stats(owner)).size, size);
    // A reload keeps the access while it lasts.
    await g.reload();
    await watch(g, 1);
    await watching(owner, 1);
    await owner.click('#guests button');
    await says(g, 'The owner ended your access');
    await watching(owner, 0);
    await g.goto('about:blank');
    await g.goto(`${url}/${one}`);
    await says(g, 'This link no longer works');
    // Also from the machine, with a link made there.
    const l = run('deskstream', '--config', clientToml, 'invite').match(/#pair=\S+/)[0];
    await sleep(1300);
    await g.goto('about:blank');
    await g.goto(`${url}/${l}`);
    await watch(g, 1);
    run('deskstream', '--config', clientToml, 'kick', fp);
    await says(g, 'The owner ended your access');
    await c.close();
    await owner.close();
    return line(s);
  });
  await check('switching displays, for everyone and by owners only', async () => {
    const [a, b] = [await fresh('#view=desk'), await fresh('#view=desk')];
    await watch(a, 1); await watch(b, 1);
    const [c, g] = await person(await shareOn(a));
    await watch(g, 1);
    assert.deepEqual(await a.locator('#display option').allInnerTexts(), [`Display 1 (${size.replace('x', ' × ')})`, 'Display 2 (960 × 540)']);
    assert(!await g.locator('#display').isVisible());
    await g.evaluate(() => window.__worker.postMessage({ t: 'display', id: 1 }));
    await until('refusal', () => share.log.includes('refused display from guest'), 5000);
    assert.equal((await stats(a)).size, size);
    const all = [a, b, g], shown = await Promise.all(all.map(async (p) => (await stats(p)).shown));
    const t = Date.now();
    await a.mouse.move(640, 5);
    await a.selectOption('#display', '1');
    for (const p of all) await until('display 2', async () => (await stats(p)).size === '960x540', 5000);
    const took = Date.now() - t;
    if (process.env.SHOT) { await a.mouse.move(600, 5); await sleep(400); await a.screenshot({ path: process.env.SHOT.replace('.png', '-display.png') }); }
    await until('menu of the other owner', () => b.evaluate(() => document.getElementById('display').value === '1'), 2000);
    const s = await watch(a, 2);
    assert(s.fps > 110, line(s));
    // The same connection: a new one would count from zero, and end the sharing.
    for (const [i, p] of all.entries()) assert((await stats(p)).shown > shown[i]);
    await watching(a, 1);
    await b.mouse.move(640, 5);
    await b.selectOption('#display', '0');
    for (const p of all) await until('display 1', async () => (await stats(p)).size === size, 5000);
    await c.close(); await a.close(); await b.close();
    return `${took} ms, then ${line(s)}`;
  });
  await check('the sidebar makes room, collapses, and is remembered', async () => {
    const p = await fresh('#view=desk');
    await watch(p, 1);
    const box = (s) => p.locator(s).boundingBox();
    const apart = async () => { const [c, s] = [await box('#screen'), await box('#side')]; return c.x >= 0 && c.x + c.width <= s.x + 1; };
    if (await p.getAttribute('#side', 'data-open') === '1') await p.click('#side-toggle');
    await until('collapsed', async () => (await box('#side')).width < 90 && await apart(), 3000);
    const wide = (await box('#stage')).width;
    for (const [tab, panel] of [['share', 'share-panel'], ['members', 'members-panel'], ['rec', 'rec-panel'], ['stats', 'stats-panel']]) {
      await openTab(p, tab);
      assert.deepEqual(await p.evaluate(() => [...document.querySelectorAll('.page')].filter((x) => x.checkVisibility()).map((x) => x.id)), [panel]);
    }
    await until('room made', async () => (await box('#stage')).width < wide - 250 && await apart(), 3000);
    await until('figures', () => p.evaluate(() => { const t = document.getElementById('figures').innerText; return /Frames per second\s+1[12]\d/.test(t) && /640 × 360/.test(t) && /H\.264/.test(t) && /Via\s+QUIC/.test(t); }), 5000);
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-stats.png') });
    await openTab(p, 'members');
    await p.keyboard.press('ArrowUp');
    assert(await p.locator('#members-panel').isVisible() || await p.locator('#share-panel').isVisible());
    await openTab(p, 'members');
    await p.reload();
    await watch(p, 1);
    assert(await p.locator('#members-panel').isVisible(), 'remembered');
    // The open tab closes itself, and leaves the keyboard to the machine.
    await p.click('#tab-members');
    assert.equal(await p.evaluate(() => document.activeElement === document.body && !document.getElementById('members-panel').checkVisibility()), true);
    assert.deepEqual(p.errors, []);
    // A page left open keeps later ones from drawing, and the connection test waits for frames.
    await p.close();
  });
  await check('sharing ends for all guests with the button, and when the owner leaves', async () => {
    let owner = await fresh('#view=desk');
    await watch(owner, 1);
    const one = await shareOn(owner);
    await owner.click('#invite-new');
    const two = await newLink(owner, `${url}/${one}`);
    await owner.click('#invite-new');
    const unused = await newLink(owner, `${url}/${two}`);
    const people = [await person(one), await person(two)];
    for (const [, p] of people) await watch(p, 1);
    await watching(owner, 2);
    await owner.click('#share-stop');
    for (const [c, p] of people) { await says(p, 'The owner stopped sharing'); await c.close(); }
    const before = (await stats(owner)).shown;
    await sleep(1000);
    assert((await stats(owner)).shown > before + 60, 'the owner keeps watching');
    assert(!await owner.locator('#share-badge').isVisible());
    let [c, p] = await person(unused);
    await says(p, 'This link no longer works');
    await c.close();
    [c, p] = await person(await shareOn(owner));
    await watch(p, 1);
    await owner.close();
    await says(p, 'The owner stopped sharing');
    await c.close();
    assert(!run('deskstream', '--config', clientToml, 'viewers').includes('guest'));
  });
  const digest = (b) => createHash('sha256').update(b).digest('hex');
  const allowFiles = async () => {
    if (share.exitCode === null) share.kill('SIGTERM');
    edit((t) => t.replace('files = false', 'files = true').replace('codecs = ["hevc"]', 'codecs = ["h264"]'));
    share = startShare();
    await until('share online', () => share.log.includes('sharing as desk'));
  };
  const transfer = (p, name, text, ms = 40000) => until(`${name}: ${text}`, () => p.evaluate(([n, t]) => [...document.querySelectorAll('#transfers li')].some((l) => l.innerText.includes(n) && l.innerText.includes(t)), [name, text]), ms).catch(async (e) => { throw new Error(`${e.message}; panel: ${await p.locator('#files-panel').innerText()}; ${share.log}`); });
  const openFiles = (p) => openTab(p, 'files');
  await check('files are off by default, and never for guests', async () => {
    let p = await fresh('#view=desk');
    await watch(p, 1);
    assert(!await p.evaluate(() => document.getElementById('tab-files').hidden === false));
    await p.close();
    assert(!existsSync(folder));
    await allowFiles();
    p = await fresh('#view=desk');
    await watch(p, 1);
    const [c, g] = await person(await shareOn(p));
    await watch(g, 1);
    assert(await g.evaluate(() => document.getElementById('tab-files').hidden));
    const answer = await g.evaluate(async () => {
      const { identity } = await import('/keys.js');
      const m = JSON.parse(sessionStorage.visit), cfg = await (await fetch('config.json')).json();
      const w = new Worker('worker.js', { type: 'module' });
      const said = new Promise((ok) => w.onmessage = ({ data }) => ok(data));
      w.postMessage({ t: 'files', op: 'open', machine: { origin: location.origin, certHash: cfg.certHash, identity: await identity(), ...m } });
      w.postMessage({ t: 'files', op: 'list' });
      return said;
    });
    assert.equal(answer.text, 'Guests can only watch.');
    assert.match(share.log, /refused files from guest/);
    await c.close(); await p.close();
  });
  await check('files go both ways, intact, while the video runs', async () => {
    await allowFiles();
    const p = await fresh('#view=desk');
    await watch(p, 1);
    const big = randomBytes(60e6), up = join(dir, 'big file.bin');
    writeFileSync(up, big);
    writeFileSync(join(dir, 'empty.txt'), '');
    await openFiles(p);
    await until('folder', () => p.evaluate(() => document.getElementById('folder').textContent.includes('Deskstream')));
    let t = Date.now();
    const a = await stats(p);
    await p.setInputFiles('#pick', [up, join(dir, 'empty.txt')]);
    await transfer(p, 'big file.bin', 'Uploaded');
    const upload = 60 / ((Date.now() - t) / 1000);
    await transfer(p, 'empty.txt', 'Uploaded');
    assert.equal(digest(readFileSync(join(folder, 'big file.bin'))), digest(big));
    assert.equal(statSync(join(folder, 'empty.txt')).size, 0);
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-files.png') });
    t = Date.now();
    const got = p.waitForEvent('download', { timeout: 60000 });
    await p.click('[aria-label="Download big file.bin"]');
    const d = await got;
    const download = 60 / ((Date.now() - t) / 1000);
    assert.equal(d.suggestedFilename(), 'big file.bin');
    assert.equal(digest(readFileSync(await d.path())), digest(big));
    const b = await stats(p), secs = (Date.now() - t) / 1000 + 60 / upload;
    const fps = (b.shown - a.shown) / secs;
    // The same name again gets a number.
    await p.setInputFiles('#pick', join(dir, 'empty.txt'));
    await transfer(p, 'empty.txt', 'Uploaded as empty (1).txt');
    assert(fps > 110 && b.lost - a.lost < 3, `${fps} fps, lost ${b.lost - a.lost}`);
    assert.deepEqual(readdirSync(folder).filter((n) => n.startsWith('.')), []);
    assert.deepEqual(p.errors, []);
    await p.close();
    return `up ${upload.toFixed(0)} MB/s, down ${download.toFixed(0)} MB/s, video at ${fps.toFixed(0)} fps`;
  });
  await check('files: drop, cancel, straight to disk, and no way out of the folder', async () => {
    rmSync(folder, { recursive: true, force: true }); // what earlier checks sent
    await allowFiles();
    const p = await fresh('#view=desk');
    await watch(p, 1);
    await p.evaluate(() => {
      const dt = new DataTransfer();
      dt.items.add(new File(['dropped'], 'dropped.txt'));
      const at = document.getElementById('screen');
      at.dispatchEvent(new DragEvent('dragover', { dataTransfer: dt, bubbles: true, cancelable: true }));
      window.__hint = !document.getElementById('drop').hidden;
      at.dispatchEvent(new DragEvent('drop', { dataTransfer: dt, bubbles: true, cancelable: true }));
    });
    assert(await p.evaluate(() => window.__hint && document.getElementById('drop').hidden));
    await transfer(p, 'dropped.txt', 'Uploaded');
    assert.equal(readFileSync(join(folder, 'dropped.txt'), 'utf8'), 'dropped');
    // Cancelling an upload leaves nothing, and the next transfer works.
    writeFileSync(join(dir, 'long.bin'), Buffer.alloc(400e6));
    await p.setInputFiles('#pick', join(dir, 'long.bin'));
    await transfer(p, 'long.bin', 'Uploading');
    await p.click('[aria-label="Cancel long.bin"]');
    await transfer(p, 'long.bin', 'Cancelled');
    await until('nothing left', () => readdirSync(folder).join() === 'dropped.txt', 3000).catch((e) => { throw new Error(`${e.message}, after cancelling: ${readdirSync(folder)}; ${share.log.slice(-600)}`); });
    // Also when the page goes away in the middle.
    const q = await fresh('#view=desk');
    await watch(q, 1);
    await openFiles(q);
    await q.setInputFiles('#pick', join(dir, 'long.bin'));
    await transfer(q, 'long.bin', 'Uploading');
    assert(readdirSync(folder).some((n) => n.endsWith('.part')));
    await q.close();
    await until('nothing left', () => readdirSync(folder).join() === 'dropped.txt', 5000).catch((e) => { throw new Error(`${e.message}, after closing the page: ${readdirSync(folder)}; ${share.log.slice(-600)}`); });
    // Links are neither shown nor followed, whatever the page asks for.
    writeFileSync(join(home, 'secret'), 'outside');
    symlinkSync(join(home, 'secret'), join(folder, 'link'));
    await p.click('#files-reload');
    await sleep(500);
    assert.deepEqual(await p.locator('#files li').evaluateAll((l) => l.map((x) => x.querySelector('button').getAttribute('aria-label'))), ['Download dropped.txt']);
    const tampered = (op, d) => p.evaluate(async ([op, d]) => {
      const { identity } = await import('/keys.js'), { machine } = await import('/keys.js');
      const cfg = await (await fetch('config.json')).json(), w = new Worker('worker.js', { type: 'module' });
      const said = new Promise((ok) => w.onmessage = ({ data }) => { if (data.op === 'done' || data.op === 'failed') ok(`${data.op} ${data.text ?? data.name}`); });
      w.postMessage({ t: 'files', op: 'open', machine: { origin: location.origin, certHash: cfg.certHash, identity: await identity(), ...await machine('desk') } });
      const file = d.body === undefined ? undefined : { name: d.name, size: d.body.length, slice: 0 };
      w.postMessage({ t: 'files', op, id: 1, name: d.name, file });
      const r = await said; w.terminate(); return r;
    }, [op, d]);
    for (const name of ['link', '../secret', '../../secret', join(home, 'secret'), '..']) assert.match(await tampered('get', { name }), /^failed /, name);
    for (const name of ['../out', join(home, 'out'), '..', 'a/b']) assert.match(await tampered('put', { name, body: '' }), /^failed This is not a file name/, name);
    assert(!existsSync(join(home, 'Downloads/out')) && !existsSync(join(home, 'out')));
    // Large downloads are written as they come. Stands in for the save dialog.
    await p.evaluate(() => { window.showSaveFilePicker = async ({ suggestedName }) => window.__file = await (await navigator.storage.getDirectory()).getFileHandle(suggestedName, { create: true }); });
    execFileSync('truncate', ['-s', '1100M', join(folder, 'huge.bin')]);
    await p.click('#files-reload');
    await p.click('[aria-label="Download huge.bin"]');
    await transfer(p, 'huge.bin', 'Downloading');
    await sleep(2000);
    const before = (await stats(p)).shown;
    await sleep(2000);
    const fps = ((await stats(p)).shown - before) / 2;
    await p.click('[aria-label="Cancel huge.bin"]');
    await transfer(p, 'huge.bin', 'Cancelled');
    assert(fps > 105, `${fps} fps`);
    // Taking back the pairing ends transfers at once.
    const both = ['desk/viewers.json', 'state/devices.json'].map((f) => join(dir, f)), kept = both.map((f) => readFileSync(f));
    await p.click('[aria-label="Download huge.bin"]');
    await sleep(500);
    for (const l of run('deskstream', '--config', clientToml, 'viewers').matchAll(/^([0-9a-f-]{19})/gm)) run('deskstream', '--config', clientToml, 'unpair', l[1]);
    await until('cut off', () => p.evaluate(() => document.getElementById('viewer').hidden), 10000);
    // The relay forgot the browser too.
    both.forEach((f, i) => writeFileSync(f, kept[i]));
    await p.close();
    return `video at ${fps.toFixed(0)} fps during a fast download`;
  });
  const withSound = async (codec = 'h264') => {
    if (share.exitCode === null) share.kill('SIGTERM');
    edit((t) => t.replace('audio = false', 'audio = true').replace(/codecs = .*/, `codecs = ["${codec}"]`));
    share = startShare();
    await until('share online', () => share.log.includes('sharing as desk'));
  };
  const tool = (cmd, ...a) => execFileSync(cmd, a, { maxBuffer: 1 << 30, stdio: ['ignore', 'pipe', 'pipe'] });
  /** Reads a recording with FFmpeg: what is in it, and when each flash and each beep begins. */
  let inspected = 0;
  const inspect = (f, cut = false) => {
    const info = JSON.parse(tool('ffprobe', '-v', 'error', '-show_streams', '-show_format', '-show_packets', '-of', 'json', f));
    const [v, a] = ['video', 'audio'].map((k) => info.streams.find((s) => s.codec_type === k));
    const of = (s) => info.packets.filter((p) => p.stream_index === s.index);
    const times = of(v).map((p) => +p.pts_time);
    if (process.env.KEEP_ALL) execFileSync('cp', [f, join(process.env.KEEP_ALL, `${process.pid}-${inspected++}.mp4`)]);
    // Fails on anything that cannot be decoded. A file cut short may end within a picture.
    if (!cut) tool('ffmpeg', '-v', 'error', '-xerror', '-i', f, '-f', 'null', '-');
    const light = tool('ffmpeg', '-v', 'error', '-i', f, '-map', '0:v', '-fps_mode', 'passthrough', '-vf', 'crop=48:16:8:ih-24,scale=1:1:flags=area,format=gray', '-f', 'rawvideo', '-');
    const loud = tool('ffmpeg', '-v', 'error', '-i', f, '-map', '0:a', '-ac', '1', '-f', 's16le', '-');
    const pcm = new Int16Array(loud.buffer.slice(loud.byteOffset, loud.byteOffset + loud.length));
    const flashes = times.filter((_, i) => i && light[i] > 120 && light[i - 1] <= 120), beeps = [];
    for (let i = 0, quiet = 0; i < pcm.length; i++) {
      if (Math.abs(pcm[i]) < 2000) { quiet++; continue; }
      if (quiet > 24000) beeps.push(i / 48000);
      quiet = 0;
    }
    assert(times.length - light.length <= (cut ? 2 : 0) && light.length <= times.length, `${light.length} of ${times.length} pictures`);
    // At either end, only one of a pair may be in the file.
    const off = flashes.filter((t) => t > 0.7 && t < times.at(-1) - 0.3).map((t) => beeps.map((b) => (b - t) * 1000).sort((x, y) => Math.abs(x) - Math.abs(y))[0]);
    return { v, a, info, times, flashes, beeps, off, secs: +info.format.duration, heard: pcm.length / 48000, keys: of(v).filter((p) => p.flags.includes('K')).length, gap: Math.max(...times.slice(1).map((t, i) => t - times[i])) };
  };
  const keep = (from, name) => { if (process.env.KEEP) execFileSync('cp', ['-f', from, join(process.env.KEEP, name)]); };
  const record = async (p) => { await p.mouse.move(640, 5); await p.click('#record'); };
  const recordAs = async (p, size, fps = 60) => {
    await openTab(p, 'rec');
    await p.selectOption('#rec-size', String(size));
    if (size) await p.selectOption('#rec-fps', String(fps));
  };
  await check('sound can be muted, also for the next visit', async () => {
    await withSound();
    const c = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 760 } });
    // Listens to what goes to the speakers.
    await c.addInitScript(() => {
      const connect = AudioNode.prototype.connect;
      AudioNode.prototype.connect = function (to, ...a) {
        if (to instanceof AudioDestinationNode) { window.__out = new AnalyserNode(this.context, { fftSize: 32768 }); connect.call(this, window.__out); }
        return connect.call(this, to, ...a);
      };
    });
    const l = await pair();
    await sleep(1300);
    const p = await fresh(l, c);
    // The loudest in 1.2 s, which has at least one beep.
    const loud = () => p.evaluate(async () => {
      let most = 0;
      for (let i = 0; i < 2; i++) {
        if (i) await new Promise((r) => setTimeout(r, 500));
        const b = new Float32Array(32768);
        window.__out?.getFloatTimeDomainData(b);
        most = b.reduce((m, x) => Math.max(m, Math.abs(x)), most);
      }
      return most;
    });
    const press = async () => { await p.mouse.move(640, 5); await p.click('#mute'); };
    const label = () => p.locator('#mute').textContent();
    await watch(p, 1);
    assert.equal(await label(), 'Mute sound');
    const before = await until('sound', async () => { const x = await loud(); return x > 0.2 && x; }, 5000);
    await press();
    assert.equal(await label(), 'Unmute sound');
    await sleep(1000);
    assert(await loud() < 0.001, 'silent');
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-mute.png') });
    await p.reload();
    await watch(p, 2);
    assert.equal(await label(), 'Unmute sound');
    assert(await loud() < 0.001 && (await stats(p)).sounds > 100 && await p.evaluate(() => window.__out.context.state) === 'running', 'sound arrives and stays silent');
    await press();
    await until('sound again', async () => await loud() > 0.2, 5000);
    assert.deepEqual(p.errors, []);
    await c.close();
    return `peak ${before.toFixed(2)}, then silent`;
  });
  await check('recording at 720p by default: one size, in sync, and nothing asked of the machine', async () => {
    await withSound();
    const p = await fresh('#view=desk');
    await watch(p, 1);
    await openTab(p, 'rec');
    assert.deepEqual(await p.evaluate(() => ['size', 'fps', 'quality'].map((k) => document.getElementById(`rec-${k}`).value)), ['720', '60', 'high']);
    const a = await stats(p);
    await p.click('#rec-start');
    await until('recording', () => p.evaluate(() => /Recording 0:0/.test(document.getElementById('rec-badge').textContent)), 5000);
    assert(await p.locator('#rec-size').isDisabled());
    const t = Date.now();
    await sleep(9000);
    const b = await stats(p), live = (b.shown - a.shown) / ((Date.now() - t) / 1000);
    // Another display: the same file goes on.
    await p.mouse.move(400, 5);
    await p.selectOption('#display', '1');
    await until('display 2', async () => (await stats(p)).size === '960x540', 5000);
    await sleep(2500);
    const got = p.waitForEvent('download', { timeout: 10000 });
    await p.click('#rec-start');
    const f = await (await got).path(), secs = (Date.now() - t) / 1000, r = inspect(f);
    keep(f, '720p.mp4');
    const fps = r.times.length / r.secs, worst = Math.max(...r.off.map(Math.abs));
    const said = `${r.v.width}x${r.v.height}, ${r.secs.toFixed(1)} s, ${fps.toFixed(0)} fps, ${(r.info.format.size * 8 / r.secs / 1e6).toFixed(1)} Mbps, ${r.keys} keyframes, sound ${Math.min(...r.off).toFixed(0)} to ${Math.max(...r.off).toFixed(0)} ms after the picture, live at ${live.toFixed(0)} fps`;
    assert(r.v.codec_name === 'h264' && r.v.width === 1280 && r.v.height === 720 && r.keys >= 2, said);
    assert(Math.abs(r.secs - secs) < 1 && Math.abs(r.heard - r.secs) < 0.1 && fps > 55 && fps < 62, `${said}, ${secs} s by the clock, ${r.heard} s of sound`);
    assert(r.flashes.length >= 8 && worst < 30 && live > 112, `${said}, ${r.flashes.length} flashes`);
    assert.equal(await p.locator('#rec-panel .recordings li').count(), 1);
    // The choice stays, also for the next visit.
    await recordAs(p, 480, 30);
    await p.reload();
    await watch(p, 1);
    const again = p.waitForEvent('download', { timeout: 10000 });
    await record(p);
    await sleep(3000);
    await record(p);
    const small = inspect(await (await again).path());
    assert(small.v.height === 480 && Math.abs(small.times.length / small.secs - 30) < 2, `${small.v.height}, ${small.times.length / small.secs} fps`);
    for (let n = 2; n; n--) {
      const del = p.locator('#rec-panel [aria-label^="Delete"]').first();
      await del.click(); await del.click();
      await until('deleted', async () => await p.locator('#rec-panel .recordings li').count() === n - 1);
    }
    await recordAs(p, 720);
    assert.deepEqual(p.errors, []);
    await p.close();
    return said;
  });
  for (const codec of ['h264', 'hevc']) await check(`recording ${codec} as received: complete, in sync, and split when the size changes`, async () => {
    await withSound(codec);
    const p = await fresh('#view=desk');
    if (codec === 'hevc' && !await p.evaluate(async () => (await VideoDecoder.isConfigSupported({ codec: 'hev1.1.6.L156.B0', codedWidth: 1920, codedHeight: 1080 })).supported)) { await p.close(); await withSound(); return 'skipped: this browser has no HEVC'; }
    await watch(p, 1);
    await recordAs(p, 0);
    await record(p);
    await until('recording', () => p.evaluate(() => /Recording 0:0/.test(document.getElementById('rec-badge').textContent)), 5000);
    const t = Date.now(), a = await stats(p);
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-rec.png') });
    await sleep(13000);
    const b = await stats(p);
    const got = p.waitForEvent('download', { timeout: 10000 });
    await p.click('#record');
    const d = await got, f = await d.path(), secs = (Date.now() - t) / 1000;
    assert.match(d.suggestedFilename(), /^desk \d{4}-\d\d-\d\d \d\d\.\d\d\.\d\d\.mp4$/);
    keep(f, `${codec}.mp4`);
    const r = inspect(f), fps = r.times.length / r.secs, worst = Math.max(...r.off.map(Math.abs));
    const said = `${r.secs.toFixed(1)} s, ${fps.toFixed(0)} fps, ${r.keys} keyframes, sound ${Math.min(...r.off).toFixed(0)} to ${Math.max(...r.off).toFixed(0)} ms after the picture`;
    assert.equal(r.v.codec_name, codec);
    assert.equal(`${r.v.width}x${r.v.height}`, size);
    assert.equal(r.a.codec_name, 'opus');
    assert(Math.abs(r.secs - secs) < 1 && Math.abs(r.heard - r.secs) < 0.1 && fps > 115 && r.keys >= 1, `${said}, ${secs} s by the clock, ${r.heard} s of sound`);
    assert(r.flashes.length >= 12 && worst < 25, `${said}, ${r.flashes.length} flashes, ${r.beeps.length} beeps`);
    assert(b.lost - a.lost < 2, `lost ${b.lost - a.lost}`);
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-recs.png') });
    // Another size: a second file, and nothing sent without asking.
    await record(p);
    await sleep(2500);
    await p.mouse.move(640, 5);
    await p.selectOption('#display', '1');
    await until('display 2', async () => (await stats(p)).size === '960x540', 5000);
    await sleep(2500);
    await p.mouse.move(640, 5);
    await p.click('#record');
    await until('two files', async () => await p.locator('#rec-panel li').count() === 3);
    const sizes = [];
    for (const i of [1, 0]) {
      const got = p.waitForEvent('download');
      await p.locator('#rec-panel [aria-label^="Save"]').nth(i).click();
      const r = inspect(await (await got).path());
      sizes.push(`${r.v.width}x${r.v.height}`);
      assert(r.secs > 1.5 && Math.max(...r.off.map(Math.abs)) < 25, `${r.secs} s, off by ${r.off}`);
    }
    assert.deepEqual(sizes, [size, '960x540']);
    for (let n = 3; n; n--) {
      const del = p.locator('#rec-panel [aria-label^="Delete"]').first();
      await del.click(); await del.click();
      await until('deleted', async () => await p.locator('#rec-panel li').count() === n - 1);
    }
    await recordAs(p, 720);
    assert.deepEqual(p.errors, []);
    await p.close();
    if (codec === 'hevc') await withSound(); // for the checks that follow
    return said;
  });
  await check('AV1 from the graphics card: exact size, and recorded as received', async () => {
    // AMD's encoder makes these 1408x768.
    const was = readFileSync(clientToml, 'utf8');
    if (share.exitCode === null) share.kill('SIGTERM');
    edit((t) => t.replace('audio = false', 'audio = true').replace(/codecs = .*/, 'codecs = ["av1", "h264"]').replace('"software"', '"auto"').replace(/"test:.*?"/, '"test:1366x768"'));
    share = startShare();
    await until('share online', () => share.log.includes('sharing as desk'));
    const back = async () => { share.kill('SIGTERM'); writeFileSync(clientToml, was); share = startShare(); await until('share online', () => share.log.includes('sharing as desk')); };
    const p = await fresh('#view=desk');
    const s = await watch(p, 3);
    if (/no Av1 encoder works/.test(share.log)) { await p.close(); await back(); return 'skipped: no graphics card here encodes AV1'; }
    const canvas = await p.evaluate(() => { const c = document.getElementById('screen'); return c.style.width && [c.getBoundingClientRect().width, c.getBoundingClientRect().height]; });
    assert(s.codec === 'av1' && s.size === '1366x768' && s.fps > 110, line(s));
    assert(Math.abs(canvas[0] / canvas[1] - 1366 / 768) < 0.005, `shown at ${canvas}`);
    await recordAs(p, 0);
    await record(p);
    await sleep(6000);
    const got = p.waitForEvent('download', { timeout: 10000 });
    await record(p);
    const f = await (await got).path(), r = inspect(f), worst = Math.max(...r.off.map(Math.abs));
    keep(f, 'av1.mp4');
    const shown = tool('ffmpeg', '-v', 'error', '-i', f, '-frames:v', '1', '-f', 'rawvideo', '-pix_fmt', 'gray', '-').length;
    assert(r.v.codec_name === 'av1' && shown === 1366 * 768 && r.times.length / r.secs > 110 && worst < 25, `${r.v.codec_name}, ${shown} pixels, ${r.times.length / r.secs} fps, off by ${r.off}`);
    const del = p.locator('#rec-panel [aria-label^="Delete"]').first();
    await del.click(); await del.click();
    // Closing the page too soon would leave the file, and later checks count them.
    await until('deleted', async () => await p.locator('#rec-panel .recordings li').count() === 0);
    await recordAs(p, 720);
    assert.deepEqual(p.errors, []);
    await p.close();
    await back();
    return line(s);
  });
  await check('home page lists the machine as online', async () => {
    const p = await fresh('');
    await until('online', () => p.evaluate(() => document.querySelector('.machine span')?.textContent === 'Online'));
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-home.png') });
    await p.close();
  });
  const tomlNow = readFileSync(clientToml, 'utf8');
  await check('logs of where the time goes, on both ends, only when turned on', async () => {
    const file = join(dir, 'desk/timing.log'), gets = /viewer \d+ gets [\d.]+ Mbps over QUIC, .* the computer is on QUIC.*/;
    assert(!existsSync(file) && !gets.test(relay.log), 'off by default');
    const again = async (on) => {
      const swap = (f) => writeFileSync(f, readFileSync(f, 'utf8').replace(`timing_log = ${!on}`, `timing_log = ${on}`));
      if (!/timing_log/.test(readFileSync(relayToml, 'utf8'))) writeFileSync(relayToml, `timing_log = false\n${readFileSync(relayToml, 'utf8')}`);
      [relayToml, clientToml].forEach(swap);
      share.kill('SIGTERM'); relay.kill('SIGTERM');
      await sleep(1000);
      relay = startRelay();
      await until('relay ready', () => relay.log.includes('relay ready'));
      share = startShare();
      await until('share online', () => share.log.includes('sharing as desk'));
    };
    await again(true);
    const p = await fresh('#view=desk');
    await watch(p, 6);
    const text = run('deskstream', '--config', clientToml, 'log');
    const viewer = text.match(/viewer \d+ over QUIC: round trip \d+ ms, .* repaired/)?.[0];
    const host = text.match(/UTC  \S+ \d+x\d+ with .* fps, .* Mbps allowed.*encode [\d.]+\/[\d.]+.*send .*wait .*/)?.[0];
    const server = relay.log.match(gets)?.[0];
    await p.close();
    await again(false);
    assert(viewer && host && server, `${text}\n${relay.log}`);
    return [viewer, host, server].join('\n      ');
  });
  await check('tune over a 30 Mbps link, and save the result', async () => {
    const net = start('net', join(root, 'target/release/examples/lossy'), [`0.0.0.0:${BAD}`, `127.0.0.1:${PORT}`, 0, 10, 30].map(String));
    await sleep(500);
    edit((t) => t.replace(`:${PORT}`, `:${BAD}`));
    const out = await new Promise((ok, no) => execFile(bin('deskstream'), ['--config', clientToml, 'tune', '--apply'], (e, o, x) => (e ? no(new Error(o + x)) : ok(o))));
    const after = readFileSync(clientToml, 'utf8');
    writeFileSync(clientToml, tomlNow);
    net.kill();
    if (process.env.V) console.log(out);
    const [up, down] = ['upload', 'download'].map((n) => +out.match(new RegExp(`${n} +(\\d+) Mbps`))[1]);
    assert(up >= 24 && up <= 31 && down >= 24 && down <= 31, out);
    const max = +after.match(/^max_mbps = (\d+)/m)[1];
    assert(max <= up && /^resolution = ".+"/m.test(after) && after.includes('nothing is shared until'), after);
    return `up ${up}, down ${down} Mbps; ${after.match(/^(resolution|fps|max_mbps) = \S+/gm).join(', ')}`;
  });
  await check('connection test and quality menus in the browser', async () => {
    const p = await fresh('');
    await p.click('#nav-browser');
    await p.click('#test-run');
    await until('result', () => p.evaluate(() => !document.getElementById('test-use').hidden), 40000);
    const text = await p.locator('#test-result').innerText();
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-test.png') });
    assert.match(text, /Download: \d+ Mbps/);
    await p.click('#nav-machines');
    await p.click('.machine');
    await watch(p, 1);
    await p.mouse.move(640, 5);
    await sleep(500);
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-menus.png') });
    await p.evaluate(() => { const s = document.getElementById('height'); s.add(new Option('180', 180)); s.value = 180; s.onchange(); });
    await until('smaller', async () => (await stats(p)).size === '320x180', 5000);
    await p.evaluate(() => { const s = document.getElementById('mbps'); s.value = 5; s.onchange(); });
    await sleep(3000);
    const s = await watch(p, 3);
    await p.evaluate(() => localStorage.clear());
    await p.close();
    assert(s.fps > 115 && s.mbps < 6, line(s));
    return `${text.split('\n')[0]} Then ${line(s)}`;
  });
  await check('watch over TCP when UDP is blocked', async () => {
    const p = await fresh('#view=desk', ctx, PORT, '?tcp');
    const s = await watch(p, seconds);
    await p.close();
    assert.equal(s.via, 'TCP');
    assert(s.fps > 115, line(s));
    return line(s);
  });
  await check('files over TCP, both ways', async () => {
    await allowFiles();
    const p = await fresh('#view=desk', ctx, PORT, '?tcp'), data = randomBytes(20e6);
    await watch(p, 1);
    writeFileSync(join(dir, 'tcp.bin'), data);
    await openFiles(p);
    await p.setInputFiles('#pick', join(dir, 'tcp.bin'));
    await transfer(p, 'tcp.bin', 'Uploaded');
    assert.equal(digest(readFileSync(join(folder, 'tcp.bin'))), digest(data));
    const got = p.waitForEvent('download', { timeout: 60000 }), t = Date.now(), a = await stats(p);
    await p.click('[aria-label="Download tcp.bin"]');
    assert.equal(digest(readFileSync(await (await got).path())), digest(data));
    const secs = (Date.now() - t) / 1000, b = await stats(p), fps = (b.shown - a.shown) / secs;
    assert.equal(b.via, 'TCP');
    assert(fps > 105, `${fps} fps`);
    await p.close();
    return `down ${(20 / secs).toFixed(0)} MB/s, video at ${fps.toFixed(0)} fps`;
  });
  const title = (p) => p.evaluate(() => document.getElementById('status').hidden ? '' : document.getElementById('status-title').textContent);
  await check('leaving while it connects, and coming back at once', async () => {
    const p = await fresh('#view=desk');
    for (const wait of [0, 30, 120, 400]) {
      await p.evaluate(() => { location.hash = ''; });
      await sleep(wait);
      await p.evaluate(() => { location.hash = '#view=desk'; });
      await sleep(wait);
    }
    // The last one wins, and only that one.
    await watch(p, 1);
    await p.evaluate(() => { location.hash = ''; });
    await until('the home page', () => p.isVisible('#home'));
    await sleep(1500);
    assert(await p.isVisible('#home') && !await p.isVisible('#viewer'));
    await p.close();
  });
  await check('no encoder is opened once everyone has left', async () => {
    const p = await fresh('#view=desk');
    const from = share.log.length, left = () => share.log.slice(from).split(' left').length - 1;
    for (let i = 1; i <= 8; i++) {
      await until('the picture', () => p.evaluate(() => !document.getElementById('status').offsetParent));
      await sleep(200);
      await p.evaluate(() => { location.hash = ''; });
      await until('the end', () => left() >= i);
      await p.evaluate(() => { location.hash = '#view=desk'; });
    }
    await watch(p, 1);
    await p.close();
    // The browser here takes H.264 only, so nobody asked for this.
    assert(!/Hevc/.test(share.log.slice(from)), share.log.slice(from));
  });
  await check('no picture is sent to a tab that is hidden', async () => {
    const p = await fresh('#view=desk'), other = await fresh('#view=desk');
    const hide = (on) => p.evaluate((on) => { Object.defineProperty(document, 'hidden', { value: on, configurable: true }); document.dispatchEvent(new Event('visibilitychange')); }, on);
    await watch(p, 1); await watch(other, 1);
    await hide(true);
    await sleep(4000);
    const before = (await stats(p)).shown;
    await sleep(6000);
    const during = (await stats(p)).shown - before;
    assert(during <= 2, `${during} pictures while hidden`);
    assert((await stats(other)).fps > 100, 'the other one goes on');
    assert(await p.isVisible('#viewer') && !await p.isVisible('#still'), 'no trouble is reported');
    await other.close();
    // Nobody looks now. It comes back at once all the same.
    await sleep(1500);
    const t = Date.now();
    await hide(false);
    await until('the picture', async () => (await stats(p)).shown > before + during + 10, 5000);
    const back = Date.now() - t;
    await watch(p, 2);
    await p.close();
    assert(back < 1000, `${back} ms`);
    return `back after ${back} ms`;
  });
  await check('full screen: the handle brings the controls, and the top of the picture does not', async () => {
    const p = await fresh('#view=desk');
    await watch(p, 1);
    const on = () => p.evaluate(() => document.getElementById('bar').dataset.on === '1');
    await p.mouse.move(640, 5);
    await until('the bar', on, 2000);
    await p.click('#full');
    await until('full screen', () => p.evaluate(() => !!document.fullscreenElement), 5000);
    assert.match(await p.textContent('#full') + await p.getAttribute('#full', 'aria-label'), /Leave full screen/);
    await p.mouse.move(300, 400);
    await until('the bar goes', async () => !await on(), 8000);
    await p.mouse.move(300, 20, { steps: 4 });
    await sleep(700);
    assert(!await on(), 'something at the top of the picture can be reached');
    const b = await p.locator('#handle').boundingBox();
    await p.mouse.move(b.x + b.width / 2, b.y + b.height / 2, { steps: 3 });
    await until('the bar', on, 2000);
    await p.keyboard.press('Control+Alt+KeyF');
    await until('no full screen', () => p.evaluate(() => !document.fullscreenElement), 5000);
    await p.close();
  });
  await check('two viewers at once', async () => {
    const [a, b] = [await fresh('#view=desk'), await fresh('#view=desk')];
    const r = await Promise.all([watch(a, 4), watch(b, 4)]);
    await a.close(); await b.close();
    assert(r.every((s) => s.shown > 300 && s.lost < 5), r.map(line).join(' | '));
    return r.map((s) => `${s.fps.toFixed(0)} fps`).join(' and ');
  });
  const bad = async (loss, delay, mbps, f) => {
    const net = start('net', join(root, 'target/release/examples/lossy'), [`0.0.0.0:${BAD}`, `127.0.0.1:${PORT}`, loss, delay, mbps].map(String));
    await sleep(500);
    // Same key store as the main port needs its own pairing, because storage is per origin.
    const c = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 760 } });
    const l = await pair();
    await sleep(1300);
    const p = await fresh(l, c, BAD);
    try { return await f(p, net); } finally { await c.close(); net.kill(); await sleep(300); }
  };
  await check('a connection that goes silent is noticed, and comes back', () => bad(0, 5, 0, async (p, net) => {
    await watch(p, 1);
    net.kill('SIGSTOP');
    const t = Date.now();
    try {
      await until('it says that no picture comes', () => p.evaluate(() => /^No picture for \d+ s/.test(document.getElementById('still').checkVisibility() && document.getElementById('still').textContent)), 6000);
      await until('reconnecting', async () => await title(p) === 'Reconnecting to desk', 20000);
    } finally { net.kill('SIGCONT'); }
    const gone = (Date.now() - t) / 1000;
    await until('the picture is back', () => p.evaluate(() => document.getElementById('viewer').checkVisibility() && window.__stats?.fps > 60), 20000);
    return `noticed after ${gone.toFixed(1)} s`;
  }));
  await check('2% loss and 40 ms round trip', () => bad(2, 20, 0, async (p) => {
    await sleep(3000);
    const s = await watch(p, Math.max(seconds, 10));
    assert(s.fps > 117, line(s));
    assert(s.repaired > 50, line(s));
    return line(s);
  }));
  await check('a 5 Mbps link lowers quality, not frame rate', () => bad(0, 10, 5, async (p) => {
    await sleep(9000);
    const s = await watch(p, seconds);
    assert(s.fps > 115 && s.mbps < 5.5 && s.delay < 60, `${line(s)}, queue ${s.delay.toFixed(0)} ms`);
    return `${line(s)}, queue ${s.delay.toFixed(0)} ms`;
  }));
  await check('a download over a 12 Mbps link leaves the video its frame rate', async () => {
    await allowFiles();
    mkdirSync(folder, { recursive: true });
    const data = randomBytes(6e6);
    writeFileSync(join(folder, 'slow.bin'), data);
    return bad(0, 10, 12, async (p) => {
      await sleep(6000);
      await openFiles(p);
      await until('listed', () => p.locator('[aria-label="Download slow.bin"]').count());
      const got = p.waitForEvent('download', { timeout: 60000 }), t = Date.now(), a = await stats(p);
      await p.click('[aria-label="Download slow.bin"]');
      const delays = [];
      const timer = setInterval(async () => delays.push((await stats(p).catch(() => null))?.delay ?? 0), 250);
      const d = await got;
      clearInterval(timer);
      const secs = (Date.now() - t) / 1000, b = await stats(p);
      assert.equal(digest(readFileSync(await d.path())), digest(data));
      const fps = (b.shown - a.shown) / secs, worst = Math.max(...delays);
      assert(fps > 112 && worst < 90, `${fps.toFixed(1)} fps, queue up to ${worst.toFixed(0)} ms, ${secs.toFixed(0)} s, lost ${b.lost - a.lost}`);
      return `${(48 / secs).toFixed(1)} Mbps for the file, video at ${fps.toFixed(0)} fps and ${b.mbps.toFixed(1)} Mbps, queue up to ${worst.toFixed(0)} ms`;
    });
  });
  await check('an upload over a 12 Mbps link does not hold up the video or the controls', async () => {
    await allowFiles();
    const data = randomBytes(8e6);
    writeFileSync(join(dir, 'slow up.bin'), data);
    return bad(0, 10, 12, async (p) => {
      await sleep(6000);
      await openFiles(p);
      const t = Date.now(), a = await stats(p), rtts = [];
      const timer = setInterval(async () => rtts.push((await stats(p).catch(() => null))?.rtt ?? 0), 250);
      await p.setInputFiles('#pick', join(dir, 'slow up.bin'));
      await transfer(p, 'slow up.bin', 'Uploaded');
      clearInterval(timer);
      const secs = (Date.now() - t) / 1000, b = await stats(p), fps = (b.shown - a.shown) / secs, worst = Math.max(...rtts);
      assert.equal(digest(readFileSync(join(folder, 'slow up.bin'))), digest(data));
      const said = `${(64 / secs).toFixed(1)} Mbps for the file, video at ${fps.toFixed(0)} fps, round trip ${a.rtt.toFixed(0)} ms, up to ${worst.toFixed(0)} ms`;
      assert(fps > 112 && worst < 150, said);
      return said;
    });
  });
  await check('recording over 2% loss, and through a lost connection', async () => {
    await withSound();
    const r = await bad(2, 20, 0, async (p) => {
      await record(p);
      await until('recording', () => p.evaluate(() => /Recording 0:/.test(document.getElementById('rec-badge').textContent)), 5000);
      await sleep(8000);
      const got = p.waitForEvent('download', { timeout: 10000 });
      await p.click('#record');
      return inspect(await (await got).path());
    });
    const worst = Math.max(...r.off.map(Math.abs));
    const said = `${(r.times.length / r.secs).toFixed(0)} fps, longest freeze ${(r.gap * 1000).toFixed(0)} ms, sound off by at most ${worst.toFixed(0)} ms`;
    assert(worst < 40 && r.secs > 7 && r.gap < 1, said);
    // The machine goes away: what was recorded is kept, and recording goes on in a new file.
    const p = await fresh('#view=desk');
    await watch(p, 1);
    await record(p);
    await sleep(3000);
    const got = p.waitForEvent('download', { timeout: 20000 });
    share.kill('SIGKILL');
    await sleep(200);
    share = startShare();
    const first = inspect(await (await got).path());
    assert(first.secs > 2, `${first.secs} s`);
    await until('recording again', () => p.evaluate(() => /Recording 0:0[1-9]/.test(document.getElementById('rec-badge').textContent)), 20000);
    // Leaving ends it, and the home page has both.
    await p.mouse.move(640, 5);
    await p.click('#leave');
    await until('both on the home page', async () => await p.locator('#saved li').count() === 2);
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT.replace('.png', '-recs-home.png') });
    await p.close();
    // Closing the page in the middle leaves what was written, and it plays.
    const q = await fresh('#view=desk');
    await watch(q, 1);
    await record(q);
    await sleep(4000);
    await q.close();
    const h = await fresh('');
    await until('the third', async () => await h.locator('#saved li').count() === 3);
    const cut = h.waitForEvent('download');
    await h.click('#nav-recordings');
    await h.locator('#saved [aria-label^="Save"]').first().click();
    const rest = inspect(await (await cut).path(), true);
    assert(rest.times.at(-1) > 1.5, `${rest.times.at(-1)} s`);
    await h.close();
    return said;
  });
  await check('viewer reconnects after the relay restarts', async () => {
    const p = await fresh('#view=desk');
    await watch(p, 1);
    relay.kill('SIGTERM');
    await sleep(500);
    // With another certificate, which the page has to ask for again.
    relay = startRelay();
    await until('share back', () => share.log.split('sharing as desk').length > 2, 40000);
    await p.evaluate(() => { window.__stats = null; });
    const s = await watch(p, 2);
    assert.equal(s.via, 'QUIC');
    await p.close();
    return line(s);
  });
  await check('unpair cuts a viewer off', async () => {
    const p = await fresh('#view=desk');
    await watch(p, 1);
    const fps = run('deskstream', '--config', clientToml, 'viewers').trim().split('\n').map((l) => l.split('\t')[0]);
    for (const f of fps) run('deskstream', '--config', clientToml, 'unpair', f);
    await until('cut off', () => p.evaluate(() => document.getElementById('status-detail').textContent.includes('not paired')), 30000);
  });
  if (process.env.V || failed) console.log('--- share log\n' + share.log.slice(-1500) + '\n--- relay log\n' + relay.log.slice(-800));
} catch (e) { if (e !== 'done') { failed++; console.error(e); for (const k of kids) console.error('---', k.spawnfile.split('/').pop(), '\n' + k.log.slice(-1200)); } }
finally {
  await browser?.close();
  for (const k of kids) k.kill('SIGKILL');
  rmSync(dir, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
