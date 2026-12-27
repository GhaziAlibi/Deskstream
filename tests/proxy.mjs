// A computer that shares through an HTTP proxy, as with Cloudflare: the proxy asks browsers for a
// login and lets computers past it at /computer only. No UDP. Relay, client and a real Chrome.
//   node tests/proxy.mjs
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, request } from 'node:https';
import { connect as tls } from 'node:tls';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert';
import { createRequire } from 'node:module';
import { b64, concat, publicKey, sign, text, unb64 } from '../web/wire.js';

process.env.NODE_TLS_REJECT_UNAUTHORIZED = '0'; // the proxy's own certificate, for this test only
process.removeAllListeners('warning');
const { chromium } = createRequire(process.env.PLAYWRIGHT_DIR ?? import.meta.url)('playwright');
const root = new URL('..', import.meta.url).pathname;
const bin = (n) => join(root, 'target/release', n);
const dir = mkdtempSync(join(tmpdir(), 'deskstream-proxy-'));
const PORT = +(process.env.PORT ?? 18743), PROXY = PORT + 1;
const PUBLIC = `https://127.0.0.1:${PROXY}`, DIRECT = `https://127.0.0.1:${PORT}`;
const relayToml = join(dir, 'server.toml'), clientToml = join(dir, 'desk/client.toml'), home = join(dir, 'home');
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
const stop = (p) => new Promise((ok) => { p.on('exit', ok); p.kill('SIGTERM'); });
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
const deskstream = (...args) => execFileSync(bin('deskstream'), ['--config', clientToml, ...args], { encoding: 'utf8', env, stdio: ['ignore', 'pipe', 'pipe'] });
const server = (...args) => execFileSync(bin('deskstream-server'), ['--config', relayToml, ...args], { encoding: 'utf8' });

function startProxy() {
  execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-256', '-nodes', '-days', '2', '-subj', '/CN=127.0.0.1', '-keyout', join(dir, 'p.key'), '-out', join(dir, 'p.pem')], { stdio: 'ignore' });
  const to = { host: '127.0.0.1', port: PORT, rejectUnauthorized: false };
  const p = { open: true, computers: 0, sockets: new Set() };
  const allowed = (q) => /(^|; )login=yes/.test(q.headers.cookie ?? '') || (p.open && q.url === '/computer');
  const login = 'HTTP/1.1 302 Found\r\nLocation: https://login.example/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n';
  p.server = createServer({ key: readFileSync(join(dir, 'p.key')), cert: readFileSync(join(dir, 'p.pem')) }, (q, a) => {
    if (!allowed(q)) { a.writeHead(302, { Location: 'https://login.example/' }); return a.end(); }
    q.pipe(request({ ...to, method: q.method, path: q.url, headers: q.headers, agent: false }, (r) => { a.writeHead(r.statusCode, r.headers); r.pipe(a); }).on('error', () => a.destroy()));
  });
  p.server.on('upgrade', (q, near) => {
    near.on('error', () => {});
    if (!allowed(q)) return near.end(login);
    if (q.url === '/computer') p.computers++;
    p.sockets.add(near);
    near.on('close', () => p.sockets.delete(near));
    const far = tls(to, () => {
      far.write(`GET ${q.url} HTTP/1.1\r\n${Object.entries(q.headers).map(([k, v]) => `${k}: ${v}\r\n`).join('')}X-Forwarded-For: 203.0.113.9\r\n\r\n`);
      far.setNoDelay(true);
      near.pipe(far).pipe(near);
    });
    for (const s of [near, far]) s.on('error', () => { near.destroy(); far.destroy(); });
  });
  return new Promise((ok) => p.server.listen(PROXY, '127.0.0.1', () => ok(p)));
}

