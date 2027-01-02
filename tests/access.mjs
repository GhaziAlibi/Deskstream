// Who gets in: the PIN, and a relay behind an HTTP proxy with a login of its own, as with
// Cloudflare Access. Relay, client and a real Chrome, on one machine.
//   node tests/access.mjs
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, request } from 'node:https';
import { connect as tls } from 'node:tls';
import { networkInterfaces, tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert';
import { createRequire } from 'node:module';

const { chromium } = createRequire(process.env.PLAYWRIGHT_DIR ?? import.meta.url)('playwright');
const root = new URL('..', import.meta.url).pathname;
const bin = (n) => join(root, 'target/release', n);
const dir = mkdtempSync(join(tmpdir(), 'deskstream-access-'));
const PORT = +(process.env.PORT ?? 18543), PROXY = PORT + 1;
const PUBLIC = `https://127.0.0.1:${PROXY}`, DIRECT = `https://127.0.0.1:${PORT}`;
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
const deskstream = (args, input) => execFileSync(bin('deskstream'), ['--config', clientToml, ...args], { encoding: 'utf8', input, stdio: ['pipe', 'pipe', 'pipe'] });
const viewers = () => JSON.parse(readFileSync(join(dir, 'desk/viewers.json'), 'utf8'));

/** Terminates TLS and asks for a login, as Cloudflare does. */
function startProxy() {
  execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-256', '-nodes', '-days', '2', '-subj', '/CN=127.0.0.1', '-keyout', join(dir, 'p.key'), '-out', join(dir, 'p.pem')], { stdio: 'ignore' });
  const to = { host: '127.0.0.1', port: PORT, rejectUnauthorized: false };
  const allowed = (q) => /(^|; )login=yes/.test(q.headers.cookie ?? '');
  const seen = { sockets: 0, refused: 0 }, sockets = new Set();
  const server = createServer({ key: readFileSync(join(dir, 'p.key')), cert: readFileSync(join(dir, 'p.pem')) }, (q, a) => {
    if (!allowed(q)) { seen.refused++; a.writeHead(403); return a.end('log in first'); }
    q.pipe(request({ ...to, method: q.method, path: q.url, headers: q.headers, agent: false }, (r) => { a.writeHead(r.statusCode, r.headers); r.pipe(a); }).on('error', () => a.destroy()));
  });
  server.on('upgrade', (q, near) => {
    if (!allowed(q)) { seen.refused++; return near.end('HTTP/1.1 403 Forbidden\r\n\r\n'); }
    seen.sockets++;
    sockets.add(near);
    near.on('close', () => sockets.delete(near));
    const far = tls(to, () => {
      far.write(`GET ${q.url} HTTP/1.1\r\n${Object.entries(q.headers).map(([k, v]) => `${k}: ${v}\r\n`).join('')}X-Forwarded-For: 203.0.113.9\r\n\r\n`);
      near.pipe(far).pipe(near);
    });
    for (const s of [near, far]) s.on('error', () => { near.destroy(); far.destroy(); });
  });
  return new Promise((ok) => server.listen(PROXY, '127.0.0.1', () => ok({ server, seen, sockets })));
}

/** Sends one request and returns the status, or null when the connection is cut. */
const status = (host, path, headers = {}) => new Promise((ok) => {
  const s = tls({ host, port: PORT, rejectUnauthorized: false }, () => s.write(`GET ${path} HTTP/1.1\r\nHost: x\r\n${Object.entries(headers).map(([k, v]) => `${k}: ${v}\r\n`).join('')}\r\n`));
  let got = '';
  s.on('data', (d) => { got += d; s.destroy(); });
  s.on('error', () => {});
  s.on('close', () => ok(+got.split(' ')[1] || null));
  s.setTimeout(5000, () => s.destroy());
});

try {
  writeFileSync(relayToml, `public_url = "${PUBLIC}"\nself_signed = true\nlisten = "[::]:${PORT}"\nstate_dir = "${dir}/state"\n`);
  const relay = start('deskstream-server', ['--config', relayToml, 'run']);
  const pin = (await until('relay', () => relay.log.match(/server_key = "(.+)"/)))[1];
  const code = execFileSync(bin('deskstream-server'), ['--config', relayToml, 'enroll', 'desk'], { encoding: 'utf8' }).match(/[A-Z2-9]{4}-[A-Z2-9]{4}-[A-Z2-9]{4}/)[0];
  proxy = await startProxy();
  await check('a computer joins directly, past the proxy', () => deskstream(['enroll', DIRECT, code, '--server-key', pin]).split('\n')[0]);
  writeFileSync(clientToml, readFileSync(clientToml, 'utf8').replace('enabled = false', 'enabled = true').replace('files = false', 'files = true').replace('"primary"', '"test:640x360"').replace('"auto"', '"software"').replace('max_mbps = 40', 'max_mbps = 10').replace('audio = true', 'audio = false'));
  const share = start('deskstream', ['--config', clientToml, 'share'], { HOME: home, XDG_CONFIG_HOME: join(home, '.config') });
  await until('share online', () => share.log.includes('sharing as desk'));

  browser = await chromium.launch({ args: ['--enable-quic'], executablePath: process.env.CHROME_BIN });
  const person = async (login = true) => {
    const c = await browser.newContext({ ignoreHTTPSErrors: true });
    if (login) await c.addCookies([{ name: 'login', value: 'yes', url: PUBLIC }]);
    return c;
  };
  const visit = async (c, hash, base = PUBLIC) => { const p = await c.newPage(); await p.goto(`${base}/${hash}`); return p; };
  const pairLink = async () => {
    const p = start('deskstream', ['--config', clientToml, 'pair']);
    const link = (await until('link', () => p.log.match(/https:\S+#pair=\S+/)))[0];
    await sleep(1300); // the running share tells the relay once a second
    return link;
  };
  const plays = (p) => until('video', () => p.evaluate(() => window.__stats?.shown > 60 && window.__stats), 20000).catch(async (e) => {
    throw new Error(`${e.message}; page says: ${await p.evaluate(() => ['status', 'unlock'].map((i) => document.getElementById(i).innerText).join(' / '))}`);
  });
  const shows = (p, id, text) => until(`${id} says ${text}`, () => p.evaluate(([i, t]) => { const e = document.getElementById(i); return !e.hidden && e.innerText.includes(t); }, [id, text]));
  const enter = async (p, pin) => { await p.fill('#pin', pin); await p.click('#pin-send'); };

  const me = await person();
  await check('the link has the public address, and video comes through the proxy', async () => {
    const link = await pairLink();
    assert(link.startsWith(`${PUBLIC}/#pair=`), link.split('#')[0]);
    const p = await visit(me, link.slice(PUBLIC.length + 1));
    const s = await plays(p);
    assert.equal(s.via, 'TCP');
    assert(proxy.seen.sockets > 0);
    await p.close();
    return `${s.fps.toFixed(0)} fps over ${s.via}`;
  });
  await check('nobody gets past the login of the proxy', async () => {
    const c = await person(false), before = proxy.seen.refused;
    const r = await (await c.newPage()).goto(PUBLIC);
    assert(r.status() === 403 && proxy.seen.refused > before);
    await c.close();
    const outside = Object.values(networkInterfaces()).flat().find((a) => a.family === 'IPv4' && !a.internal)?.address;
    assert.equal(await status('127.0.0.1', '/'), 200, 'from the proxy');
    if (!outside) return 'no other address here to try from';
    assert.equal(await status(outside, '/'), null, 'straight to the relay');
    await until('a note in the log', () => relay.log.includes(`refused a connection from ${outside}`), 2000);
  });
  await check('another site cannot use the login', async () => {
    const h = { Upgrade: 'websocket', Connection: 'Upgrade', 'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': 'AAAAAAAAAAAAAAAAAAAAAA==' };
    assert.equal(await status('127.0.0.1', '/ws', { ...h, Origin: 'https://evil.example' }), 403);
    assert.equal(await status('127.0.0.1', '/ws', h), 403);
    assert.equal(await status('127.0.0.1', '/ws', { ...h, Origin: PUBLIC }), 101);
  });
  await check('browsers are refused over QUIC, which no proxy sees', async () => {
    const hash = await (async () => {
      // The page would not try; the certificate is the relay's own.
      const der = await new Promise((ok) => { const s = tls({ host: '127.0.0.1', port: PORT, rejectUnauthorized: false }, () => { ok(s.getPeerCertificate().fingerprint256); s.destroy(); }); });
      return der.split(':').map((x) => parseInt(x, 16));
    })();
    // The page's own rules forbid this address, but an attacker has no such rules.
    const c = await browser.newContext({ ignoreHTTPSErrors: true, bypassCSP: true });
    await c.addCookies([{ name: 'login', value: 'yes', url: PUBLIC }]);
    const p = await visit(c, '');
    const said = await p.evaluate(async ([url, hash]) => {
      const { b64, publicKey, sign, text, concat, unb64 } = await import('./wire.js');
      const { identity } = await import('./keys.js');
      const wt = new WebTransport(url, { serverCertificateHashes: [{ algorithm: 'sha-256', value: new Uint8Array(hash) }] });
      await wt.ready;
      const { value: s } = await wt.incomingBidirectionalStreams.getReader().read();
      const r = s.readable.getReader(), w = s.writable.getWriter();
      let buf = new Uint8Array(0);
      const read = async () => {
        for (;;) {
          if (buf.length >= 4) {
            const n = new DataView(buf.buffer, buf.byteOffset).getUint32(0);
            if (buf.length >= 4 + n) { const m = JSON.parse(new TextDecoder().decode(buf.subarray(4, 4 + n))); buf = buf.slice(4 + n); return m; }
          }
          const { value, done } = await r.read();
          if (done) throw new Error('closed');
          buf = concat(buf, value);
        }
      };
      const { nonce, domain } = await read(), id = await identity(), role = 'viewer';
      const sig = await sign(id, 'ds/relay/v1', concat(text(`${domain}\0${role}\0`), unb64(nonce)));
      const m = text(JSON.stringify({ role, host: 'desk', key: b64(await publicKey(id)), sig: b64(sig) })), head = new Uint8Array(4);
      new DataView(head.buffer).setUint32(0, m.length);
      await w.write(concat(head, m));
      return read();
    }, [DIRECT, hash]).catch((e) => { throw new Error(`could not ask over QUIC: ${e.message.split('\n')[0]}`); });
    await c.close();
    assert(!said.ok && said.error.includes(PUBLIC), JSON.stringify(said));
    return said.error;
  });

  // ---- the PIN
  await check('a short PIN is refused, a longer one is saved unreadable', () => {
    assert.throws(() => deskstream(['pin'], '1234\n'), /6 to 64/);
    deskstream(['pin'], '246810\n');
    assert(!readFileSync(join(dir, 'desk/pin'), 'utf8').includes('246810'));
  });
  await check('a paired browser gets nothing without the PIN', async () => {
    const p = await visit(me, '#view=desk');
    await shows(p, 'unlock', 'Unlock desk');
    if (process.env.SHOT) await p.screenshot({ path: process.env.SHOT });
    const lines = share.log.split('is watching').length;
    await sleep(1500);
    assert(await p.evaluate(() => !window.__stats?.shown) && share.log.split('is watching').length === lines);
    await enter(p, '111111');
    await shows(p, 'unlock', 'After 9 more wrong tries');
    assert.equal(viewers()[0].tries, 1);
    await enter(p, '246810');
    await plays(p);
    assert.equal(viewers()[0].tries, 0);
    // Files use a connection of their own.
    await p.mouse.move(640, 5);
    await p.click('#tab-files');
    await until('files', () => p.evaluate(() => document.getElementById('folder').textContent.includes('Deskstream')));
    await p.close();
  });
  await check('a PIN that was changed meanwhile opens nothing', async () => {
    const p = await visit(me, '#view=desk');
    await shows(p, 'unlock', 'Unlock desk');
    deskstream(['pin'], '135790\n');
    await enter(p, '246810');
    await shows(p, 'unlock', 'After 9 more wrong tries');
    await enter(p, '135790');
    await plays(p);
    await p.close();
    deskstream(['pin'], '246810\n');
  });
  await check('files are refused without the PIN', async () => {
    const p = await visit(me, '');
    const said = await p.evaluate(async () => {
      const { identity, machine } = await import('./keys.js');
      const m = await machine('desk'), w = new Worker('worker.js', { type: 'module' });
      const got = new Promise((ok) => { w.onmessage = ({ data }) => ok(data); });
      w.postMessage({ t: 'files', op: 'open', machine: { origin: location.origin, forceTcp: true, identity: await identity(), ...m, unlock: 'made up' } });
      w.postMessage({ t: 'files', op: 'list' });
      return got;
    });
    await p.close();
    assert(said.op === 'problem' && said.text.includes('PIN'), JSON.stringify(said));
  });
  await check('a lost connection comes back without the PIN', async () => {
    const p = await visit(me, '#view=desk');
    await shows(p, 'unlock', 'Unlock desk');
    await enter(p, '246810');
    await plays(p);
    await p.evaluate(() => { window.__stats = null; });
    proxy.server.closeAllConnections();
    for (const s of proxy.sockets) s.destroy();
    await plays(p);
    await p.close();
  });
  await check('a new browser needs the code and the PIN, and guests need neither', async () => {
    const c = await person(), p = await visit(c, (await pairLink()).slice(PUBLIC.length + 1));
    await shows(p, 'unlock', 'Unlock desk');
    // Paired by now, so a reload asks for the PIN only.
    await p.reload();
    await shows(p, 'unlock', 'Unlock desk');
    await enter(p, '246810');
    await plays(p);
    await p.mouse.move(640, 5);
    await p.click('#tab-share');
    await p.click('#share');
    const link = await until('invite', () => p.inputValue('#link'));
    assert(link.startsWith(`${PUBLIC}/#pair=`));
    const g = await visit(await person(), link.slice(PUBLIC.length + 1));
    await plays(g);
    await g.close();
    await c.close();
  });
  await check('ten wrong PINs end the pairing', async () => {
    const p = await visit(me, '#view=desk');
    for (let left = 10; left; left--) {
      await until('a prompt', () => p.evaluate((n) => !document.getElementById('pin-send').disabled && !document.getElementById('unlock').hidden && (n === 10 || document.getElementById('pin-error').textContent.includes(n === 1 ? 'one more' : `${n} more`)), left));
      await enter(p, `wrong-${left}`);
    }
    await shows(p, 'status', 'no longer paired');
    assert(share.log.includes('after too many wrong PINs'));
    await p.goto('about:blank');
    await p.goto(`${PUBLIC}/#view=desk`);
    await shows(p, 'status', 'not paired');
    await p.close();
  });
  await check('without a PIN again, a code is enough', async () => {
    deskstream(['pin', '--remove']);
    const c = await person(), p = await visit(c, (await pairLink()).slice(PUBLIC.length + 1));
    await plays(p);
    await c.close();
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
