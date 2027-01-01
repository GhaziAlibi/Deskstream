// `join`, `share start` and `share stop`, which ask nothing: sharing runs in the background, starts at
// login if that is wanted and replaces itself, and a browser that has logged in to the page opens the machine without
// pairing.
//   node tests/start.mjs
import { execFileSync, spawn } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert';
import { createRequire } from 'node:module';

const { chromium } = createRequire(process.env.PLAYWRIGHT_DIR ?? import.meta.url)('playwright');
const root = new URL('..', import.meta.url).pathname;
const dir = mkdtempSync(join(tmpdir(), 'deskstream-start-'));
const bin = (n) => (n === 'deskstream' ? join(dir, 'bin', n) : join(root, 'target/release', n));
const PORT = +(process.env.PORT ?? 19343), URL_ = `https://127.0.0.1:${PORT}`;
const USER = 'me', PASSWORD = 'correct horse', PIN = '246810';
const relayToml = join(dir, 'server.toml'), home = join(dir, 'home'), desk = join(home, '.config/deskstream'), clientToml = join(desk, 'client.toml');
const unit = join(home, '.config/systemd/user/deskstream.service');
// Nothing here may reach the real desktop, its permission dialog or its systemd.
process.env.HOME = home;
process.env.XDG_CONFIG_HOME = join(home, '.config');
process.env.PATH = `${join(dir, 'fake')}:${process.env.PATH}`;
process.env.DBUS_SESSION_BUS_ADDRESS = 'disabled:';
for (const k of ['XDG_RUNTIME_DIR', 'WAYLAND_DISPLAY', 'DISPLAY']) delete process.env[k];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const kids = [];
function start(name, args, env = {}) {
  const p = spawn(bin(name), args, { env: { ...process.env, ...env } });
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
const server = (args, input) => execFileSync(bin('deskstream-server'), ['--config', relayToml, ...args], { encoding: 'utf8', input, stdio: ['pipe', 'pipe', 'pipe'] });
const client = (args, input) => execFileSync(bin('deskstream'), args, { encoding: 'utf8', input, stdio: ['pipe', 'pipe', 'pipe'] });


const install = () => { copyFileSync(join(root, 'target/release/deskstream'), join(dir, 'bin/new')); renameSync(join(dir, 'bin/new'), bin('deskstream')); };
const pid = () => readFileSync(join(dir, 'pid'), 'utf8').trim();
const runs = (p) => { try { process.kill(+p, 0); return true; } catch { return false; } };
/** What the copy in the background said, all of them together. */
const said = () => readFileSync(join(dir, 'service.log'), 'utf8');
const edit = (...pairs) => writeFileSync(clientToml, pairs.reduce((t, [a, b]) => { assert(t.includes(a), a); return t.replace(a, b); }, readFileSync(clientToml, 'utf8')));

const SYSTEMCTL = `#!/bin/sh
shift
echo "$@" >> "${dir}/systemctl.log"
on="${dir}/enabled"; pid="${dir}/pid"; unit="${unit}"
stop() { [ -f "$pid" ] && kill "$(cat "$pid")" 2>/dev/null; rm -f "$pid"; }
case "$1" in
  show-environment|daemon-reload) ;;
  is-enabled) [ -f "$on" ] ;;
  is-active) [ -f "$pid" ] && echo active ;;
  cat) [ -f "$unit" ] ;;
  enable) touch "$on" ;;
  disable) rm -f "$on"; [ "$2" = --now ] && stop; true ;;
  stop) stop ;;
  restart) stop; run=$(sed -n 's/^ExecStart=//p' "$unit"); eval "setsid $run >> ${dir}/service.log 2>&1 < /dev/null &"; echo $! > "$pid" ;;
  *) exit 1 ;;
esac
`;

try {
  for (const d of ['bin', 'fake', 'home']) mkdirSync(join(dir, d));
  writeFileSync(join(dir, 'fake/systemctl'), SYSTEMCTL);
  chmodSync(join(dir, 'fake/systemctl'), 0o755);
  install();
  const base = `domain = "127.0.0.1"\nlisten = "[::]:${PORT}"\nself_signed = true\nstate_dir = "${dir}/state"\n`;
  const login = client(['password', USER], `${PASSWORD}\n`);
  await check('a server lets everybody in who logs in only if it has a login', () => {
    writeFileSync(relayToml, `${base}login_opens = true\n`);
    assert.throws(() => server(['devices']), /needs a \[login\]/);
  });
  writeFileSync(relayToml, `${base}login_opens = true\n${login}`);
  let relay = start('deskstream-server', ['--config', relayToml, 'run']);
  await until('relay', () => relay.log.includes('server_key'));
  assert(relay.log.includes('open every computer that agrees'));

  let name;
  await check('join is all it takes, and a screen that cannot be shared is named as the problem', () => {
    server(['allow']);
    assert.throws(() => client(['share', 'start']), /deskstream join SERVER/);
    // There is no desktop here.
    assert.throws(() => client(['join', URL_]), /sharing ended again: no D-Bus session/);
    const text = readFileSync(clientToml, 'utf8');
    assert(/^login_opens = true$/m.test(text) && /enabled = true/.test(text), text);
    name = readFileSync(join(desk, 'name'), 'utf8');
    edit(['files = false', 'files = true'], ['"primary"', '"test:640x360"'], ['"auto"', '"software"'], ['max_mbps = 40', 'max_mbps = 10'], ['audio = true', 'audio = false'], ['fps = 120', 'fps = 60']);
    const out = client(['join', URL_]);
    assert(out.includes(`Open ${URL_} and log in`) && !/code|pair|\?/.test(out), out);
    return out.split('\n')[0];
  });
  await check('settings and the status by command, as the window uses them', async () => {
    const json = (...args) => client(['--json', ...args]).trim().split('\n').map((l) => JSON.parse(l));
    const status = () => json('status')[0].status;
    const online = () => until('online', () => status().places[0].state && 'Ok' in status().places[0].state);
    await online();
    assert(status().shared && status().share.fps === 60 && status().places[0].login_opens, JSON.stringify(status()));
    assert(client(['status']).startsWith('Shared, nobody is watching\n'));
    let was = pid();
    assert.deepEqual(json('set', 'fps=50', 'resolution=720p'), ['done']);
    assert(status().share.fps === 50 && status().share.resolution === '720p' && pid() !== was, 'it shares again with them');
    assert(client(['set']).includes('fps = 50\n'));
    client(['set', 'fps=60', 'resolution=native']);
    assert.throws(() => client(['set', 'speed=1']), /there is no setting speed/);
    client(['login-opens', 'off']);
    assert.equal(status().places[0].login_opens, false);
    client(['login-opens', 'on', URL_]);
    assert.equal(status().places[0].login_opens, true);
    // What is not allowed stops, and asking for it allows it again.
    client(['set', 'enabled=false']);
    assert(!status().shared && !status().share.enabled);
    client(['share', 'start']);
    assert(status().shared && status().share.enabled);

    const f = start('deskstream', ['--json', 'status', '--follow']);
    const heard = () => f.log.trim().split('\n').filter(Boolean).map((l) => JSON.parse(l));
    await until('the first', () => heard().length);
    client(['share', 'stop']);
    await until('the change', () => heard().some((s) => s.status && !s.status.shared));
    f.stdin.end();
    await until('the end', () => f.exitCode === 0);
    client(['share', 'start']);
    await online();
    // Measuring needs the encoder for itself.
    was = pid();
    const out = client(['bench', '1', '--pause']);
    assert(out.startsWith('Sharing pauses') && out.includes('frames sent') && out.trimEnd().endsWith('Sharing again.'), out);
    assert(status().shared && pid() !== was);
    const b = start('deskstream', ['bench', '30', '--pause']);
    await until('it measures', () => b.log.includes('Move something'));
    b.kill('SIGINT');
    await until('the end', () => b.exitCode !== null);
    assert(b.exitCode === 1 && status().shared, b.log);
    await online();
  });
  await check('it starts at every login only if that is wanted', () => {
    const enabled = () => existsSync(join(dir, 'enabled'));
    assert(readFileSync(unit, 'utf8').includes(`ExecStart="${bin('deskstream')}" share`) && !enabled());
    const now = pid();
    client(['set', 'on_start=true']);
    assert(enabled() && pid() === now, 'nobody who watches is cut off for that');
    assert.equal(client(['share', 'stop']), 'Stopped.\n');
    assert(enabled() && client(['share', 'stop']).includes('not being shared'), 'the next login shares again');
    client(['set', 'enabled=false']);
    assert(!enabled(), 'what is not allowed does not start');
    client(['share', 'start']);
    assert(enabled());
    client(['set', 'on_start=false']);
    assert(!enabled() && runs(pid()), 'it goes on for now');
  });

  browser = await chromium.launch({ args: ['--enable-quic'], executablePath: process.env.CHROME_BIN });
  const person = () => browser.newContext({ ignoreHTTPSErrors: true });
  const visit = async (c, hash = '') => { const p = await c.newPage(); await p.goto(`${URL_}/${hash}`); return p; };
  const says = async (p) => (await p.evaluate(() => [...document.querySelectorAll('main:not([hidden])')].map((m) => m.innerText).join(' / '))).replace(/\s+/g, ' ');
  const shows = (p, id, words = '') => until(`${id} with "${words}"`, () => p.evaluate(([i, w]) => { const e = document.getElementById(i); return !e.hidden && e.innerText.includes(w); }, [id, words])).catch(async (e) => { throw new Error(`${e.message}; page says: ${await says(p)}`); });
  const plays = async (p) => {
    await p.evaluate(() => { window.__stats = null; });
    await until('video', () => p.evaluate(() => window.__stats?.shown > 30), 20000).catch(async (e) => { throw new Error(`${e.message}; page says: ${await says(p)}`); });
  };
  const enter = async (p) => { await shows(p, 'login'); await p.fill('#user', USER); await p.fill('#password', PASSWORD); await p.click('#login-send'); };
  const pinned = async (p, pin) => { await shows(p, 'unlock', 'PIN'); await p.fill('#pin', pin); await p.click('#pin-send'); };
  /** What the relay answers to a browser that has a key but skips the page's own rules. */
  const role = (p, role, extra = {}) => p.evaluate(async ([role, extra]) => {
    const { b64, publicKey, sign, text, concat, unb64, untext } = await import('./wire.js');
    const { identity } = await import('./keys.js');
    const ws = new WebSocket(`${location.origin.replace('https', 'wss')}/ws`);
    ws.binaryType = 'arraybuffer';
    let buf = new Uint8Array(0), wake;
    ws.onmessage = ({ data }) => { const b = new Uint8Array(data); if (b[0] === 0) { buf = concat(buf, b.subarray(1)); wake?.(); } };
    const read = async () => {
      for (;;) {
        const n = buf.length >= 4 ? new DataView(buf.buffer, buf.byteOffset).getUint32(0) : Infinity;
        if (buf.length >= 4 + n) { const m = JSON.parse(untext(buf.slice(4, 4 + n))); buf = buf.slice(4 + n); return m; }
        await new Promise((ok) => { wake = ok; });
      }
    };
    const { nonce, domain } = await read(), id = await identity();
    const sig = await sign(id, 'ds/relay/v1', concat(text(`${domain}\0${role}\0`), unb64(nonce)));
    const m = text(JSON.stringify({ role, key: b64(await publicKey(id)), sig: b64(sig), ...extra })), head = new Uint8Array(5);
    new DataView(head.buffer).setUint32(1, m.length);
    ws.send(concat(head, m));
    const r = await read();
    ws.close();
    return r;
  }, [role, extra]);


  const me = await person();
  await check('a browser that logs in finds and opens it', async () => {
    const p = await visit(me);
    await enter(p);
    await shows(p, 'home', name);
    await until('online', () => p.evaluate(() => document.querySelector('.machine span').textContent === 'Online'));
    assert(await p.isHidden('#pair') && await p.isHidden('.machine + button'));
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT });
    await p.click('.machine');
    await plays(p);
    assert(await p.evaluate(() => !document.getElementById('tab-share').hidden), 'as an owner, not as a guest');
    await p.close();
    assert(!existsSync(join(desk, 'viewers.json')) && !said().includes('paired with'));
  });
  await check('files come along, and a link to the machine works after the login', async () => {
    const c = await person(), p = await visit(c, `#view=${name}`);
    await enter(p);
    await plays(p);
    const got = await p.evaluate(async () => {
      const { identity, machines } = await import('./keys.js');
      const [m] = await machines(), w = new Worker('worker.js', { type: 'module' });
      const cfg = await (await fetch('config.json')).json();
      const got = new Promise((ok) => { w.onmessage = ({ data }) => ok(data); });
      w.postMessage({ t: 'files', op: 'open', machine: { origin: location.origin, certHash: cfg.certHash, ticket: cfg.ticket, identity: await identity(), ...m } });
      w.postMessage({ t: 'files', op: 'list' });
      return got;
    });
    assert.equal(got.op, 'list', JSON.stringify(got));
    await c.close();
  });
  await check('without the login, nothing opens', async () => {
    const c = await person(), p = await visit(c);
    await shows(p, 'login');
    for (const [r, extra] of [['list'], ['viewer', { host: name }], ['test']]) {
      const got = await role(p, r, extra);
      assert(!got.ok && got.login && !got.hosts, `${r}: ${JSON.stringify(got)}`);
    }
    await c.close();
  });

  await check('started again, it goes on and says how things are', () => {
    const before = pid();
    for (const args of [['share', 'start'], []]) {
      const out = client(args);
      assert(out.includes(`${name} is online at ${URL_}`) && !/pair|\?/.test(out), out);
    }
    assert(pid() === before && runs(before));
  });
  await check('it takes over when the config has changed, and after an update', async () => {
    for (const change of [() => edit(['fps = 60', 'fps = 50']), install]) {
      const before = pid();
      change();
      assert(client(['share', 'start']).includes('is online'));
      assert(pid() !== before && !runs(before));
    }
    const p = await visit(me, `#view=${name}`);
    await plays(p);
    await p.close();
  });

  await check('wrong PINs count for all browsers together that only logged in', async () => {
    client(['pin'], `${PIN}\n`);
    const [a, b] = [await person(), await person()], [p, q] = [await visit(a, `#view=${name}`), await visit(b, `#view=${name}`)];
    await enter(p);
    for (let i = 0; i < 9; i++) {
      await pinned(p, `wrong ${i}`);
      await shows(p, 'unlock', i < 8 ? `After ${9 - i} more` : 'After one more');
    }
    await enter(q);
    await pinned(q, 'wrong');
    await shows(q, 'status', 'deskstream pin');
    const r = await visit(await person(), `#view=${name}`);
    await enter(r);
    await shows(r, 'status', 'deskstream pin');
    client(['pin'], `${PIN}\n`);
    await r.reload();
    await r.click('.machine');
    await pinned(r, PIN);
    await plays(r);
    client(['pin', '--remove']);
    for (const x of [p, q, r]) await x.context().close();
  });

  await check('a machine that does not agree stays closed, even if the server says otherwise', async () => {
    edit(['login_opens = true', 'login_opens = false']);
    const before = said().length;
    client(['share', 'start']);
    const p = await visit(await person());
    await enter(p);
    await shows(p, 'home', 'No computers yet');
    assert(!(await role(p, 'list', { login: await p.evaluate(async () => (await (await fetch('config.json')).json()).ticket) })).hosts);
    const file = join(dir, 'state/devices.json'), all = JSON.parse(readFileSync(file, 'utf8'));
    all[name].login_opens = true;
    writeFileSync(file, JSON.stringify(all));
    await p.reload();
    await shows(p, 'home', name);
    await p.click('.machine');
    await until('refused', () => /not trusted by this machine/.test(said()));
    await shows(p, 'status', 'Try again');
    assert(!/is watching/.test(said().slice(before)));
    await p.context().close();
  });

  await check('a machine from before keeps to pairing until it joins again', async () => {
    edit(['login_opens = false\n', '']);
    client(['share', 'start']);
    assert(said().includes(`to change that: deskstream join ${URL_}`));
    assert(!/^login_opens/m.test(readFileSync(clientToml, 'utf8')));
    client(['join', URL_]);
    const p = await visit(me, `#view=${name}`);
    await plays(p);
    await p.close();
  });
  await check('stop ends it, also at the next login', async () => {
    const before = pid();
    assert.equal(client(['share', 'stop']), 'Stopped.\n');
    assert(!existsSync(join(dir, 'enabled')) && !runs(before));
    const p = await visit(me);
    await until('offline', () => p.evaluate(() => document.querySelector('.machine span')?.textContent === 'Offline'));
    await p.close();
    for (const args of [['share', 'stop'], []]) assert(client(args).includes('not being shared'));
  });
  await check('another machine under a known name is not taken for the same', async () => {
    const code = server(['enroll', name]).match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
    const out = client(['--config', join(dir, 'other/client.toml'), 'enroll', URL_, code, '--server-key', relay.log.match(/server_key = "(.+)"/)[1]]);
    assert(out.includes('Every browser that logs in'), out);
    writeFileSync(join(dir, 'other/client.toml'), readFileSync(join(dir, 'other/client.toml'), 'utf8').replace('enabled = false', 'enabled = true').replace('"primary"', '"test:640x360"').replace('"auto"', '"software"').replace('audio = true', 'audio = false'));
    // Without a service for it, as it has a config file of its own.
    const calls = readFileSync(join(dir, 'systemctl.log'), 'utf8');
    client(['--config', join(dir, 'other/client.toml'), 'share', 'start']);
    assert.equal(readFileSync(join(dir, 'systemctl.log'), 'utf8'), calls);
    const p = await visit(me);
    await shows(p, 'home', 'Is another computer now');
    await p.click('.machine + button');
    await p.click('.machine + button');
    await until('online', () => p.evaluate(() => document.querySelector('.machine span')?.textContent === 'Online'));
    await p.click('.machine');
    await plays(p);
    await p.close();
    assert.equal(client(['--config', join(dir, 'other/client.toml'), 'share', 'stop']), 'Stopped.\n');
  });
  await check('a new machine joins with a code from the page, at any time and with nobody at the server', async () => {
    writeFileSync(join(dir, 'state/join-until'), '1');
    writeFileSync(join(dir, 'fake/xdg-open'), `#!/bin/sh\necho "$1" > "${dir}/opened"\n`);
    chmodSync(join(dir, 'fake/xdg-open'), 0o755);
    const toml = join(dir, 'third/client.toml');
    const p = start('deskstream', ['--config', toml, 'join', URL_], { DISPLAY: ':99' });
    const url = await until('the browser', () => existsSync(join(dir, 'opened')) && readFileSync(join(dir, 'opened'), 'utf8').trim());
    assert.equal(url, `${URL_}/?join`);
    assert(p.log.includes(url), p.log);
    p.stdin.write('AAAA-AAAA-AAAA\n');
    await until('refused', () => p.log.includes('wrong or was already used'));

    const c = await person(), page = await c.newPage();
    await page.goto(url);
    await shows(page, 'login');
    assert((await role(page, 'code')).login, 'no code without the login');
    await enter(page);
    await shows(page, 'status', 'Add your computer');
    if (process.env.SHOT_JOIN) await page.screenshot({ path: process.env.SHOT_JOIN });
    const code = await page.innerText('#join-code');
    assert(/^[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}$/.test(code), code);
    p.stdin.write(`${code.toLowerCase()}\n`);
    // There is no desktop here, so sharing ends at once. Joining came before that.
    await until('joined', () => existsSync(toml) && existsSync(join(dir, 'third/name')));
    await until('the end', () => p.exitCode !== null);
    assert(Object.keys(JSON.parse(readFileSync(join(dir, 'state/devices.json'), 'utf8'))).includes(readFileSync(join(dir, 'third/name'), 'utf8').trim()));

    await page.click('#back');
    await shows(page, 'home');
    assert(!page.url().includes('join'), page.url());
    // The same as the window does it.
    const w = start('deskstream', ['--config', join(dir, 'fifth/client.toml'), '--json', 'join', URL_]);
    const said = () => w.log.split('\n').flatMap((l) => { try { return [JSON.parse(l)]; } catch { return []; } });
    const asked = (n) => until('a question', () => said().filter((s) => s.ask).length === n);
    await asked(1);
    assert(said()[0].ask.page === url && said()[0].ask.wrong === null, w.log);
    w.stdin.write(`${code}\n`);
    await asked(2);
    assert(said()[1].ask.wrong.includes('wrong or was already used'), w.log);
    w.stdin.end();
    await until('the end', () => w.exitCode !== null);
    assert(w.exitCode === 1 && said().at(-1).error.startsWith('no code was given') && !existsSync(join(dir, 'fifth/client.toml')), w.log);

    const q = start('deskstream', ['--config', join(dir, 'fourth/client.toml'), 'join', URL_]);
    q.stdin.end(`${code}\n`);
    await until('the end', () => q.exitCode !== null);
    assert(q.exitCode !== 0 && q.log.includes('wrong or was already used') && !existsSync(join(dir, 'fourth/client.toml')), q.log);
    await c.close();
  });
  if (process.env.V || failed) console.log('--- share log\n' + said().slice(-1500) + '\n--- relay log\n' + relay.log.slice(-800) + '\n--- systemctl\n' + (existsSync(join(dir, 'systemctl.log')) ? readFileSync(join(dir, 'systemctl.log'), 'utf8') : ''));
} catch (e) { failed++; console.error(e); for (const k of kids) console.error('---', k.spawnfile.split('/').pop(), '\n' + k.log.slice(-1200)); }
finally {
  await browser?.close();
  if (existsSync(join(dir, 'pid'))) try { process.kill(+pid(), 'SIGKILL'); } catch {}
  try { client(['--config', join(dir, 'other/client.toml'), 'share', 'stop']); } catch {}
  for (const k of kids) k.kill('SIGKILL');
  rmSync(dir, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