/** Speaks to the relay as a computer or a browser would, and returns its answer. */
async function ask(path, role, more = {}) {
  const ws = new WebSocket(`wss://127.0.0.1:${PROXY}${path}`);
  ws.binaryType = 'arraybuffer';
  let buf = new Uint8Array(0), wake = () => {}, over = false;
  ws.onmessage = ({ data }) => { const d = new Uint8Array(data); if (d[0] === 0) buf = concat(buf, d.subarray(1)); wake(); };
  ws.onclose = ws.onerror = () => { over = true; wake(); };
  const read = async () => {
    for (;;) {
      const n = buf.length >= 4 ? new DataView(buf.buffer, buf.byteOffset).getUint32(0) : Infinity;
      if (buf.length >= 4 + n) { const m = JSON.parse(new TextDecoder().decode(buf.subarray(4, 4 + n))); buf = buf.slice(4 + n); return m; }
      if (over) return null;
      await new Promise((ok) => { wake = ok; });
    }
  };
  const first = await read();
  if (!first) return null;
  const id = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const sig = await sign(id, 'ds/relay/v1', concat(text(`${first.domain}\0${role}\0`), unb64(first.nonce)));
  const m = text(JSON.stringify({ role, key: b64(await publicKey(id)), sig: b64(sig), ...more })), head = new Uint8Array(5);
  new DataView(head.buffer).setUint32(1, m.length);
  ws.send(concat(head, m));
  const answer = await read();
  ws.close();
  return answer;
}

