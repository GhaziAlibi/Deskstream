// One computer online at two relays: seen at both, used through one at a time. Two relays, the
// client and a real Chrome, on one machine.
//   node tests/servers.mjs
import { execFileSync, spawn } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert';
import { createRequire } from 'node:module';

const { chromium } = createRequire(process.env.PLAYWRIGHT_DIR ?? import.meta.url)('playwright');
const root = new URL('..', import.meta.url).pathname;
const bin = (n) => join(root, 'target/release', n);
const dir = mkdtempSync(join(tmpdir(), 'deskstream-servers-'));
const PORT = +(process.env.PORT ?? 18643);
const clientToml = join(dir, 'desk/client.toml'), home = join(dir, 'home');
const env = { ...process.env, HOME: home, XDG_CONFIG_HOME: join(home, '.config') };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const kids = [];
function start(name, args) {
  const p = spawn(bin(name), args, { env });
  p.log = '';
  for (const s of [p.stdout, p.stderr]) s.on('data', (d) => { p.log += d; if (process.env.V) process.stderr.write(`[${name}] ${d}`); });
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
let failed = 0, browser;
async function check(name, f) {
  try { const r = await f(); console.log(`ok    ${name}${r ? `  (${r})` : ''}`); }
  catch (e) { failed++; console.log(`FAIL  ${name}\n      ${e.message}`); }
}
const deskstream = (...args) => execFileSync(bin('deskstream'), ['--config', clientToml, ...args], { encoding: 'utf8', env, stdio: ['ignore', 'pipe', 'pipe'] });

async function relay(n) {
  const port = PORT + n, toml = join(dir, `server${n}.toml`), url = `https://127.0.0.1:${port}`;
  writeFileSync(toml, `domain = "127.0.0.1"\nlisten = "[::]:${port}"\nself_signed = true\nstate_dir = "${dir}/state${n}"\n`);
  const run = () => start('deskstream-server', ['--config', toml, 'run']);
  const p = run(), key = (await until('relay', () => p.log.match(/server_key = "(.+)"/)))[1];
  return { p, run, key, url, port, admin: (...a) => execFileSync(bin('deskstream-server'), ['--config', toml, ...a], { encoding: 'utf8' }) };
}

try {
  mkdirSync(home);
  const [a, b] = [await relay(0), await relay(1)];
  const code = a.admin('enroll', 'laptop').match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
  deskstream('enroll', a.url, code, '--server-key', a.key);
  writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('files = false', 'files = true').replace('"primary"', '"test:640x360"').replace('"auto"', '"software"').replace('max_mbps = 40', 'max_mbps = 10').replace('audio = true', 'audio = false').replace('fps = 120', 'fps = 60'));

  let share, codeB;
  await check('joining a second server keeps the first, and the settings', async () => {
    b.admin('allow');
    codeB = deskstream('join', b.url).match(/type this code:\s+(\S+)/)[1];
    // From here on in the foreground, to see what it says.
    assert.equal(deskstream('share', 'stop'), 'Stopped.\n');
    share = start('deskstream', ['--config', clientToml, 'share']);
    await until('online at both', () => [a, b].every((s) => new RegExp(`sharing as \\S+ through ${s.url}`).test(share.log)));
    const text = readFileSync(clientToml, 'utf8');
    assert(text.includes('test:640x360') && text.includes('enabled = true') && text.includes('[[also]]'));
    const list = deskstream('list').trim().split('\n').map((l) => l.split('\t'));
    assert.deepEqual(list.map((l) => [l[0], l[1], l[3]]), [['1', a.url, 'online'], ['2', b.url, 'online']]);
    assert(readFileSync(join(dir, 'desk/device.key'), 'utf8') !== readFileSync(join(dir, `desk/servers/127.0.0.1_${b.port}/device.key`), 'utf8'));
  });
  await check('a second program does not share as well', () => {
    assert.throws(() => deskstream('share'), /already being shared/);
  });

  browser = await chromium.launch({ args: ['--enable-quic'], executablePath: process.env.CHROME_BIN });
  const person = () => browser.newContext({ ignoreHTTPSErrors: true });
  const visit = async (c, s, hash = '') => { const p = await c.newPage(); await p.goto(`${s.url}/${hash}`); return p; };
  const says = (p) => p.evaluate(() => (document.getElementById('status').hidden ? '' : document.getElementById('status').innerText));
  const plays = async (p) => {
    await p.evaluate(() => { window.__stats = null; });
    await until('video', () => p.evaluate(() => window.__stats?.shown > 30), 20000).catch(async (e) => { throw new Error(`${e.message}; page says: ${await says(p)}`); });
  };
  const busy = (p) => until('busy', async () => /is busy/.test(await says(p)));
  const state = (p) => p.evaluate(() => document.querySelector('.machine span')?.textContent);
  const type = async (p, code) => { if (await p.isHidden('#code')) await p.click('#add'); await p.fill('#code', code); await p.press('#code', 'Enter'); };
  const [me, you] = [await person(), await person()];
  let pa, pb;

  await check('one pairing command serves both servers', async () => {
    const p = start('deskstream', ['--config', clientToml, 'pair']);
    await until('links', () => (p.log.match(/#pair=/g) ?? []).length === 2);
    assert(p.log.includes(`${a.url}  or  ${b.url}`));
    const link = p.log.match(new RegExp(`${a.url}/(#pair=\\S+)`))[1];
    await sleep(1300); // the running share tells the relays once a second
    pa = await visit(me, a, link);
    await plays(pa);
  });
  await check('while it is used through one, the other says it is busy', async () => {
    pb = await visit(you, b);
    await type(pb, codeB);
    await busy(pb);
    if (process.env.SHOT) await pb.screenshot({ path: process.env.SHOT });
    const text = await says(pb);
    assert(/^\S+ is busy/.test(text) && text.includes('another server'), text);
    await plays(pa);
    return text.split('\n').filter(Boolean).slice(0, 2).join(' / ');
  });
  await check('the code was not used up, and works once the first has left', async () => {
    await pa.goto('about:blank');
    await until('left', () => /viewer \S+ left/.test(share.log));
    await pb.click('#retry');
    await plays(pb);
  });
  await check('now the first is busy, and both show it as online', async () => {
    pa = await visit(me, a);
    await until('online', async () => await state(pa) === 'Online');
    const other = await visit(you, b);
    await until('online', async () => await state(other) === 'Online');
    await other.close();
    await pa.click('.machine');
    await busy(pa);
    await plays(pb);
  });
  await check('two people through the same server still work', async () => {
    const p = await visit(you, b, '#view=' + (await pb.evaluate(() => location.hash.split('=')[1])));
    await plays(p);
    await plays(pb);
    await p.close();
  });
  await check('guests get in where the owner is, and not elsewhere', async () => {
    await pb.mouse.move(640, 5);
    await pb.click('#tab-share');
    await pb.click('#share');
    const link = await until('invite', () => pb.inputValue('#link'));
    assert(link.startsWith(b.url), link.split('#')[0]);
    const byCommand = deskstream('invite');
    assert(byCommand.startsWith(b.url), byCommand.split('#')[0]);
    const g = await visit(await person(), b, link.slice(b.url.length + 1));
    await plays(g);
    const lost = await visit(await person(), a, link.slice(b.url.length + 1));
    await until('refused', async () => /not paired|expired|Cannot show/.test(await says(lost)));
    await g.close();
    await lost.close();
  });
  await check('losing the server not in use disturbs nobody', async () => {
    a.p.kill('SIGKILL');
    await until('noticed', () => share.log.includes(`${a.url}: `), 25000);
    await plays(pb);
    a.p = a.run();
    await until('back online', () => share.log.split(`through ${a.url}`).length > 2, 30000);
    await plays(pb);
  });
  await check('files stay closed to the server that is refused', async () => {
    const said = await pa.evaluate(async () => {
      const { identity, machines } = await import('./keys.js');
      const [m] = await machines(), w = new Worker('worker.js', { type: 'module' });
      const cfg = await (await fetch('config.json')).json();
      const got = new Promise((ok) => { w.onmessage = ({ data }) => ok(data); });
      w.postMessage({ t: 'files', op: 'open', machine: { origin: location.origin, certHash: cfg.certHash, identity: await identity(), ...m } });
      w.postMessage({ t: 'files', op: 'list' });
      return got;
    });
    assert(said.op === 'problem' && said.text.includes('another server'), JSON.stringify(said));
  });
  await check('when the server in use is lost, the other takes over', async () => {
    b.p.kill('SIGKILL');
    await until('noticed', () => share.log.includes(`${b.url}: `), 25000);
    await pa.click('#retry');
    await plays(pa);
  });
  await check('leaving the first server keeps the second', async () => {
    share.kill('SIGTERM');
    await until('stopped', () => share.exitCode !== null || share.signalCode);
    for (const none of ['0', '3', 'https://other.example']) assert.throws(() => deskstream('leave', none), /is not in `deskstream list`/);
    cpSync(join(dir, 'desk'), join(dir, 'before'), { recursive: true });
    assert.equal(deskstream('leave', '1'), `Left ${a.url}.\n`);
    assert.match(deskstream('list'), new RegExp(`^1\t${b.url}\t\\S+\tnot sharing\n$`));
    // The same by its address.
    rmSync(join(dir, 'desk'), { recursive: true });
    cpSync(join(dir, 'before'), join(dir, 'desk'), { recursive: true });
    assert.equal(deskstream('leave', a.url), `Left ${a.url}.\n`);
    b.p = b.run();
    await until('relay', () => b.p.log.includes('server_key'));
    // The only one can be left too, while it is in use. Joining again needs no code.
    deskstream('share', 'start');
    assert.match(deskstream('leave', b.url), /^Left .+\n.+on no server now/);
    assert.throws(() => deskstream('list'), /deskstream join SERVER/);
    assert.match(deskstream('join', b.url), /Joined as/);
    assert(readFileSync(clientToml, 'utf8').includes('test:640x360'));
    assert.equal(deskstream('share', 'stop'), 'Stopped.\n');
    share = start('deskstream', ['--config', clientToml, 'share']);
    await until('online', () => share.log.includes(`through ${b.url}`));
    assert(!share.log.includes(a.url));
    // The browser finds the same machine, with the same key.
    const p = await visit(you, b);
    await until('online', async () => await state(p) === 'Online');
    await p.click('.machine');
    await plays(p);
  });
  if (process.env.V || failed) console.log('--- share log\n' + share.log.slice(-2500));
} catch (e) { failed++; console.error(e); for (const k of kids) console.error('---', k.spawnfile.split('/').pop(), '\n' + k.log.slice(-1200)); }
finally {
  await browser?.close();
  for (const k of kids) k.kill('SIGKILL');
  rmSync(dir, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
