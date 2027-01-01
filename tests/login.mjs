// The login of the page: user and password from server.toml, links that go around it, and the same
// behind a proxy that has a login of its own, as Cloudflare Access does.
//   node tests/login.mjs
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, request } from 'node:https';
import { connect as tls } from 'node:tls';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert';
import { createRequire } from 'node:module';

const { chromium } = createRequire(process.env.PLAYWRIGHT_DIR ?? import.meta.url)('playwright');
const root = new URL('..', import.meta.url).pathname;
const bin = (n) => join(root, 'target/release', n);
const dir = mkdtempSync(join(tmpdir(), 'deskstream-login-'));
const PORT = +(process.env.PORT ?? 18643), PROXY = PORT + 1;
const DIRECT = `https://127.0.0.1:${PORT}`, PUBLIC = `https://127.0.0.1:${PROXY}`;
const USER = 'me', PASSWORD = 'correct horse';
const relayToml = join(dir, 'server.toml'), clientToml = join(dir, 'desk/client.toml'), home = join(dir, 'home');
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
let failed = 0, browser, proxy;
async function check(name, f) {
  try { const r = await f(); console.log(`ok    ${name}${r ? `  (${r})` : ''}`); }
  catch (e) { failed++; console.log(`FAIL  ${name}\n      ${e.message}`); }
}
const server = (args, input) => execFileSync(bin('deskstream-server'), ['--config', relayToml, ...args], { encoding: 'utf8', input, stdio: ['pipe', 'pipe', 'pipe'] });
const client = (args, input) => execFileSync(bin('deskstream'), args, { encoding: 'utf8', input, stdio: ['pipe', 'pipe', 'pipe'] });

/** Terminates TLS and lets nobody through without its own cookie. */
function startProxy() {
  execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-256', '-nodes', '-days', '2', '-subj', '/CN=127.0.0.1', '-keyout', join(dir, 'p.key'), '-out', join(dir, 'p.pem')], { stdio: 'ignore' });
  const to = { host: '127.0.0.1', port: PORT, rejectUnauthorized: false }, sockets = new Set();
  const allowed = (q) => /(^|; )access=yes/.test(q.headers.cookie ?? '');
  const s = createServer({ key: readFileSync(join(dir, 'p.key')), cert: readFileSync(join(dir, 'p.pem')) }, (q, a) => {
    if (!allowed(q)) { a.writeHead(403); return a.end('log in first'); }
    q.pipe(request({ ...to, method: q.method, path: q.url, headers: { ...q.headers, 'x-forwarded-for': '203.0.113.9' }, agent: false }, (r) => { a.writeHead(r.statusCode, r.headers); r.pipe(a); }).on('error', () => a.destroy()));
  });
  s.on('upgrade', (q, near) => {
    if (!allowed(q)) return near.end('HTTP/1.1 403 Forbidden\r\n\r\n');
    sockets.add(near);
    const far = tls(to, () => {
      far.write(`GET ${q.url} HTTP/1.1\r\n${Object.entries(q.headers).map(([k, v]) => `${k}: ${v}\r\n`).join('')}X-Forwarded-For: 203.0.113.9\r\n\r\n`);
      near.pipe(far).pipe(near);
    });
    for (const x of [near, far]) x.on('error', () => { near.destroy(); far.destroy(); });
  });
  return new Promise((ok) => s.listen(PROXY, '127.0.0.1', () => ok({ server: s, sockets })));
}

/** One request straight to the relay. */
const ask = (method, path, body, headers = {}) => new Promise((ok, no) => {
  const q = request({ host: '127.0.0.1', port: PORT, rejectUnauthorized: false, method, path, headers: { ...(body ? { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) } : {}), ...headers }, agent: false }, (r) => {
    let text = '';
    r.on('data', (d) => { text += d; });
    r.on('end', () => ok({ status: r.statusCode, headers: r.headers, text }));
  });
  q.on('error', no);
  q.end(body);
});
const logIn = (user, password, headers) => ask('POST', '/login', JSON.stringify({ user, password }), headers);