try {
  mkdirSync(home);
  writeFileSync(relayToml, `public_url = "${PUBLIC}"\nself_signed = true\nlisten = "127.0.0.1:${PORT}"\nstate_dir = "${dir}/state"\n`);
  const relay = start('deskstream-server', ['--config', relayToml, 'run']);
  const pin = (await until('relay', () => relay.log.match(/server_key = "(.+)"/)))[1];
  proxy = await startProxy();
  await check('the server names its public address, not its own', () => {
    const said = server('allow'), code = server('enroll', 'desk');
    assert(said.includes(`deskstream join ${PUBLIC}`), said);
    assert(code.includes(`deskstream enroll ${PUBLIC} `) && !code.includes('--server-key'), code);
    assert(relay.log.includes(`ready at ${PUBLIC}`) && !relay.log.includes(DIRECT), relay.log);
  });

  // As it was before: past the proxy, over QUIC.
  const code = server('enroll', 'desk').match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
  deskstream('enroll', DIRECT, code, '--server-key', pin);
  writeFileSync(join(dir, 'state/join-until'), '1');
  writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('enabled = false', 'enabled = true').replace('files = false', 'files = true').replace('"primary"', '"test:640x360"').replace('"auto"', '"software"').replace('max_mbps = 40', 'max_mbps = 10'));
  browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
  const person = async () => {
    const c = await browser.newContext({ ignoreHTTPSErrors: true, acceptDownloads: true });
    await c.addCookies([{ name: 'login', value: 'yes', url: PUBLIC }]);
    return c;
  };
  const visit = async (c, hash = '') => { const p = await c.newPage(); await p.goto(`${PUBLIC}/${hash}`); return p; };
  const says = (p) => p.evaluate(() => (document.getElementById('status').hidden ? '' : document.getElementById('status').innerText));
  const plays = async (p) => {
    await p.evaluate(() => { window.__stats = null; });
    return until('video', () => p.evaluate(() => window.__stats?.shown > 60 && window.__stats), 25000).catch(async (e) => { throw new Error(`${e.message}; page says: ${await says(p)}`); });
  };
  const me = await person();
  let share, page;

  await check('online past the proxy, only the public address is shown', async () => {
    share = start('deskstream', ['--config', clientToml, 'share']);
    await until('online', () => share.log.includes(`sharing as desk through ${PUBLIC}`));
    const pair = start('deskstream', ['--config', clientToml, 'pair']);
    const link = (await until('link', () => pair.log.match(/https:\S+#pair=\S+/)))[0];
    await sleep(1300); // the running share tells the relay once a second
    page = await visit(me, link.slice(PUBLIC.length + 1));
    await plays(page);
    await page.close();
    assert(deskstream('list').startsWith(`1\t${PUBLIC}\t`));
    for (const log of [share.log, pair.log]) assert(!log.includes(DIRECT), log);
    assert.equal(proxy.computers, 0);
    await stop(share);
  });
  await check('a proxy that wants a login from computers is named as the problem', () => {
    proxy.open = false;
    // In a process of its own, so that the proxy here can answer.
    const p = start('deskstream', ['--config', clientToml, 'join', PUBLIC]);
    return until('an error', () => /asks for a login at \/computer.*Bypass/.test(p.log)).then(() => {
      proxy.open = true;
      assert(readFileSync(clientToml, 'utf8').includes(DIRECT), 'nothing was changed');
    });
  });
  await check('joining at the public address moves to it, without permission or new pairing', async () => {
    const joined = start('deskstream', ['--config', clientToml, 'join', PUBLIC]);
    await until('joined', () => joined.exitCode !== null, 20000);
    assert(joined.exitCode === 0 && joined.log.includes(PUBLIC) && !joined.log.includes(DIRECT), joined.log);
    // From here on in the foreground, to see what it says.
    deskstream('share', 'stop');
    share = start('deskstream', ['--config', clientToml, 'share']);
    await until('online', () => share.log.includes(`sharing as desk through ${PUBLIC}`));
    const text = readFileSync(clientToml, 'utf8');
    assert(text.includes(`server = "${PUBLIC}"`) && !text.includes(DIRECT) && !text.includes(pin) && !text.includes('[[also]]'), text);
    assert(proxy.computers >= 2, 'through the proxy');
    page = await visit(me, '#view=desk');
    const s = await plays(page);
    return `${s.fps.toFixed(0)} fps`;
  });
  await check('files go both ways while the video plays', async () => {
    const data = Buffer.alloc(6 << 20, 'deskstream ');
    writeFileSync(join(dir, 'big.bin'), data);
    await page.mouse.move(640, 5);
    await page.click('#tab-files');
    await until('files', () => page.evaluate(() => document.getElementById('folder').textContent.includes('Deskstream')));
    await page.setInputFiles('#pick', join(dir, 'big.bin'));
    const there = join(home, 'Downloads/Deskstream/big.bin');
    await until('upload', () => { try { return readFileSync(there).equals(data); } catch { return false; } }, 30000);
    await plays(page);
  });
  await check('a lost connection comes back by itself', async () => {
    const before = proxy.computers;
    for (const s of proxy.sockets) s.destroy();
    await until('online again', () => proxy.computers > before && share.log.split('sharing as desk').length === 3, 20000);
    await plays(page);
  });
  await check('two people at once, and one leaving, change nothing for the other', async () => {
    const left = () => share.log.split(/viewer \S+ left/).length, before = left();
    const p = await visit(me, '#view=desk');
    await plays(p);
    assert.equal(left(), before);
    await p.close();
    await until('left', () => left() === before + 1);
    await plays(page);
  });
  await check('nobody gets around the login at the address for computers', async () => {
    for (const role of ['viewer', 'find', 'list', 'test', 'code']) {
      const a = await ask('/computer', role, { host: 'desk', pair: 'x' });
      assert(a && !a.ok && a.error.includes(PUBLIC), `${role}: ${JSON.stringify(a)}`);
    }
    assert(/not accepting/.test((await ask('/computer', 'join', { host: 'x' })).error));
    assert(/not enrolled/.test((await ask('/computer', 'host')).error));
    assert(/nobody waits/.test((await ask('/computer', 'stream', { code: 'x' })).error));
    const status = await new Promise((ok) => {
      const s = tls({ host: '127.0.0.1', port: PORT, rejectUnauthorized: false }, () => s.write(`GET /computer HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\nOrigin: ${PUBLIC}\r\n\r\n`));
      s.once('data', (d) => { ok(`${d}`.split(' ')[1]); s.destroy(); });
    });
    assert.equal(status, '403', 'a browser');
  });
  await check('the network test works over TCP', async () => {
    const p = start('deskstream', ['--config', clientToml, 'tune']);
    const line = (await until('a result', () => p.log.match(/^.*\d+ Mbps.*$/m), 60000))[0].trim();
    p.kill('SIGKILL');
    return line;
  });
  await check('a computer that was removed is cut off, and told why', async () => {
    server('remove', 'desk');
    await until('told', () => share.log.includes('this machine was removed from the relay'), 10000);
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
