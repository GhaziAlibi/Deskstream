// Plain `deskstream` and nothing else: it joins, shares, starts at login and replaces itself, and a
// browser that has logged in to the page opens the machine without pairing.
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


const gone = (p) => until('the other one to end', () => p.exitCode !== null || p.signalCode);
const install = () => { copyFileSync(join(root, 'target/release/deskstream'), join(dir, 'bin/new')); renameSync(join(dir, 'bin/new'), bin('deskstream')); };
/** Runs it in a terminal of its own, and types an answer whenever it asks. */
async function typed(args, answers) {
  const p = spawn('script', ['-qec', [bin('deskstream'), ...args].join(' '), '/dev/null'], { env: process.env });
  p.log = '';
  p.stdout.on('data', (d) => { p.log += d; });
  kids.push(p);
  for (const [question, answer] of answers) {
    await until(question, () => p.log.includes(question)).catch((e) => { throw new Error(`${e.message}; it said: ${p.log}`); });
    p.stdin.write(`${answer}\n`);
  }
  return p;
}

const SYSTEMCTL = `#!/bin/sh
shift
echo "$@" >> "${dir}/systemctl.log"
on="${dir}/enabled"; pid="${dir}/pid"; unit="${unit}"
stop() { [ -f "$pid" ] && kill "$(cat "$pid")" 2>/dev/null; rm -f "$pid"; }
case "$1" in
  show-environment|daemon-reload) ;;
  is-enabled) [ -f "$on" ] ;;
  is-active) [ -f "$pid" ] ;;
  cat) [ -f "$unit" ] ;;
  enable) touch "$on" ;;
  disable) rm -f "$on"; stop ;;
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

  let share, name;
  await check('the first time it asks for the server, and joins it', async () => {
    server(['allow']);
    const p = start('deskstream', []);
    p.stdin.write(`${URL_}\n`);
    await until('joined', () => p.log.includes('Press Ctrl+C')).catch((e) => { throw new Error(`${e.message}; it said: ${p.log}`); });
    assert(p.log.startsWith('Which server') && /open https:\S+ and log in/.test(p.log) && !p.log.includes('code'), p.log);
    p.kill();
    await gone(p);
    const text = readFileSync(clientToml, 'utf8');
    assert(/^login_opens = true$/m.test(text) && /enabled = true/.test(text), text);
    name = readFileSync(join(desk, 'name'), 'utf8');
    writeFileSync(clientToml, text.replace('files = false', 'files = true').replace('"primary"', '"test:640x360"').replace('"auto"', '"software"').replace('max_mbps = 40', 'max_mbps = 10').replace('audio = true', 'audio = false').replace('fps = 120', 'fps = 60'));
    return name;
  });
  const online = (p) => until('online', () => p.log.includes(`sharing as ${name}`)).catch((e) => { throw new Error(`${e.message}; it said: ${p.log}`); });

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
  await check('it shares without another word, and a browser that logs in finds and opens it', async () => {
    share = start('deskstream', []);
    await online(share);
    const p = await visit(me);
    await enter(p);
    await shows(p, 'home', name);
    await until('online', () => p.evaluate(() => document.querySelector('.machine span').textContent === 'online'));
    assert(await p.isHidden('#pair') && await p.isHidden('.machine + button'));
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT });
    await p.click('.machine');
    await plays(p);
    assert(await p.evaluate(() => !document.getElementById('tab-share').hidden), 'as an owner, not as a guest');
    await p.close();
    assert(!existsSync(join(desk, 'viewers.json')) && !share.log.includes('paired with'));
  });
  await check('files come along, and a link to the machine works after the login', async () => {
    const c = await person(), p = await visit(c, `#view=${name}`);
    await enter(p);
    await plays(p);
    const said = await p.evaluate(async () => {
      const { identity, machines } = await import('./keys.js');
      const [m] = await machines(), w = new Worker('worker.js', { type: 'module' });
      const cfg = await (await fetch('config.json')).json();
      const got = new Promise((ok) => { w.onmessage = ({ data }) => ok(data); });
      w.postMessage({ t: 'files', op: 'open', machine: { origin: location.origin, certHash: cfg.certHash, ticket: cfg.ticket, identity: await identity(), ...m } });
      w.postMessage({ t: 'files', op: 'list' });
      return got;
    });
    assert.equal(said.op, 'list', JSON.stringify(said));
    await c.close();
  });
  await check('without the login, nothing opens', async () => {
    const c = await person(), p = await visit(c);
    await shows(p, 'login');
    for (const [r, extra] of [['list'], ['viewer', { host: name }], ['test']]) {
      const said = await role(p, r, extra);
      assert(!said.ok && said.login && !said.hosts, `${r}: ${JSON.stringify(said)}`);
    }
    await c.close();
  });

  await check('run again, it says how things are', () => {
    const said = client([]);
    assert(said.includes(`${name} is online at ${URL_}`) && !said.includes('pair'), said);
    assert.equal(share.exitCode, null);
  });
  await check('it takes over when the config has changed, and after an update', async () => {
    for (const change of [() => writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('fps = 60', 'fps = 50')), install]) {
      const old = share;
      change();
      share = start('deskstream', []);
      await online(share);
      await gone(old);
      assert.equal(old.exitCode, 0);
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
    writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('login_opens = true', 'login_opens = false'));
    const old = share;
    share = start('deskstream', []);
    await online(share);
    await gone(old);
    const p = await visit(await person());
    await enter(p);
    await shows(p, 'home', 'None yet');
    assert(!(await role(p, 'list', { login: await p.evaluate(async () => (await (await fetch('config.json')).json()).ticket) })).hosts);
    const file = join(dir, 'state/devices.json'), all = JSON.parse(readFileSync(file, 'utf8'));
    all[name].login_opens = true;
    writeFileSync(file, JSON.stringify(all));
    await p.reload();
    await shows(p, 'home', name);
    await p.click('.machine');
    await until('refused', () => /not trusted by this machine/.test(share.log));
    await shows(p, 'status', 'Try again');
    assert(!/is watching/.test(share.log));
    await p.context().close();
  });

  await check('a machine from before is asked once, and can start at every login', async () => {
    share.kill();
    await gone(share);
    writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('login_opens = false\n', ''));
    const p = await typed([], [['[y/n]', ''], ['Allow that? [y/n] \r\nAllow that?', 'y'], ['after every login?', '']]);
    await gone(p);
    assert(p.log.includes(`${name} is online at ${URL_}`) && p.log.includes('keeps running'), p.log);
    assert(readFileSync(unit, 'utf8').includes(`ExecStart="${bin('deskstream')}" share`) && existsSync(join(dir, 'enabled')));
    const q = await visit(me, `#view=${name}`);
    await plays(q);
    await q.close();
    const again = await typed([], []);
    await gone(again);
    assert(!again.log.includes('?') && again.log.includes('is online'), again.log);
  });
  await check('an update restarts it in the background', async () => {
    const before = readFileSync(join(dir, 'pid'), 'utf8');
    install();
    const said = client([]);
    assert(said.includes('is online') && readFileSync(join(dir, 'pid'), 'utf8') !== before, said);
  });
  await check('stop ends it, also at the next login', async () => {
    assert(client(['stop']).includes('does not start at login'));
    assert(!existsSync(join(dir, 'enabled')));
    const p = await visit(me);
    await until('offline', () => p.evaluate(() => document.querySelector('.machine span')?.textContent === 'offline'));
    await p.close();
    assert(client(['stop']).includes('not being shared'));
  });
  await check('another machine under a known name is not taken for the same', async () => {
    const code = server(['enroll', name]).match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
    const said = client(['--config', join(dir, 'other/client.toml'), 'enroll', URL_, code, '--server-key', relay.log.match(/server_key = "(.+)"/)[1]]);
    assert(said.includes('Every browser that logs in'), said);
    writeFileSync(join(dir, 'other/client.toml'), readFileSync(join(dir, 'other/client.toml'), 'utf8').replace('enabled = false', 'enabled = true').replace('"primary"', '"test:640x360"').replace('"auto"', '"software"').replace('audio = true', 'audio = false'));
    share = start('deskstream', ['--config', join(dir, 'other/client.toml')]);
    await online(share);
    const p = await visit(me);
    await shows(p, 'home', 'is another machine now');
    await p.click('.machine + button');
    await p.click('.machine + button');
    await until('online', () => p.evaluate(() => document.querySelector('.machine span')?.textContent === 'online'));
    await p.click('.machine');
    await plays(p);
    await p.close();
  });
  if (process.env.V || failed) console.log('--- share log\n' + share.log.slice(-1500) + '\n--- relay log\n' + relay.log.slice(-800) + '\n--- systemctl\n' + (existsSync(join(dir, 'systemctl.log')) ? readFileSync(join(dir, 'systemctl.log'), 'utf8') : ''));
} catch (e) { failed++; console.error(e); for (const k of kids) console.error('---', k.spawnfile.split('/').pop(), '\n' + k.log.slice(-1200)); }
finally {
  await browser?.close();
  if (existsSync(join(dir, 'pid'))) try { process.kill(+readFileSync(join(dir, 'pid'), 'utf8'), 'SIGKILL'); } catch {}
  for (const k of kids) k.kill('SIGKILL');
  rmSync(dir, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