try {
  const base = `listen = "[::]:${PORT}"\nself_signed = true\nstate_dir = "${dir}/state"\n`;
  let login;
  writeFileSync(relayToml, `domain = "127.0.0.1"\n${base}`);
  await check('the password is hashed, and one in the open is refused', () => {
    assert.throws(() => client(['password', USER], '1234567\n'), /8 to 256/);
    login = client(['password', USER], `${PASSWORD}\n`);
    assert(login.startsWith('[login]') && !login.includes(PASSWORD));
    writeFileSync(relayToml, `domain = "127.0.0.1"\n${base}[login]\nuser = "${USER}"\npassword = "${PASSWORD}"\n`);
    assert.throws(() => server(['devices']), /deskstream password me/);
  });
  writeFileSync(relayToml, `domain = "127.0.0.1"\n${base}${login}`);
  let relay = start('deskstream-server', ['--config', relayToml, 'run']);
  const pin = (await until('relay', () => relay.log.match(/server_key = "(.+)"/)))[1];
  const code = server(['enroll', 'desk']).match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
  await check('machines need no login', () => { execFileSync(bin('deskstream'), ['--config', clientToml, 'enroll', DIRECT, code, '--server-key', pin], { stdio: 'pipe' }); });
  writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('enabled = false', 'enabled = true').replace('"primary"', '"test:640x360"').replace('"auto"', '"software"').replace('max_mbps = 40', 'max_mbps = 10').replace('audio = true', 'audio = false'));
  const share = start('deskstream', ['--config', clientToml, 'share'], { HOME: home, XDG_CONFIG_HOME: join(home, '.config') });
  await until('share online', () => share.log.includes('sharing as desk'));

  browser = await chromium.launch({ args: ['--enable-quic'], executablePath: process.env.CHROME_BIN });
  const person = (o = {}) => browser.newContext({ ignoreHTTPSErrors: true, ...o });
  const visit = async (c, hash = '', at = DIRECT) => { const p = await c.newPage(); await p.goto(`${at}/${hash}`); return p; };
  const link = async () => {
    const p = start('deskstream', ['--config', clientToml, 'pair']);
    const l = (await until('link', () => p.log.match(/https:\S+(#pair=\S+)/)))[1];
    await sleep(1300); // the running share tells the relay once a second
    return l;
  };
  const says = async (p) => (await p.evaluate(() => [...document.querySelectorAll('main:not([hidden])')].map((m) => m.innerText).join(' / '))).replace(/\s+/g, ' ');
  const shows = (p, id, words = '') => until(`${id} with "${words}"`, () => p.evaluate(([i, w]) => { const e = document.getElementById(i); return !e.hidden && e.innerText.includes(w); }, [id, words])).catch(async (e) => { throw new Error(`${e.message}; page says: ${await says(p)}`); });
  const plays = (p) => until('video', () => p.evaluate(() => window.__stats?.shown > 30 && window.__stats), 20000).catch(async (e) => { throw new Error(`${e.message}; page says: ${await says(p)}`); });
  const enter = async (p, password = PASSWORD) => { await shows(p, 'login'); await p.fill('#user', USER); await p.fill('#password', password); await p.click('#login-send'); };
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
  await check('the page asks for the login, and the relay refuses those who skip it', async () => {
    const p = await visit(me);
    await shows(p, 'login', 'Log in');
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT });
    for (const [r, extra] of [['list'], ['find', { pair: 'x' }], ['test'], ['viewer', { host: 'desk' }], ['list', { login: '99999999999.AAAA' }]]) {
      const said = await role(p, r, extra);
      assert(!said.ok && said.login && !said.hosts, `${r}: ${JSON.stringify(said)}`);
    }
    await enter(p, 'wrong horse');
    await shows(p, 'login', 'is wrong');
    await p.close();
  });
  await check('the right login opens the page, and video comes over QUIC', async () => {
    const p = await visit(me);
    await enter(p);
    await shows(p, 'home', 'Your computers');
    const [c] = await me.cookies();
    assert(c.httpOnly && c.secure && c.sameSite === 'Strict' && c.name.startsWith('__Host-'), JSON.stringify(c));
    await p.goto('about:blank');
    await p.goto(`${DIRECT}/${await link()}`);
    const s = await plays(p);
    await p.close();
    const q = await visit(me);
    await shows(q, 'home', 'Online');
    await q.close();
    return s.via;
  });
  await check('a pairing link is enough for its machine, and for nothing else', async () => {
    const c = await person(), used = await link(), p = await visit(c, used);
    await plays(p);
    await p.reload();
    await plays(p);
    assert((await role(p, 'list')).login);
    await p.goto('about:blank');
    await p.goto(DIRECT);
    await shows(p, 'login');
    await c.close();
    const d = await person(), q = await visit(d, used);
    await shows(q, 'login', 'ask for a new link');
    await d.close();
  });
  await check('guests need no login, until they are sent away', async () => {
    const p = await visit(me, '#view=desk');
    await plays(p);
    await p.mouse.move(640, 5);
    await p.click('#tab-share');
    await p.click('#share');
    const l = await until('invite', () => p.inputValue('#link'));
    const c = await person(), g = await visit(c, l.slice(l.indexOf('#')));
    await plays(g);
    await g.reload();
    await plays(g);
    await p.click('#share-stop');
    await shows(g, 'status', 'no longer watch');
    assert((await role(g, 'viewer', { host: 'desk' })).login);
    await c.close();
    await p.close();
  });
  await check('logging out', async () => {
    const p = await visit(me);
    await shows(p, 'home');
    await p.click('#logout');
    await shows(p, 'login');
    await p.reload();
    await shows(p, 'login');
    assert.equal((await me.cookies()).length, 0);
    await p.close();
  });
  await check('a paired browser goes on to its machine after the login', async () => {
    const p = await visit(me, '#view=desk');
    await enter(p);
    await plays(p);
    await p.close();
  });
  await check('requests from other sites and odd ones are refused', async () => {
    const good = JSON.stringify({ user: USER, password: PASSWORD });
    assert.equal((await ask('POST', '/login', good, { 'Content-Type': 'text/plain' })).status, 400);
    assert.equal((await ask('POST', '/login', 'x'.repeat(5000))).status, 400);
    assert.equal((await ask('POST', '/login', '{}')).status, 400);
    assert.equal((await ask('OPTIONS', '/login')).status, 405);
    assert.equal((await ask('POST', '/')).status, 405);
    const c = await ask('GET', '/config.json');
    assert(JSON.parse(c.text).locked && !JSON.parse(c.text).ticket && c.headers['cache-control'] === 'no-store');
  });
  await check('guessing has to wait, whatever address is claimed', async () => {
    const all = await Promise.all(Array.from({ length: 14 }, (_, i) => logIn(USER, `wrong ${i}`, { 'X-Forwarded-For': `198.51.100.${i}` })));
    const n = (s) => all.filter((r) => r.status === s).length;
    assert(n(403) <= 10 && n(429) >= 4 && n(403) + n(429) === 14, `${n(403)} wrong, ${n(429)} to wait`);
    assert.equal((await logIn(USER, PASSWORD)).status, 429);
    const p = await visit(await person());
    await enter(p);
    await shows(p, 'login', 'Wait 15 minutes');
    await p.context().close();
  });

  // ---- behind a proxy with a login, with the same machine and browsers
  relay.kill();
  await until('the relay to stop', () => relay.exitCode !== null || relay.signalCode);
  writeFileSync(relayToml, `public_url = "${PUBLIC}"\n${base}${login}`);
  const before = share.log.length;
  relay = start('deskstream-server', ['--config', relayToml, 'run']);
  proxy = await startProxy();
  await until('share online again', () => relay.log.includes('desk: online') && share.log.length > before, 40000);
  const passed = async () => { const c = await person(); await c.addCookies([{ name: 'access', value: 'yes', url: PUBLIC }]); return c; };
  await check('behind a proxy, both logins are needed', async () => {
    const c = await person(), p = await c.newPage();
    assert.equal((await p.goto(PUBLIC)).status(), 403);
    await c.addCookies([{ name: 'access', value: 'yes', url: PUBLIC }]);
    await p.goto(PUBLIC);
    await enter(p);
    await shows(p, 'home', 'Your computers');
    await p.goto('about:blank');
    await p.goto(`${PUBLIC}/${await link()}`);
    const s = await plays(p);
    assert.equal(s.via, 'TCP');
    await c.close();
  });
  await check('behind a proxy, a link replaces only the login of the page', async () => {
    const l = await link(), c = await passed(), p = await visit(c, l, PUBLIC);
    await plays(p);
    await c.close();
  });
  await check('behind a proxy, wrong tries count for the address it names', async () => {
    const from = (ip, p) => logIn(USER, p, { 'X-Forwarded-For': `1.1.1.1, ${ip}` });
    for (let i = 0; i < 10; i++) assert.equal((await from('203.0.113.50', 'wrong')).status, 403);
    assert.equal((await from('203.0.113.50', PASSWORD)).status, 429);
    assert.equal((await from('203.0.113.51', PASSWORD)).status, 204);
  });
  await check('a restart keeps browsers logged in, a new password does not', async () => {
    const p = await visit(me, '', DIRECT);
    await shows(p, 'home');
    await p.close();
    const cookie = (await me.cookies()).map((c) => `${c.name}=${c.value}`).join('; ');
    relay.kill();
    await until('the relay to stop', () => relay.exitCode !== null || relay.signalCode);
    writeFileSync(relayToml, `domain = "127.0.0.1"\n${base}${client(['password', USER], `${PASSWORD}\n`)}`);
    relay = start('deskstream-server', ['--config', relayToml, 'run']);
    await until('relay', () => relay.log.includes('relay ready'));
    assert(JSON.parse((await ask('GET', '/config.json', null, { Cookie: cookie })).text).locked);
  });
  if (process.env.V || failed) console.log('--- share log\n' + share.log.slice(-1500) + '\n--- relay log\n' + relay.log.slice(-800));
} catch (e) { failed++; console.error(e); for (const k of kids) console.error('---', k.spawnfile.split('/').pop(), '\n' + k.log.slice(-1200)); }
finally {
  await browser?.close();
  for (const s of proxy?.sockets ?? []) s.destroy();
  proxy?.server.close();
  for (const k of kids) k.kill('SIGKILL');
  rmSync(dir, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
