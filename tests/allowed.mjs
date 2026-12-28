// Which addresses may connect directly to a relay behind a proxy: the list on the page, and that
// everybody else gets no answer at all. Relay, client and a real Chrome, on one machine.
//   node tests/allowed.mjs
import { execFileSync, spawn } from 'node:child_process';
import { createSocket } from 'node:dgram';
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
const dir = mkdtempSync(join(tmpdir(), 'deskstream-allowed-'));
const PORT = +(process.env.PORT ?? 18743), PROXY = PORT + 1;
const PUBLIC = `https://127.0.0.1:${PROXY}`, DIRECT = `https://127.0.0.1:${PORT}`;
const USER = 'me', PASSWORD = 'correct horse', VISITOR = '203.0.113.9';
// The proxy has an address of its own, so that a computer on 127.0.0.1 can get in only over QUIC.
const FROM = '127.0.0.2';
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
const sockets = new Set();
async function check(name, f) {
  try { const r = await f(); console.log(`ok    ${name}${r ? `  (${r})` : ''}`); }
  catch (e) { failed++; console.log(`FAIL  ${name}\n      ${e.message}`); }
}

const to = { host: '127.0.0.1', port: PORT, localAddress: FROM, rejectUnauthorized: false };
/** Terminates TLS and names the visitor's address, as Cloudflare does. */
function startProxy() {
  execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-256', '-nodes', '-days', '2', '-subj', '/CN=127.0.0.1', '-keyout', join(dir, 'p.key'), '-out', join(dir, 'p.pem')], { stdio: 'ignore' });
  const s = createServer({ key: readFileSync(join(dir, 'p.key')), cert: readFileSync(join(dir, 'p.pem')) }, (q, a) => {
    q.pipe(request({ ...to, method: q.method, path: q.url, headers: { ...q.headers, 'x-forwarded-for': VISITOR }, agent: false }, (r) => { a.writeHead(r.statusCode, r.headers); r.pipe(a); }).on('error', () => a.destroy()));
  });
  s.on('upgrade', (q, near) => {
    sockets.add(near);
    const far = tls(to, () => {
      far.write(`GET ${q.url} HTTP/1.1\r\n${Object.entries(q.headers).map(([k, v]) => `${k}: ${v}\r\n`).join('')}X-Forwarded-For: ${VISITOR}\r\n\r\n`);
      near.pipe(far).pipe(near);
    });
    for (const x of [near, far]) x.on('error', () => { near.destroy(); far.destroy(); });
  });
  return new Promise((ok) => s.listen(PROXY, '127.0.0.1', () => ok(s)));
}

/** One request to the relay, as the proxy would pass it on. */
const ask = (method, path, body, headers = {}) => new Promise((ok, no) => {
  const q = request({ ...to, method, path, headers: { ...(body ? { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) } : {}), 'X-Forwarded-For': VISITOR, ...headers }, agent: false }, (r) => {
    let text = '';
    r.on('data', (d) => { text += d; });
    r.on('end', () => ok({ status: r.statusCode, headers: r.headers, text }));
  });
  q.on('error', no);
  q.end(body);
});

/** Whether the port answers a QUIC packet of an unknown version, which every QUIC server must. */
const answers = (from) => new Promise((ok, no) => {
  const s = createSocket('udp4'), p = Buffer.alloc(1200);
  p.set([0xc0, 0x1a, 0x2a, 0x3a, 0x4a, 8, 1, 2, 3, 4, 5, 6, 7, 8, 8, 8, 7, 6, 5, 4, 3, 2, 1]);
  const done = (v) => { clearTimeout(t); s.close(); ok(v); }, t = setTimeout(() => done(false), 700);
  s.on('message', () => done(true));
  s.on('error', no);
  s.bind(0, from, () => s.send(p, PORT, '127.0.0.1'));
});

