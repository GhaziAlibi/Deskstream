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
/** Whom the proxy names as the visitor. */
let visitor = VISITOR;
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
    q.pipe(request({ ...to, method: q.method, path: q.url, headers: { ...q.headers, 'x-forwarded-for': visitor }, agent: false }, (r) => { a.writeHead(r.statusCode, r.headers); r.pipe(a); }).on('error', () => a.destroy()));
  });
  s.on('upgrade', (q, near) => {
    sockets.add(near);
    const far = tls(to, () => {
      far.write(`GET ${q.url} HTTP/1.1\r\n${Object.entries(q.headers).map(([k, v]) => `${k}: ${v}\r\n`).join('')}X-Forwarded-For: ${visitor}\r\n\r\n`);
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
    assert.equal((await ask('POST', '/allowed', '{"list":"stream","add":"127.0.0.1"}')).status, 403);
    assert.equal((await ask('POST', '/allowed', '{"list":"stream","add":"127.0.0.1"}', { Cookie: '__Host-deskstream=9999999999.AAAA' })).status, 403);
  });
  const share = start('deskstream', ['--config', clientToml, 'share'], { HOME: home, XDG_CONFIG_HOME: join(home, '.config') });
  await sleep(4000);
  await check('a computer that is not allowed stays offline', () => assert(!relay.log.includes('desk: online')));

  browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
  const me = await browser.newContext({ ignoreHTTPSErrors: true }), p = await me.newPage();
  /** The addresses on one list, as the page shows them. */
  const shown = (page, list) => page.evaluate((l) => [...document.querySelectorAll('#ips li')].filter((li) => li.querySelector(`input[data-list=${l}]`).checked).map((li) => li.querySelector('.who span').textContent), list);
  const ips = () => shown(p, 'stream');
  const turn = (page, ip, list) => page.locator('#ips li', { hasText: ip }).locator(`input[data-list=${list}]`);
  const listed = (want) => until(`the list ${want}`, async () => JSON.stringify(await ips()) === JSON.stringify(want), 5000).catch(async (e) => { throw new Error(`${e.message}; it is ${await ips()}`); });
  await p.goto(PUBLIC);
  await p.waitForSelector('#login:not([hidden])');
  await check('the list shows only after the login', async () => {
    assert(!await p.isVisible('#nav-access') && !await p.isVisible('#access'));
    await p.fill('#user', USER); await p.fill('#password', PASSWORD); await p.click('#login-send');
    await p.click('#nav-access');
    await p.waitForSelector('#ips li');
    await listed([]);
    assert(!await turn(p, VISITOR, 'watch').isVisible(), 'no browser connects there without direct video');
  });
  await check('one click allows the address the page is open from', async () => {
    assert.match(await p.locator('#ips li').first().innerText(), new RegExp(`${VISITOR.replaceAll('.', '\\.')}\\s+The network you are on now`));
    await turn(p, VISITOR, 'stream').click();
    await listed([VISITOR]);
    assert.deepEqual(JSON.parse((await p.evaluate(() => fetch('allowed').then((r) => r.text())))).stream.ips, [VISITOR]);
  });
  await check('something that is not an address is refused, and says why', async () => {
    await p.fill('#ip', 'my house'); await p.press('#ip', 'Enter');
    await until('the reason', async () => (await p.textContent('#ip-error')).includes('neither an IP address'));
    await listed([VISITOR]);
  });
  await check('an address typed in lets its computer in at once, over QUIC, and no other', async () => {
    await p.fill('#ip', '127.0.0.1'); await p.press('#ip', 'Enter');
    await listed([VISITOR, '127.0.0.1']);
    assert.equal(await p.textContent('#ip-error'), '');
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
    const button = p.locator('#ips li', { hasText: '127.0.0.1' }).locator('button');
    await button.click();
    assert.equal(await button.textContent(), 'Remove?');
    assert.equal((await ips()).length, 2);
    await button.click();
    await listed([VISITOR]);
    assert.equal(await answers('127.0.0.1'), false);
    await until('desk offline', () => relay.log.includes('desk: offline'), 20000);
  });

  // From here on, whoever has logged in may open the computer.
  const all = `${base}only_allowed_ips = true\nlogin_opens = true\ndirect_video = "127.0.0.1:${PORT}"\n${login}`;
  await restart(all);
  await ask('GET', '/config.json').then(async (r) => {
    await check('without a login, nobody learns the address of the server', async () => {
      assert.equal(JSON.parse(r.text).direct, null);
      for (const path of ['/', '/worker.js', '/config.json']) {
        const a = await ask('GET', path);
        assert(!`${JSON.stringify(a.headers)}${path === '/config.json' ? a.text : ''}`.includes(String(PORT)), path);
      }
    });
  });
  share.kill();
  writeFileSync(clientToml, `login_opens = true\n${readFileSync(clientToml, 'utf8')}`);
  const shared = start('deskstream', ['--config', clientToml, 'share'], { HOME: home, XDG_CONFIG_HOME: join(home, '.config') });
  const v = await me.newPage();
  /** Opens the computer and says which way the picture comes. */
  const via = async (page = v) => {
    await page.goto('about:blank');
    await page.goto(`${PUBLIC}/#view=desk`);
    await page.waitForSelector('#viewer:not([hidden])', { timeout: 20000 });
    if (await page.isHidden('#stats')) await page.click('#info');
    return until('the statistics', async () => (await page.textContent('#stats')).match(/([1-9][\d.]*) Mbps over (QUIC|TCP)/)?.[2]);
  };
  const change = (list, what, ip = '127.0.0.1') => v.evaluate((d) => fetch('allowed', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(d) }).then((r) => r.status), { list, [what]: ip });
  const now = (page = v) => page.textContent('#stats').then((t) => t.match(/over (QUIC|TCP)/)?.[1]);
  await v.goto(PUBLIC);
  await check('each address has a switch for streaming and one for watching, each with its own list', async () => {
    await v.click('#nav-access');
    await v.waitForSelector('#ips li');
    const lists = (ip) => v.evaluate(() => fetch('allowed').then((r) => r.json())).then((d) => [d.stream, d.watch].map((l) => l.ips.includes(ip)));
    const is = (want) => until(`switches ${want}`, async () => JSON.stringify(await lists('198.51.100.7')) === JSON.stringify(want), 5000);
    await v.click('#ip-form input[data-list=stream]');
    await v.fill('#ip', '198.51.100.7'); await v.press('#ip', 'Enter');
    await is([false, true]);
    await turn(v, '198.51.100.7', 'stream').click();
    await is([true, true]);
    if (process.env.SHOT) await v.locator('#sec-access').screenshot({ path: process.env.SHOT.replace('.png', '-two.png') });
    // Without any right it stays in view, to give them back.
    await turn(v, '198.51.100.7', 'stream').click();
    await is([false, true]);
    await turn(v, '198.51.100.7', 'watch').click();
    await is([false, false]);
    await until('it says so', async () => (await v.locator('#ips li', { hasText: '198.51.100.7' }).innerText()).includes('No longer allowed'), 5000);
    await turn(v, '198.51.100.7', 'watch').click();
    await is([false, true]);
    assert.equal(await change('watch', 'remove', '198.51.100.7'), 204);
  });
  await check('an address that may only stream: its computer gets in, its browser goes through the proxy', async () => {
    assert.equal(await change('stream', 'add'), 204);
    await until('desk online', () => relay.log.includes('desk: online'), 40000);
    assert.equal(await via(), 'TCP');
    await until('the notice', async () => (await v.textContent('#notice')).includes('No direct connection'), 5000);
    assert.equal(await change('watch', 'add'), 204);
  });
  await check('direct video: an address that is not allowed goes through the proxy, and is told', async () => {
    await v.route('**/config.json', async (route) => {
      const r = await route.fetch(), c = await r.json();
      // Nobody answers there, as for an address that is not on the list.
      await route.fulfill({ response: r, json: { ...c, direct: { ...c.direct, origin: `https://127.0.0.1:${PORT + 7}` } } });
    });
    assert.equal(await via(), 'TCP');
    await until('the notice', async () => (await v.textContent('#notice')).includes('No direct connection'), 5000);
    await v.unroute('**/config.json');
  });
  await check('direct video: an allowed address gets the picture over QUIC', async () => assert.equal(await via(), 'QUIC'));
  await check('direct video: it comes back the same way after the server restarts', async () => {
    await restart(all);
    await until('desk online', () => relay.log.includes('desk: online'), 40000);
    // Not the numbers from before.
    await v.evaluate(() => { window.__stats = null; });
    await until('QUIC again', async () => await v.isVisible('#viewer') && await v.evaluate(() => window.__stats?.fps > 20 && window.__stats.via) === 'QUIC', 30000);
  });
  await check('direct video: the switch on the page turns it off and on again', async () => {
    const flip = async (want) => {
      await v.goto('about:blank'); await v.goto(PUBLIC);
      await v.click('#nav-browser');
      await v.waitForSelector('#direct');
      assert.equal(await v.isChecked('#direct-on'), !want);
      await v.click('#direct');
      assert.equal(await v.isChecked('#direct-on'), want);
      return via();
    };
    assert.deepEqual([await flip(false), await flip(true)], ['TCP', 'QUIC']);
  });
  await check('direct video: it works right after the login, without loading the page again', async () => {
    const other = await browser.newContext({ ignoreHTTPSErrors: true }), q = await other.newPage();
    await q.goto(`${PUBLIC}/#view=desk`);
    await q.waitForSelector('#login:not([hidden])');
    await q.fill('#user', USER); await q.fill('#password', PASSWORD); await q.click('#login-send');
    await q.waitForSelector('#viewer:not([hidden])', { timeout: 20000 });
    await q.click('#info');
    assert.equal(await until('the statistics', async () => (await q.textContent('#stats')).match(/Mbps over (QUIC|TCP)/)?.[1]), 'QUIC');
    await other.close();
  });
  await check('direct video: the direct way asks for the login too', async () => {
    await v.route('**/config.json', async (route) => {
      const r = await route.fetch();
      await route.fulfill({ response: r, json: { ...await r.json(), ticket: '9999999999.AAAA', loginOpens: false } });
    });
    await v.goto('about:blank');
    await v.goto(`${PUBLIC}/#view=desk`);
    await v.waitForSelector('#login:not([hidden])', { timeout: 15000 });
    await v.unroute('**/config.json');
  });
  await check('a guest watches directly from an address on no list, for as long as they are a guest', async () => {
    assert.equal(await change('watch', 'remove'), 204);
    const told = async (from) => JSON.parse((await ask('GET', '/config.json', null, { 'X-Forwarded-For': from })).text).direct;
    const invite = async (old = '') => { const l = await until('invite', async () => { const x = await v.inputValue('#link'); return x !== old && x; }); return l; };
    const guest = async (link, from) => {
      visitor = from;
      const c = await browser.newContext({ ignoreHTTPSErrors: true }), g = await c.newPage();
      await g.goto(link);
      await g.waitForSelector('#viewer:not([hidden])', { timeout: 20000 });
      await g.click('#info');
      const by = await until('the statistics', async () => (await g.textContent('#stats')).match(/([1-9][\d.]*) Mbps over (QUIC|TCP)/)?.[2]);
      return [c, g, by];
    };
    assert.equal(await via(), 'TCP', 'the owner is on no list now');
    await v.click('#tab-share'); await v.click('#share');
    const one = await invite();
    assert.equal(await told('127.0.0.1'), null, 'a link alone tells nothing');
    const [c, g, by] = await guest(one, '127.0.0.1');
    assert.equal(by, 'QUIC');
    assert((await told('127.0.0.1')).origin.endsWith(`:${PORT}`) && await told('203.0.113.50') === null);
    await g.reload();
    await g.waitForSelector('#viewer:not([hidden])', { timeout: 20000 });
    await until('QUIC again', async () => (await g.isHidden('#stats') && await g.click('#info'), await now(g)) === 'QUIC');
    // Another address than the one the picture would go to: through the proxy, without a word.
    await v.click('#invite-new');
    const [c2, g2, by2] = await guest(await invite(one), VISITOR);
    assert.equal(by2, 'TCP');
    assert(await g2.isHidden('#notice'));
    visitor = VISITOR;
    await v.click('#tab-members');
    await v.locator('#guests li').first().locator('button').click();
    await v.locator('#guests li').nth(1).waitFor({ state: 'detached' });
    await v.click('#tab-share'); await v.click('#share-stop');
    for (const x of [g, g2]) await until('sent away', () => x.evaluate(() => /ended your access|stopped sharing/.test(document.getElementById('status').innerText)));
    assert.equal(await told('127.0.0.1'), null, 'not a guest any more');
    await c.close(); await c2.close();
    assert.equal(await change('watch', 'add'), 204);
  });
  await check('taken off the list of those who watch, a browser changes to the proxy at once, and the computer stays', async () => {
    await v.goto('about:blank');
    assert.equal(await via(), 'QUIC');
    const before = relay.log.length;
    assert.equal(await change('watch', 'remove'), 204);
    await until('TCP', async () => await v.isVisible('#viewer') && await now() === 'TCP', 15000);
    assert(!relay.log.slice(before).includes('desk: offline'));
  });
  await check('an address that may only watch: its browser gets in, its computer does not', async () => {
    const before = relay.log.length;
    assert.equal(await change('watch', 'add'), 204);
    assert.equal(await change('stream', 'remove'), 204);
    await until('desk offline', () => relay.log.slice(before).includes('desk: offline'), 10000);
    await until('the computer to say why', () => shared.log.includes('may not stream over a direct connection'), 15000);
    assert.equal(await answers('127.0.0.1'), true);
    assert(!relay.log.slice(before).includes('desk: online'));
  });
  if (process.env.V || failed) console.log('--- second share log\n' + shared.log.slice(-1200));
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