try {
  const login = execFileSync(bin('deskstream'), ['password', USER], { encoding: 'utf8', input: `${PASSWORD}\n`, stdio: ['pipe', 'pipe', 'pipe'] });
  const base = `public_url = "${PUBLIC}"\nself_signed = true\nlisten = "0.0.0.0:${PORT}"\nstate_dir = "${dir}/state"\ntrusted_proxies = ["${FROM}"]\n`;
  await check('the option needs a login to protect the list', () => {
    writeFileSync(relayToml, `${base}only_allowed_ips = true\n`);
    assert.throws(() => execFileSync(bin('deskstream-server'), ['--config', relayToml, 'devices'], { stdio: 'pipe' }), /only_allowed_ips/);
  });

  writeFileSync(relayToml, `${base}${login}`);
  let relay = start('deskstream-server', ['--config', relayToml, 'run']);
  const pin = (await until('relay', () => relay.log.match(/server_key = "(.+)"/)))[1];
  const restart = async (toml) => {
    relay.kill();
    await until('the relay to stop', () => relay.exitCode !== null || relay.signalCode);
    writeFileSync(relayToml, toml);
    relay = start('deskstream-server', ['--config', relayToml, 'run']);
    await until('relay', () => relay.log.includes('server_key'));
  };
  await check('without the option everybody gets an answer, and there is no list', async () => {
    assert(await answers('127.0.0.1') && await answers('127.0.0.3'));
    assert.equal((await ask('GET', '/allowed')).status, 404);
  });

  const code = execFileSync(bin('deskstream-server'), ['--config', relayToml, 'enroll', 'desk'], { encoding: 'utf8' }).match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
  execFileSync(bin('deskstream'), ['--config', clientToml, 'enroll', DIRECT, code, '--server-key', pin], { stdio: 'pipe' });
  writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('enabled = false', 'enabled = true').replace('"primary"', '"test:640x360"').replace('"auto"', '"software"').replace('max_mbps = 40', 'max_mbps = 10').replace('audio = true', 'audio = false'));

  await restart(`${base}only_allowed_ips = true\n${login}`);
  proxy = await startProxy();
  await check('at first nobody gets an answer', async () => {
    assert.deepEqual([await answers('127.0.0.1'), await answers('127.0.0.3')], [false, false]);
    assert(relay.log.includes('directly from nowhere'));
  });
  await check('strangers can neither see nor change the list', async () => {
    assert.equal((await ask('GET', '/allowed')).status, 403);
    assert.equal((await ask('POST', '/allowed', '{"add":"127.0.0.1"}')).status, 403);
    assert.equal((await ask('POST', '/allowed', '{"add":"127.0.0.1"}', { Cookie: '__Host-deskstream=9999999999.AAAA' })).status, 403);
  });
  const share = start('deskstream', ['--config', clientToml, 'share'], { HOME: home, XDG_CONFIG_HOME: join(home, '.config') });
  await sleep(4000);
  await check('a computer that is not allowed stays offline', () => assert(!relay.log.includes('desk: online')));

  browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
  const me = await browser.newContext({ ignoreHTTPSErrors: true }), p = await me.newPage();
  const ips = () => p.evaluate(() => [...document.querySelectorAll('#allowed-list li span')].map((e) => e.textContent));
  const listed = (want) => until(`the list ${want}`, async () => JSON.stringify(await ips()) === JSON.stringify(want), 5000).catch(async (e) => { throw new Error(`${e.message}; it is ${await ips()}`); });
  await p.goto(PUBLIC);
  await p.waitForSelector('#login:not([hidden])');
  await check('the list shows only after the login', async () => {
    assert(!await p.isVisible('#allowed'));
    await p.fill('#user', USER); await p.fill('#password', PASSWORD); await p.click('#login-send');
    await p.waitForSelector('#allowed:not([hidden])');
    await listed([]);
  });
  await check('one click allows the address the page is open from', async () => {
    assert.equal(await until('the button', () => p.textContent('#allowed-mine')), `Allow this network, ${VISITOR}`);
    await p.click('#allowed-mine');
    await listed([VISITOR]);
    assert(!await p.isVisible('#allowed-mine'), 'no need to offer it again');
  });
  await check('something that is not an address is refused, and says why', async () => {
    await p.fill('#allowed-ip', 'my house'); await p.press('#allowed-ip', 'Enter');
    await until('the reason', async () => (await p.textContent('#allowed-error')).includes('neither an IP address'));
    await listed([VISITOR]);
  });
  await check('an address typed in lets its computer in at once, over QUIC, and no other', async () => {
    await p.fill('#allowed-ip', '127.0.0.1'); await p.press('#allowed-ip', 'Enter');
    await listed([VISITOR, '127.0.0.1']);
    assert.equal(await p.textContent('#allowed-error'), '');
    assert.deepEqual([await answers('127.0.0.1'), await answers('127.0.0.3')], [true, false]);
    await until('desk online', () => relay.log.includes('desk: online'), 40000);
  });
  if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT, fullPage: true });
  await check('the list survives a restart', async () => {
    await restart(`${base}only_allowed_ips = true\n${login}`);
    assert(relay.log.includes(`directly from ${VISITOR}, 127.0.0.1`));
    await until('desk online again', () => relay.log.includes('desk: online'), 40000);
  });
  await check('removing an address asks first, then cuts its computer off', async () => {
    const button = p.locator('#allowed-list li', { hasText: '127.0.0.1' }).locator('button');
    await button.click();
    assert.equal(await button.textContent(), 'Remove?');
    assert.equal((await ips()).length, 2);
    await button.click();
    await listed([VISITOR]);
    assert.equal(await answers('127.0.0.1'), false);
    await until('desk offline', () => relay.log.includes('desk: offline'), 20000);
  });
  if (process.env.V || failed) console.log('--- share log\n' + share.log.slice(-1500) + '\n--- relay log\n' + relay.log.slice(-800));
} catch (e) { failed++; console.error(e); for (const k of kids) console.error('---', k.spawnfile.split('/').pop(), '\n' + k.log.slice(-1200)); }
finally {
  await browser?.close();
  for (const s of sockets) s.destroy();
  proxy?.close();
  for (const k of kids) k.kill('SIGKILL');
  rmSync(dir, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
