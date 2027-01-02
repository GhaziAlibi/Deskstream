import * as store from './keys.js';
import { choose, decoding } from './probe.js';
import { cleanCode, fingerprint, pairId, publicKey, unb64 } from './wire.js';

const $ = (id) => document.getElementById(id);
let worker = null;
/** A worker may connect only to what the server allowed when it was loaded, which a login changes. */
function newWorker() {
  worker?.terminate();
  worker = new Worker('worker.js', { type: 'module' });
  worker.onmessage = hear;
  worker.onerror = (e) => status('The viewer stopped', e.message, { retry: () => location.reload() });
}
const send = (t, d = {}, transfer = []) => worker.postMessage({ t, ...d }, transfer);
const params = new URLSearchParams(location.search);
/** `deskstream join` sent this browser here for a code. Not in the hash, which the login of a proxy would lose. */
let joining = params.has('join');
let base, view = null;
/** What the server says of itself. */
async function config() {
  const c = await (await fetch('config.json', { cache: 'no-store', signal: AbortSignal.timeout(8000) })).json(), tcp = params.has('tcp');
  return { certHash: c.certHash, forceTcp: c.tcp || tcp, ticket: c.ticket ?? undefined, locked: c.locked, loginOpens: c.loginOpens, allowed: c.allowed, way: c.way && !tcp, direct: tcp ? null : c.direct, at: Date.now() };
}
/** Asks again when that is older than `age`: a server that restarts can have another certificate, or another address. */
async function fresh(age = 60000) {
  const b = base;
  if (!b || Date.now() - b.at < age) return;
  const now = await config().catch(() => null);
  if (!now || base !== b) return;
  const moved = now.direct && now.direct.origin !== b.direct?.origin;
  Object.assign(b, now);
  if (!moved) return;
  // The worker may still be writing the end of a recording.
  for (let i = 0; recording.on && i < 30; i++) await new Promise((ok) => setTimeout(ok, 100));
  newWorker();
}

// Limits this browser asks for: { height, mbps }, 0 meaning none. Applies to every machine.
const quality = {
  get() { try { return JSON.parse(localStorage.quality ?? '{}'); } catch { return {}; } },
  set(q) { try { localStorage.quality = JSON.stringify(q); } catch {} this.show(); },
  show() {
    const q = this.get();
    // In the viewer, and in the settings of this browser.
    for (const [id, v, unit] of ['', 'set-'].flatMap((at) => [[`${at}height`, q.height ?? 0, 'p'], [`${at}mbps`, q.mbps ?? 0, ' Mbps']])) {
      const s = $(id);
      // A tested value may not be one of the usual ones.
      if (![...s.options].some((o) => +o.value === v)) s.add(new Option(`Up to ${v}${unit}`, v));
      s.value = v;
    }
  },
};

// Whether to get the picture past the proxy, where the server offers that. Applies to every machine.
const direct = {
  get on() { try { return localStorage.direct !== '0'; } catch { return !this.off; } },
  set on(v) { this.off = !v; try { localStorage.direct = v ? '1' : '0'; } catch {} },
};
/** What the worker is to answer when it was asked for the way past the proxy. */
let asked = null;
/** For who came with a link: has the server expect this browser past the proxy, and learns where that is. */
async function findWay(m, secret) {
  const ok = await new Promise((ok) => { asked = ok; send('way', { ...base, direct: null, ...m, secret }); setTimeout(ok, 5000); });
  if (ok && base && !base.direct) await fresh(0);
}
/** What a connection that carries a picture or files needs to know. */
const way = () => ({ ...base, direct: direct.on ? base.direct : null });

// The machine this tab visits as a guest. Kept apart from paired machines, as the access is short
// and a paired machine may have the same name.
const visit = {
  get(name) { try { const m = JSON.parse(sessionStorage.visit ?? 'null'); return m?.name === name ? m : null; } catch { return null; } },
  set(m) { try { m ? sessionStorage.visit = JSON.stringify(m) : sessionStorage.removeItem('visit'); } catch {} },
};

// Machines that this browser may open because it has logged in, by name. The relay lists them. Once
// open, a machine is remembered with its key, so that no other can take its place unnoticed.
const offered = new Map();
/** The machine to open as soon as the relay has listed it. */
let wanted = null;

// What stands for the PIN of a machine when this page connects again. Gone when the page is closed.
const unlocked = new Map();

// ---------------------------------------------------------------- pages

function show(page) {
  // Everything else is for a window.
  if (document.fullscreenElement && (page === 'home' || page === 'login')) document.exitFullscreen().catch(() => {});
  for (const id of ['home', 'status', 'login', 'unlock', 'viewer']) $(id).hidden = id !== page; $('top').hidden = page === 'viewer'; $('nav').hidden = page !== 'home';
  if (page !== 'home') $('logout').hidden = true;
}
/** `busy` shows that something is still going on. `button` is what the one that calls `retry` says. */
function status(title, detail = '', { retry = null, button = 'Try again', busy = false, back = busy || !!retry } = {}) {
  // A screen reader says it again with every change.
  for (const [id, text] of [['status-title', title], ['status-detail', detail]]) if ($(id).textContent !== text) $(id).textContent = text;
  $('retry').hidden = !retry;
  $('retry').textContent = button;
  $('back').hidden = !back || !base;
  $('retry').onclick = retry;
  $('busy').hidden = !busy;
  $('join-code').hidden = $('join-copy').hidden = true;
  show('status');
}
const SECTIONS = { machines: 'Deskstream', recordings: 'Recordings', access: 'Network access', browser: 'This browser' };
/** Shows the part of the first page that the address names. */
function section() {
  const at = location.hash.slice(1), now = at in SECTIONS && !$(`nav-${at}`).hidden ? at : 'machines';
  for (const k in SECTIONS) {
    $(`sec-${k}`).hidden = k !== now;
    if (k === now) $(`nav-${k}`).setAttribute('aria-current', 'page'); else $(`nav-${k}`).removeAttribute('aria-current');
  }
  document.title = now === 'machines' ? 'Deskstream' : `${SECTIONS[now]}, Deskstream`;
  if (now === 'access') access.load();
  if (now === 'recordings') recording.list();
}
/** Puts text on the clipboard, and says so on the button that was clicked. */
const copies = (id, text) => {
  $(id).onclick = async () => {
    try { await navigator.clipboard.writeText(text()); $(id).textContent = 'Copied'; setTimeout(() => $(id).textContent = 'Copy', 2000); }
    catch { $(id).textContent = 'Not allowed'; }
  };
};
/** The next try to get back to a computer: what it does, and when it comes by itself. */
let next = null, again = 0;
function nextTry(go, ms) {
  clearTimeout(again);
  next = go;
  if (go) again = setTimeout(go, ms);
}
addEventListener('online', () => next?.());
const home = () => {
  joining = false;
  params.delete('join');
  history.replaceState(null, '', location.pathname + (params.size ? `?${params}` : ''));
  return start();
};
$('back').onclick = home;
/** What a browser needs that a computer does not know. */
const HOW = 'On that computer, run "deskstream pair" or click "Pair a browser" in its window. Then type the code here.';
const enterCode = async () => {
  await home();
  if ($('home').hidden) return;
  adding = true;
  counted();
  $('code').focus();
};

let starts = 0;
async function start() {
  const turn = ++starts;
  nextTry(null);
  if (view) drop();
  wanted = null;
  finding = false;
  const [kind, value] = location.hash.slice(1).split('=');
  if (!base) {
    if (!self.isSecureContext || !crypto.subtle) return status('Open this page over HTTPS.');
    status('Loading', '', { busy: true });
    const said = await config().catch(() => null);
    if (turn !== starts) return;
    if (!said) return status('The server does not answer', 'Check the connection of this device, and that the server runs.', { retry: start });
    try { base = { origin: location.origin, identity: await store.identity(), ...said }; }
    catch (e) { return status('This browser cannot be used', `It needs Ed25519 keys and storage. (${e.message})`, { retry: () => location.reload() }); }
    newWorker();
  }
  if (kind === 'pair') {
    // Take the secret out of the address bar and history at once.
    history.replaceState(null, '', location.pathname + location.search);
    const [name, hostKey, secret] = value.split('.');
    if (!secret) return status('This pairing link is incomplete', 'Copy the whole link and try again.', { back: true });
    return open({ name, hostKey }, secret);
  }
  if (kind === 'view') {
    const name = decodeURIComponent(value);
    const m = visit.get(name) ?? await store.machine(name) ?? offered.get(name);
    if (turn !== starts) return;
    // Also without a login: the relay lets those return who came with a link.
    if (m) return open(m);
    if (!base.locked && base.loginOpens) {
      wanted = name;
      status(`Looking for ${name}`, '', { busy: true });
      return send('list', base);
    }
    if (!base.locked) return status(`This browser is not paired with ${name}`, HOW, { retry: enterCode, button: 'Enter a code' });
  }
  if (base.locked) return askLogin();
  if (joining) {
    status('Getting a code', '', { busy: true });
    return send('code', base);
  }
  await showHome();
}

/** `why` says what was refused without a login. What the address asks for follows after it. */
function askLogin(why = '') {
  base = null;
  document.title = 'Deskstream';
  $('login-note').textContent = why;
  $('login-error').textContent = '';
  $('login-send').disabled = false;
  show('login');
  $($('user').value ? 'password' : 'user').focus();
}
const post = (path, d = {}) => fetch(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(d) });
$('login-form').onsubmit = async (e) => {
  e.preventDefault();
  for (const id of ['user', 'password']) if (!$(id).value) return $(id).focus();
  $('login-send').disabled = true;
  $('login-error').textContent = '';
  const r = await post('login', { user: $('user').value, password: $('password').value }).catch(() => null);
  $('login-send').disabled = false;
  if (r?.ok) { $('password').value = ''; return start(); }
  $('login-error').textContent = r?.status === 403 ? 'The user or the password is wrong.'
    : r?.status === 429 ? 'Too many wrong tries. Wait 15 minutes, then try again.'
    : 'The server did not accept this. Reload the page and try again.';
  $('password').select();
};
$('logout').onclick = async () => {
  const r = await post('logout').catch(() => null);
  if (!r?.ok) { $('logout').textContent = 'Not logged out. Try again'; return; }
  $('logout').textContent = 'Log out';
  base = null;
  start();
};

async function showHome() {
  const all = await store.machines();
  $('fp').textContent = await fingerprint(await publicKey(base.identity));
  $('machines').replaceChildren(...all.map(machineRow));
  adding = false;
  counted();
  $('logout').hidden = !base.ticket;
  recording.list();
  $('nav-access').hidden = !base.allowed || !base.ticket;
  $('direct-group').hidden = !base.direct;
  $('direct-on').checked = direct.on;
  access.forget();
  show('home');
  section();
  if (all.length || base.loginOpens) send('list', base);
}
/** Keeps the first page true while somebody looks at it. */
async function look() {
  const seen = () => base && !document.hidden && !$('home').hidden && (base.loginOpens || $('machines').children.length);
  if (!seen()) return;
  await fresh();
  if (seen()) send('list', base);
}
setInterval(look, 15000);
$('direct-on').onchange = () => { direct.on = $('direct-on').checked; };
copies('fp-copy', () => $('fp').textContent);
copies('join-command-copy', () => $('join-command').textContent);

// ---------------------------------------------------------------- network access

/** The addresses that may connect directly to a server that is behind a proxy: to stream, and to watch. */
const access = {
  rows: new Map(),  // address -> its row. One that lost its rights stays until the page is left, to give them back.
  forget() {
    this.rows.clear();
    $('ips').replaceChildren();
    $('ips-state').textContent = 'Loading';
    $('ips-state').hidden = false;
    $('ip-error').textContent = '';
  },
  async load() {
    const r = await fetch('allowed', { cache: 'no-store' }).catch(() => null), d = r?.ok ? await r.json() : null;
    $('ips-state').hidden = !!d;
    $('ip-form').hidden = !d;
    if (!d) { $('ips-state').textContent = 'The list could not be loaded. Reload the page.'; $('ips').replaceChildren(); this.rows.clear(); return; }
    const { you, stream, watch } = d;
    $('access').dataset.watch = watch ? 1 : 0;
    $('right-watch').hidden = !watch;
    for (const ip of new Set([you, ...stream.ips, ...(watch?.ips ?? [])])) {
      if (!this.rows.has(ip)) { this.rows.set(ip, this.row(ip, ip === you)); $('ips').append(this.rows.get(ip).li); }
    }
    for (const [ip, row] of this.rows) {
      let wider = false, any = false;
      for (const s of row.switches) {
        const l = d[s.dataset.list], own = !!l?.ips.includes(ip);
        // Allowed as part of a network, which has a row of its own.
        const part = ip === you && !!l && !l.yours && !own;
        s.checked = own || part;
        s.disabled = part;
        wider ||= part;
        any ||= own;
      }
      row.note.textContent = [ip === you ? 'The network you are on now' : '', wider ? 'part of a network below' : ''].filter(Boolean).join(', ') || (any ? '' : 'No longer allowed');
      row.remove.hidden = ip === you;
      row.any = any;
    }
    // The direct address answers only over the one or the other.
    $('access-six').hidden = !(you.includes(':') && base?.direct && !base.direct.origin.includes('['));
    $('access-off').hidden = !watch || !base?.direct || direct.on;
  },
  row(ip, yours) {
    const li = el('li'), note = el('small'), remove = el('button', 'act danger'), addr = el('span', '', ip);
    const calm = () => { delete remove.dataset.sure; remove.replaceChildren(icon('bin')); remove.title = 'Remove'; remove.setAttribute('aria-label', `Remove ${ip}`); };
    const switches = [['stream', 'Stream'], ['watch', 'Watch and control']].map(([list, name]) => {
      const s = el('input', 'switch');
      s.type = 'checkbox';
      s.setAttribute('role', 'switch');
      s.setAttribute('aria-label', `${ip}: ${name.toLowerCase()}`);
      s.dataset.list = list;
      s.onchange = () => this.change([{ list, [s.checked ? 'add' : 'remove']: ip }]);
      return s;
    });
    calm();
    remove.onblur = calm;
    remove.onclick = async () => {
      const row = this.rows.get(ip);
      if (row.any && !remove.dataset.sure) {
        remove.dataset.sure = 1; remove.textContent = 'Remove?'; remove.setAttribute('aria-label', `Really remove ${ip}?`);
        return;
      }
      if (row.any && !await this.change(switches.filter((s) => s.checked).map((s) => ({ list: s.dataset.list, remove: ip })))) return;
      li.remove();
      this.rows.delete(ip);
      $('ip').focus();
    };
    if (yours) li.dataset.you = 1;
    li.append(el('div', 'who', addr, note), ...switches.map((s) => {
      const l = el('label', 'may', s, el('span', '', s.dataset.list === 'stream' ? 'Stream' : 'Watch and control'));
      l.dataset.list = s.dataset.list;
      return l;
    }), remove);
    return { li, note, remove, switches, any: false };
  },
  /** Whether the server took all of them. */
  async change(all) {
    let why = '';
    for (const d of all) {
      const r = await post('allowed', d).catch(() => null);
      if (!r?.ok) { why = r?.status === 422 ? await r.text() : 'The server did not accept this. Reload the page and try again.'; break; }
    }
    $('ip-error').textContent = why;
    await this.load();
    return !why;
  },
};
$('ip-form').onsubmit = async (e) => {
  e.preventDefault();
  const ip = $('ip').value.trim(), lists = [...$('ip-form').querySelectorAll('.switch')].filter((s) => s.checked && s.checkVisibility()).map((s) => s.dataset.list);
  if (ip && !lists.length) $('ip-error').textContent = 'Turn on what this address may do.';
  else if (ip) {
    const ok = await access.change(lists.map((list) => ({ list, add: ip })));
    $('ip').setAttribute('aria-invalid', !ok);
    if (ok) $('ip').value = '';
  }
  $('ip').focus();
};

// ---------------------------------------------------------------- machines

function machineRow(m) {
  const li = document.createElement('li'), go = document.createElement('button'), forget = document.createElement('button');
  const name = el('strong', '', m.name), state = el('span', 'state', 'Checking…'), hint = el('span', 'go', 'Connect');
  name.translate = false;
  go.className = 'machine';
  go.append(name, state, hint);
  go.onclick = () => { location.hash = `view=${encodeURIComponent(m.name)}`; };
  forget.className = 'act forget';
  forget.title = 'Forget';
  const calm = () => { delete forget.dataset.sure; forget.replaceChildren(icon('bin')); forget.setAttribute('aria-label', `Forget ${m.name}`); };
  calm();
  forget.onblur = calm;
  forget.onclick = async () => {
    if (forget.dataset.sure) { await store.forgetMachine(m.name); showHome(); }
    else { forget.dataset.sure = 1; forget.textContent = 'Forget it?'; forget.setAttribute('aria-label', `Really forget ${m.name}?`); }
  };
  li.append(go, forget);
  Object.assign(li, { state, hint, forget, name: m.name, hostKey: m.hostKey });
  return li;
}

/** Whether the panel for a new machine was opened. Without machines it is always there. */
let adding = false;
/** What the first page says and offers, depending on whether there are machines. */
function counted() {
  const none = !$('machines').children.length;
  $('add-panel').hidden = !none && !adding;
  $('add-title').textContent = none ? 'No computers yet' : 'Add a computer';
  $('add').hidden = none;
  $('add').setAttribute('aria-expanded', adding);
  $('join').hidden = !base.loginOpens;
  $('join-command').textContent = `deskstream join ${base.origin}`;
  $('machines').hidden = none;
  $('again').hidden = none && !base.loginOpens;
  $('test').hidden = none;
  if (none) $('online').textContent = '';
}
$('add').onclick = () => {
  adding = !adding;
  counted();
  if (adding && !base.loginOpens) $('code').focus();
};

$('again').onclick = $('again-too').onclick = () => {
  for (const li of $('machines').children) { li.state.textContent = 'Checking…'; li.state.dataset.on = ''; }
  $('online').textContent = 'Checking…';
  send('list', base);
};

/** Whether the page waits for the computer that a code belongs to. */
let finding = false;
$('pair').onsubmit = (e) => {
  e.preventDefault();
  const code = cleanCode($('code').value);
  const ok = code.length === 8;
  $('code-error').textContent = ok ? '' : 'A code has 8 letters and digits.';
  $('code').setAttribute('aria-invalid', !ok);
  if (!ok) return $('code').focus();
  $('code').value = '';
  status('Checking the code', '', { busy: true });
  finding = true;
  send('find', { ...base, code });
};
function onFound({ machine, secret, error }) {
  if (!finding) return;
  finding = false;
  if (error) status('This code did not work', error, { retry: enterCode, back: false }); else open(machine, secret);
}

function onCode({ code, error }) {
  if (!joining) return;
  if (error) return status('There is no code', error, { retry: start });
  status('Add your computer', 'Type this code where "deskstream join" asks for it. It works once, for 10 minutes.', { back: true });
  $('join-code').textContent = code;
  $('join-copy').textContent = 'Copy';
  $('join-code').hidden = $('join-copy').hidden = false;
}
$('join-copy').onclick = async () => {
  try { await navigator.clipboard.writeText($('join-code').textContent); $('join-copy').textContent = 'Copied'; }
  catch { getSelection().selectAllChildren($('join-code')); }
};

/** Refresh rate, from the time between frames. */
const refresh = () => new Promise((ok) => {
  const at = [];
  const f = (t) => {
    at.push(t);
    if (at.length < 40) return requestAnimationFrame(f);
    const gaps = at.slice(1).map((x, i) => x - at[i]).sort((a, b) => a - b);
    ok(Math.round(1000 / gaps[gaps.length >> 1]));
  };
  requestAnimationFrame(f);
});

$('test-run').onclick = () => {
  $('test-run').disabled = true;
  $('test-use').hidden = true;
  $('test-result').textContent = 'Starting';
  send('test', way());
};
async function onTested({ link, error }) {
  $('test-run').disabled = false;
  if (error) { $('test-result').textContent = error; return; }
  const [able, hz] = [await decoding(), await refresh()];
  const pick = choose(link, able);
  const most = Math.max(able.h264, able.hevc);
  $('test-result').replaceChildren(...[
    `Best for this connection: ${pick.height}p with up to ${pick.mbps} Mbps.`,
    `Download: ${link.mbps} Mbps${link.atLimit ? (link.mbps === link.cap ? ', the limit set on the server' : ' or more') : ''}, ${link.loss.toFixed(1)}% loss, over ${link.via}.`,
    most ? `This browser reports smooth decoding up to ${most}p at 120 fps.` : 'This browser does not report smooth decoding at 120 fps, so frames may be skipped.',
    `This screen refreshes at about ${hz} Hz${hz < 110 ? `, so it shows ${hz} frames a second at most` : ''}.`,
  ].map((t, i) => el('span', i ? '' : 'best', t)));
  $('test-use').hidden = false;
  $('test-use').textContent = 'Use these settings';
  $('test-use').onclick = () => { quality.set(pick); $('test-use').textContent = 'Saved for this browser'; };
}

function onList({ hosts, error }) {
  if (hosts && base?.loginOpens) {
    offered.clear();
    for (const h of hosts) offered.set(h.name, { name: h.name, hostKey: h.key });
  }
  if (wanted) {
    const name = wanted, m = offered.get(name);
    wanted = null;
    if (m && !error) return open(m);
    return status(error ? 'The server cannot be reached' : `${name} is not here`, error ?? 'No computer with this name lets this browser in. Start sharing on it, in its window or with "deskstream share start".', { retry: start });
  }
  if (base?.loginOpens && !$('home').hidden) {
    const have = new Set([...$('machines').children].map((li) => li.name));
    for (const m of offered.values()) if (!have.has(m.name)) $('machines').append(machineRow(m));
    counted();
  }
  for (const li of $('machines').children) {
    const h = hosts?.find((x) => x.name === li.name), other = h && h.key !== li.hostKey;
    li.state.textContent = error ? 'Server unreachable' : other ? 'Is another computer now; forget it to see the new one' : h?.online ? 'Online' : 'Offline';
    li.state.dataset.on = h?.online && !other ? 1 : '';
    li.hint.textContent = h?.online && !other ? 'Connect' : 'Try anyway';
    // It would only come back.
    li.forget.hidden = offered.has(li.name) && !other;
  }
  const all = $('machines').children.length, on = $('machines').querySelectorAll('[data-on="1"]').length;
  $('online').textContent = error ? 'The server cannot be reached. Trying again by itself.' : all ? `${on} of ${all} online` : '';
}

addEventListener('hashchange', () => {
  const at = location.hash.slice(1);
  if (at && !(at in SECTIONS)) return start();
  if (!$('home').hidden) return section();
  // Back from a computer, with the button of the browser.
  if (view || (base && !base.locked)) start();
});

// ---------------------------------------------------------------- viewing

// Only what is heard here: recordings keep their sound. Applies to every machine.
const mute = {
  get on() { try { return localStorage.mute === '1'; } catch { return !!this.kept; } },
  set on(v) { this.kept = v; try { localStorage.mute = v ? '1' : '0'; } catch {} this.show(); },
  show() {
    label('mute', this.on ? 'Unmute sound' : 'Mute sound', this.on ? 'silent' : 'sound');
    // Fades within a few milliseconds, as a sudden stop clicks.
    view?.gain?.gain.setTargetAtTime(this.on ? 0 : 1, view.audio.currentTime, 0.005);
    view?.hint?.();
  },
};
$('mute').onclick = () => { mute.on = !mute.on; };
/** Names a button of the bar, also where there is room only for its icon. */
function label(id, text, name) {
  $(id).lastElementChild.textContent = text;
  $(id).title = text + ($(id).dataset.keys ? ` (${$(id).dataset.keys})` : '');
  if (name) $(id).querySelector('use').setAttribute('href', `#i-${name}`);
}

let visits = 0;
/** `more` is what goes on from the connection before this one. */
async function open(m, secret, more) {
  if (view) drop();
  nextTry(null);
  if (more) status(`Reconnecting to ${m.name}`, more.why, { busy: true });
  else status(secret ? `Pairing with ${m.name}` : `Connecting to ${m.name}`, '', { busy: true });
  // A canvas can be handed to a worker only once, so every visit gets a new one.
  const canvas = document.createElement('canvas');
  canvas.id = 'screen';
  $('screen').replaceWith(canvas);
  sharing.reset();
  $('display').hidden = true;
  side.offer([]);
  $('record').hidden = true;
  $('mic').hidden = $('mute').hidden = true;
  $('attention').hidden = $('still').hidden = $('notice').hidden = true;
  lastStats = null;
  over = false;
  if (files.of !== m.name) files.reset();
  view = { id: ++visits, m, secret, canvas, w: 16, h: 9, held: new Set(), releases: 0, chain: Promise.resolve(), input: false, ...more };
  const off = canvas.transferControlToOffscreen();
  const { port1, port2 } = new MessageChannel();
  view.port = port2;
  bind(canvas);
  const v = view;
  await fresh(more ? 0 : 60000);
  if (view === v && base.way && direct.on) await findWay(m, secret);
  if (view === v) send('open', { ...way(), ...m, visit: v.id, secret, unlock: unlocked.get(m.name), quality: quality.get(), canvas: off, sound: port1 }, [off, port1]);
}

async function startSound() {
  if (!view || view.audio) return;
  const v = view;
  const ctx = v.audio = new AudioContext({ sampleRate: 48000, latencyHint: 0 });
  // Browsers keep a page silent until it is clicked or a key is pressed.
  const hint = v.hint = () => { if (view === v) $('sound-hint').hidden = mute.on || ctx.state !== 'suspended'; };
  ctx.onstatechange = hint;
  setTimeout(hint, 500);
  await ctx.audioWorklet.addModule('sound.js');
  const node = new AudioWorkletNode(ctx, 'sound', { outputChannelCount: [2] });
  node.port.onmessage = (e) => { v.heard = e.data; };
  node.port.postMessage({ port: v.port }, [v.port]);
  v.gain = new GainNode(ctx, { gain: mute.on ? 0 : 1 });
  node.connect(v.gain).connect(ctx.destination);
  await ctx.resume();
}

/** Remembers a machine that has just accepted a code or link. False when the visit is over meanwhile. */
async function paired(guest) {
  const v = view, m = { name: v.m.name, hostKey: v.m.hostKey };
  if (!v.secret) {
    if (!guest && offered.has(m.name) && !await store.machine(m.name)) await store.saveMachine(m);
    return view === v;
  }
  v.secret = null;
  if (guest) visit.set(m); else { visit.set(null); await store.saveMachine(m); }
  if (view !== v) return false;
  history.replaceState(null, '', `#view=${encodeURIComponent(m.name)}`);
  return true;
}

function askPin({ left, wrong }) {
  $('unlock-title').textContent = `Unlock ${view.m.name}`;
  $('pin').value = '';
  $('pin').setAttribute('aria-invalid', wrong);
  $('pin-send').disabled = false;
  $('pin-error').textContent = wrong ? `This PIN is wrong. ${left === 1 ? 'After one more wrong try' : `After ${left} more wrong tries`}, this browser is shut out.` : '';
  show('unlock');
  $('pin').focus();
}
$('unlock-form').onsubmit = (e) => {
  e.preventDefault();
  if (!view || !$('pin').value) return $('pin').focus();
  $('pin-send').disabled = true;
  send('pin', { pin: $('pin').value });
  $('pin').value = '';
};
$('unlock-back').onclick = home;

async function hear({ data: d }) {
  // The login has run out, or a link did not replace it.
  if (d.login && d.t !== 'end') return askLogin(d.error);
  if (d.t === 'list') return onList(d);
  if (d.t === 'found') return onFound(d);
  if (d.t === 'way') return asked?.(d.ok);
  if (d.t === 'code') return onCode(d);
  if (d.t === 'testing') { $('test-result').textContent = `Trying ${d.mbps} Mbps`; return; }
  if (d.t === 'tested') return onTested(d);
  if (d.t === 'recording') return recording.hear(d);
  // From one that this page has left.
  if (!view || d.visit !== view.id) return;
  if (d.t === 'pin') {
    if (!await paired(false)) return;
    askPin(d);
  } else if (d.t === 'unlocked') {
    unlocked.set(view.m.name, d.token);
    // Its connection for files began with an earlier one.
    files.reset();
  } else if (d.t === 'info') {
    if (!await paired(d.guest)) return;
    Object.assign(view, { info: d, input: d.input });
    $('name').textContent = d.name || view.m.name;
    $('watch-only').hidden = d.input;
    $('lock').hidden = !d.input;
    // Limits set by a guest would do nothing.
    $('height').hidden = $('mbps').hidden = !!d.guest;
    if (d.files) files.aim(); else files.reset();
    $('record').hidden = !d.record;
    $('mic').hidden = !d.mic;
    $('mute').hidden = !d.audio;
    mute.show();
    $('attention').hidden = !d.attention;
    side.offer([...(d.share ? ['share', 'members'] : []), ...(d.files ? ['files'] : []), ...(d.record ? ['rec'] : []), ...(d.guest ? [] : ['stats'])]);
    if (view.rerecord && d.record) recording.start();
    document.title = d.name || view.m.name;
    show('viewer');
    fit();
    wake();
    unseen();
    const lost = [view.muted && 'your microphone is off', view.unshared && 'sharing with guests has stopped'].filter(Boolean);
    if (lost.length) notice(`The connection was lost, so ${lost.join(' and ')}.`, true);
    if (d.audio) startSound().catch((e) => console.warn(e));
  } else if (d.t === 'size') { view.w = d.w; view.h = d.h; fit(); }
  else if (d.t === 'stats') onStats(d.s);
  else if (d.t === 'clip') {
    view.clip = d.text;
    navigator.clipboard?.writeText(d.text).catch(() => {});
  } else if (d.t === 'notice') notice(d.text, d.bad);
  else if (d.t === 'displays') displays(d);
  else if (d.t === 'sharing') sharing.show(d);
  else if (d.t === 'control') controlled(d.on);
  else if (d.t === 'mic') mic.hear(d);
  else if (d.t === 'invite') sharing.invite(d);
  else if (d.t === 'bye') { send('close'); ended({ bye: d.text, busy: d.busy }); }
  else if (d.t === 'end') ended(d);
}

/** Goes without the picture while nobody can see it, and comes back to it at once. */
let unseenTimer;
function unseen() {
  clearTimeout(unseenTimer);
  const off = document.hidden && !recording.on;
  unseenTimer = setTimeout(() => { if (view?.info) send('pause', { on: off }); }, off ? 3000 : 0);
}

/** A guest was given mouse and keyboard, or no longer has them. */
function controlled(on) {
  if (!on) {
    releaseAll();
    if (document.pointerLockElement) document.exitPointerLock();
  }
  view.input = on;
  $('watch-only').hidden = on;
  $('lock').hidden = !on;
  notice(on ? 'You can use the mouse and keyboard now.' : 'You can only watch now.');
  wake();
}

let noticeTimer;
/** `bad`: something did not work. Stays for as long as it takes to read. */
function notice(text, bad = false) {
  $('notice').firstElementChild.textContent = text;
  $('notice').dataset.bad = bad ? 1 : '';
  $('notice').hidden = false;
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => $('notice').hidden = true, 3000 + 50 * text.length);
}
$('notice').lastElementChild.onclick = () => { $('notice').hidden = true; };

/** Puts away what belongs to this visit. */
function finish() {
  mic.off();
  sharing.reset();
  view.audio?.close();
  $('sound-hint').hidden = true;
  if (document.pointerLockElement) document.exitPointerLock();
  view = null;
}

/** Leaves the computer that is open. */
function drop() {
  send('close');
  finish();
  files.reset();
}

function ended({ error = 'The connection was lost.', login, offline, unpaired, bye, busy }) {
  const { m, secret, info, tries = 0 } = view, guest = !!visit.get(m.name);
  const kept = info ? { unshared: sharing.state?.on && sharing.state.yours, rerecord: recording.on, muted: mic.on } : { unshared: view.unshared, rerecord: view.rerecord, muted: view.muted };
  finish();
  // What it says is meant for those who came with a link.
  if (login) { files.reset(); return askLogin(secret || visit.get(m.name) ? error : ''); }
  // In use through another server. A code that was not used up works later.
  if (busy) {
    files.reset();
    return status(`${m.name} is busy`, bye, { retry: () => open(m, secret) });
  }
  if (bye) {
    files.reset();
    visit.set(null);
    history.replaceState(null, '', location.pathname + location.search);
    document.title = 'Deskstream';
    return status('You can no longer watch', bye, { back: true });
  }
  // Came up once, then dropped: the computer or the network is probably on its way back. When a
  // server or proxy between them restarts, the computer needs some seconds as well. Goes on for as
  // long as it takes, unless it is not let in any more.
  if (info || (tries && !(unpaired && tries >= 6))) {
    const go = () => open(m, null, { ...kept, why: error, tries: info ? 1 : tries + 1 });
    status(`Reconnecting to ${m.name}`, error, { retry: go, busy: true });
    return nextTry(go, info ? 1500 : tries < 6 ? 1500 + 500 * tries : document.hidden ? 60000 : 10000);
  }
  files.reset();
  if (unpaired && secret) return status('This link no longer works', 'Each works once, for 5 minutes, and only while the computer is shared. Ask for a new one.', { back: true });
  if (unpaired && guest) return status(`Cannot show ${m.name}`, 'This browser is not paired with it any more. Ask for a new link.', { back: true });
  if (unpaired) return status(`Cannot show ${m.name}`, `This browser is not paired with it. ${HOW}`, { retry: enterCode, button: 'Enter a code' });
  const retry = () => open(m, secret);
  if (offline) return status(`${m.name} is offline`, guest ? 'Its screen is not shared now.' : 'Start sharing on it, in its window or with "deskstream share start".', { retry });
  status(`Cannot show ${m.name}`, error, { retry });
}

for (const t of ['pointerdown', 'keydown']) addEventListener(t, () => { if (view?.audio?.state === 'suspended') view.audio.resume(); }, true);

/** The same numbers as over the picture, in the sidebar. */
function figures(s) {
  const n = (x, d = 0) => x.toFixed(d), { sound } = s;
  const groups = {
    Picture: { 'Frames per second': n(s.fps), Size: s.size.replace('x', ' × '), Codec: { h264: 'H.264', hevc: 'HEVC', av1: 'AV1' }[s.codec] ?? s.codec, 'Decoding time': `${n(s.decode, 1)} ms`, 'Frames repaired': s.repaired, 'Frames lost': s.lost },
    Connection: { Via: s.via, 'Data rate': `${n(s.mbps, 1)} Mbps`, 'Round trip': `${n(s.rtt)} ms`, Queue: `${n(s.delay)} ms` },
    ...(sound ? { Sound: { Buffer: `${sound.held} ms`, Output: `${n(sound.output)} ms`, 'Packets lost': s.soundLost ?? 0, Gaps: sound.dry } } : {}),
  };
  const box = $('figures'), shape = Object.keys(groups).join();
  // Only the values change, so that text can be selected and nothing flickers.
  if (box.dataset.shape !== shape) {
    box.dataset.shape = shape;
    box.replaceChildren(...Object.entries(groups).flatMap(([title, rows]) => [el('h3', '', title), el('dl', '', ...Object.keys(rows).flatMap((k) => [el('dt', '', k), el('dd')]))]));
  }
  const cells = box.querySelectorAll('dd');
  Object.values(groups).flatMap(Object.values).forEach((v, i) => { const t = String(v); if (cells[i].textContent !== t) cells[i].textContent = t; });
}

let lastStats = null;
function onStats(s) {
  const a = view?.audio, heard = view?.heard;
  if (heard) s.sound = { ...heard, output: ((a.baseLatency ?? 0) + (a.outputLatency ?? 0)) * 1000 };
  lastStats = window.__stats = s;
  $('still').hidden = s.still < 2;
  if (s.still >= 2) $('still').textContent = `No picture for ${Math.floor(s.still)} s, waiting for ${view.m.name}`;
  if (side.visible('stats')) figures(s);
  if ($('stats').hidden) return;
  const n = (x, d = 0) => x.toFixed(d);
  $('stats').textContent = [
    `${n(s.fps)} fps   ${s.size} ${s.codec}`,
    `${n(s.mbps, 1)} Mbps over ${s.via}`,
    `round trip ${n(s.rtt)} ms, queue ${n(s.delay)} ms, decode ${n(s.decode, 1)} ms`,
    `${s.repaired} frames repaired, ${s.lost} lost`,
    ...(s.sound ? [`sound: ${s.sound.held} ms buffer, ${n(s.sound.output)} ms output, ${s.soundLost ?? 0} packets lost, ${s.sound.dry} gaps`] : []),
  ].join('\n');
}

function fit() {
  if (!view) return;
  const { clientWidth: w, clientHeight: h } = $('stage'), k = Math.min(w / view.w, h / view.h);
  view.canvas.style.width = `${Math.round(view.w * k)}px`;
  view.canvas.style.height = `${Math.round(view.h * k)}px`;
}
// Also when the sidebar takes or gives back its room.
new ResizeObserver(fit).observe($('stage'));

// Controls show while the pointer is near the top, and for a moment after connecting.
let hideAt = 0, over = false;
function wake(ms = 3000) {
  hideAt = performance.now() + ms;
  $('bar').dataset.on = 1;
  setTimeout(() => { if (performance.now() >= hideAt - 20 && !over && !$('bar').matches(':focus-within')) $('bar').dataset.on = ''; }, ms);
}
$('bar').addEventListener('pointerenter', () => { over = true; });
$('bar').addEventListener('pointerleave', (e) => { over = false; wake(e.pointerType === 'mouse' ? 800 : 3000); });
$('bar').addEventListener('focusout', () => wake(Math.max(800, hideAt - performance.now())));
new ResizeObserver(() => $('stage').style.setProperty('--bar', `${$('bar').offsetHeight}px`)).observe($('bar'));
let edge = 0;
const offEdge = () => { clearTimeout(edge); edge = 0; };
// On the whole window, as the picture may leave a border at the top.
$('stage').addEventListener('pointermove', (e) => {
  if (document.pointerLockElement || e.pointerType === 'touch') return;
  if (!document.fullscreenElement) { if (e.clientY < 48) wake(1500); return; }
  // There, what is at the top of the other screen has to stay in reach: only the handle brings the
  // controls, or a rest at the very edge.
  if (e.clientY > 2 || e.buttons) offEdge(); else edge ||= setTimeout(() => { edge = 0; wake(1500); }, 300);
});
$('stage').addEventListener('pointerleave', offEdge);
$('handle').onpointerenter = (e) => { if (e.pointerType === 'mouse') wake(1500); };
$('handle').onclick = () => { wake(); $('handle').blur(); };
$('full').onclick = async () => {
  if (document.fullscreenElement) return document.exitFullscreen();
  // All of the page, so that what it says while it reconnects can be read and clicked too.
  await document.documentElement.requestFullscreen({ navigationUI: 'hide' });
  // Lets Alt+Tab, Escape and the like reach the other machine, where the browser allows it.
  navigator.keyboard?.lock?.().catch(() => {});
};
document.addEventListener('fullscreenchange', () => label('full', document.fullscreenElement ? 'Leave full screen' : 'Full screen'));
document.addEventListener('pointerlockchange', () => {
  // What was held may be let go where the page does not hear of it.
  releaseAll();
  if (document.pointerLockElement) notice(document.fullscreenElement && navigator.keyboard?.lock ? 'Hold Escape to get the mouse back, or press Ctrl+Alt+G.' : 'Escape or Ctrl+Alt+G gives the mouse back.');
});
$('lock').onclick = () => view.canvas.requestPointerLock({ unadjustedMovement: true })?.catch?.(() => view.canvas.requestPointerLock());
$('info').onclick = () => { $('stats').hidden = !$('stats').hidden; $('info').setAttribute('aria-pressed', !$('stats').hidden); if (lastStats) onStats(lastStats); };
for (const id of ['height', 'mbps']) $(id).onchange = () => {
  quality.set({ height: +$('height').value, mbps: +$('mbps').value });
  send('quality', { quality: quality.get() });
  $(id).blur();
};
for (const id of ['set-height', 'set-mbps']) $(id).onchange = () => quality.set({ height: +$('set-height').value, mbps: +$('set-mbps').value });
function displays({ list, current }) {
  $('display').replaceChildren(...list.map((d, i) => new Option(`Display ${i + 1}${d.width ? ` (${d.width} × ${d.height})` : ''}`, i)));
  $('display').value = current;
  $('display').hidden = list.length < 2;
}
$('display').onchange = () => { send('display', { id: +$('display').value }); $('display').blur(); };
quality.show();
$('leave').onclick = home;
for (const b of $('bar').querySelectorAll('button')) b.addEventListener('click', () => b.blur());

// ---------------------------------------------------------------- sidebar

const icon = (name) => {
  const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg'), u = document.createElementNS(s.namespaceURI, 'use');
  s.setAttribute('class', 'icon');
  s.setAttribute('aria-hidden', 'true');
  u.setAttribute('href', `#i-${name}`);
  s.append(u);
  return s;
};
const el = (tag, cls, ...kids) => { const e = document.createElement(tag); if (cls) e.className = cls; e.append(...kids); return e; };
/** A button that shows only an icon. */
const act = (name, label, go) => {
  const b = el('button', 'act', icon(name));
  b.setAttribute('aria-label', label);
  b.title = label.split(' ')[0];
  b.onclick = go;
  return b;
};
/** One row of a list: a tile, a title with small print below, and buttons. */
const row = (tile, title, small, ...acts) => {
  const name = el('span', '', title);
  name.title = title;
  return el('li', '', tile, el('div', 'text', name, ...small), el('div', 'acts', ...acts));
};
const KINDS = [['#4fa3e0', 'png jpg jpeg gif webp svg avif heic bmp'], ['#b18cf0', 'mp4 mkv webm mov avi mp3 wav flac ogg opus m4a'], ['#e0a04f', 'zip gz xz zst tar 7z rar iso'], ['#e5775f', 'pdf doc docx odt xls xlsx ods ppt pptx odp']];
const fileTile = (name) => {
  const ext = name.match(/[^.]\.([a-z0-9]{1,8})$/i)?.[1].toLowerCase() ?? '';
  const t = el('span', 'tile', ext && ext.length < 5 ? ext.toUpperCase() : 'FILE');
  const hue = KINDS.find(([, all]) => all.split(' ').includes(ext))?.[0];
  if (hue) t.style.setProperty('--hue', hue);
  t.setAttribute('aria-hidden', 'true');
  return t;
};
const when = (ms) => {
  const d = new Date(ms), today = d.toDateString() === new Date().toDateString();
  // Kept on one line.
  return (today ? `today ${d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}` : d.toLocaleDateString([], { dateStyle: 'medium' })).replace(/\s/g, '\u00a0');
};

const side = {
  tabs: { share: 'share-panel', members: 'members-panel', files: 'files-panel', rec: 'rec-panel', stats: 'stats-panel' },
  offered: [],
  open: false,
  tab: 'share',
  load() {
    try { const s = JSON.parse(localStorage.sidebar); if (s.tab in this.tabs) this.tab = s.tab; this.open = !!s.open; } catch {}
  },
  /** Which tabs this visit has. */
  offer(tabs) {
    this.offered = tabs;
    $('side').hidden = $('side-open').hidden = !tabs.length;
    for (const k in this.tabs) $(`tab-${k}`).hidden = !tabs.includes(k);
    if (tabs.length) this.draw();
  },
  visible(tab) { return this.open && this.current === tab && !$('side').hidden; },
  get current() { return this.offered.includes(this.tab) ? this.tab : this.offered[0]; },
  show(tab) { if (this.offered.includes(tab)) { this.tab = tab; this.set(true); } },
  set(open) {
    this.open = open;
    // Otherwise keys would go on being typed into what is no longer there.
    if (!open && $('side').contains(document.activeElement)) document.activeElement.blur();
    try { localStorage.sidebar = JSON.stringify({ open, tab: this.tab }); } catch {}
    this.draw();
  },
  draw() {
    const { open, current } = this;
    $('side').dataset.open = open ? 1 : '';
    $('side-open').setAttribute('aria-expanded', open);
    $('side-toggle').setAttribute('aria-expanded', open);
    $('side-toggle').lastElementChild.textContent = open ? 'Collapse' : 'Open';
    for (const k in this.tabs) {
      const on = k === current;
      $(this.tabs[k]).hidden = !on;
      $(`tab-${k}`).setAttribute('aria-selected', open && on);
      $(`tab-${k}`).tabIndex = on ? 0 : -1;
    }
    if (open && current === 'files') files.tell('list');
    if (open && current === 'rec') recording.list();
    if (open && current === 'stats' && lastStats) figures(lastStats);
  },
};
side.load();
for (const k in side.tabs) $(`tab-${k}`).onclick = () => { if (side.visible(k)) side.set(false); else side.show(k); };
$('tabs').onkeydown = (e) => {
  const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (!step) return;
  e.preventDefault();
  const all = side.offered, k = all[(all.indexOf(side.current) + step + all.length) % all.length];
  side.show(k);
  $(`tab-${k}`).focus();
};
for (const id of ['side-toggle', 'side-open']) $(id).onclick = () => side.set(!side.open);

// ---------------------------------------------------------------- sharing with guests

const sharing = {
  state: null,   // last 'sharing' message
  numbers: new Map(),
  reset() {
    this.state = null;
    this.numbers.clear();
    this.link(null);
    this.draw([]);
  },
  draw(rows) {
    const { state: s } = this, watching = s?.guests?.filter((g) => g.watching).length ?? 0;
    $('share-badge').hidden = $('share-on').hidden = !s?.on;
    $('share-off').hidden = !!s?.on;
    $('members-count').textContent = watching || '';
    $('guests').replaceChildren(...rows);
    $('no-guests').hidden = rows.length > 0;
    $('control-note').hidden = !rows.length || !s?.control;
    $('no-guests-text').textContent = s?.on ? 'Nobody has joined yet. Send someone the invite link.' : 'Nobody else can watch now.';
  },
  show(s) {
    const was = this.state?.on;
    this.state = s;
    if (!s.on) {
      this.numbers.clear();
      this.link(null);
      this.draw([]);
      if (was) notice('Sharing has stopped.');
      return;
    }
    if (this.secret) {
      const secret = this.secret;
      pairId(unb64(secret)).then((id) => { if (this.secret === secret && !s.links.includes(id)) this.link(null); });
    }
    const watching = s.guests.filter((g) => g.watching).length;
    $('share-badge').textContent = `${s.yours ? 'You are sharing' : 'Shared with guests'}: ${watching} watching`;
    $('share-title').textContent = s.yours ? 'You are sharing' : 'Shared with guests';
    $('share-by').textContent = s.yours ? `${s.control ? 'Guests only watch, unless you give them control under Members.' : 'Guests can watch but not control.'} Sharing stops when you close this page.` : 'Another of your browsers started sharing. It stops when that one leaves.';
    const rows = s.guests.map((g) => {
      if (!this.numbers.has(g.fingerprint)) this.numbers.set(g.fingerprint, Math.max(0, ...this.numbers.values()) + 1);
      const n = this.numbers.get(g.fingerprint), name = `Guest ${n}`, tile = el('span', 'tile round', String(n));
      tile.dataset.on = g.watching ? 1 : 0;
      const kick = el('button', 'danger', 'Kick');
      kick.setAttribute('aria-label', `Kick ${name}`);
      kick.onclick = () => { kick.disabled = true; send('kick', { guest: g.fingerprint }); };
      const print = el('small', 'print', g.fingerprint);
      print.title = 'Fingerprint of their browser';
      const li = row(tile, name, [el('small', '', `${!g.watching ? 'Not connected' : g.control ? 'Watching and controlling' : 'Watching'}, joined ${when(g.added * 1000)}`), print], kick);
      if (s.control) {
        const on = el('input', 'switch');
        on.type = 'checkbox';
        on.id = `control-${n}`;
        on.setAttribute('role', 'switch');
        on.setAttribute('aria-label', `${name}: mouse and keyboard`);
        on.checked = g.control;
        // Shows what the machine says, which it does in a moment.
        on.onchange = () => { on.disabled = true; send('control', { guest: g.fingerprint, on: on.checked }); };
        li.append(el('label', 'give', el('span', '', 'Mouse and keyboard'), on));
      }
      return li;
    });
    const at = document.activeElement?.id;
    this.draw(rows);
    // The list is made anew.
    if (at?.startsWith('control-')) $(at)?.focus();
  },
  invite({ secret, secs }) {
    if (!view || !this.state?.on) return;
    const { name, hostKey } = view.m;
    this.link(`${location.origin}/#pair=${name}.${hostKey}.${secret}`, secs);
    this.secret = secret;
  },
  link(url, secs) {
    clearInterval(this.timer);
    this.secret = null;
    $('invite').hidden = !url;
    $('no-invite').hidden = !!url;
    $('link').value = url ?? '';
    $('copy').textContent = 'Copy';
    if (!url) return;
    const end = performance.now() + secs * 1000;
    const tick = () => {
      const left = Math.ceil((end - performance.now()) / 1000);
      if (left <= 0) return this.link(null);
      $('invite-bar').max = secs;
      $('invite-bar').value = left;
      $('invite-left').textContent = `For one person. Expires in ${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')} if unused.`;
    };
    this.timer = setInterval(tick, 1000);
    tick();
  },
};
$('share').onclick = () => { send('share', { on: true }); send('invite'); };
$('share-badge').onclick = () => { if (side.visible('members')) side.set(false); else side.show('members'); $('share-badge').blur(); };
$('to-share').onclick = () => side.show('share');
$('share-stop').onclick = () => send('share', { on: false });
$('invite-new').onclick = () => send('invite');
$('link').onfocus = () => $('link').select();
$('copy').onclick = async () => {
  try { await navigator.clipboard.writeText($('link').value); $('copy').textContent = 'Copied'; } catch { $('link').focus(); }
};

// ---------------------------------------------------------------- files

const size = (n) => {
  const i = n < 1000 ? 0 : Math.min(4, Math.floor(Math.log10(n) / 3));
  return `${(n / 1000 ** i).toFixed(i && n / 1000 ** i < 10 ? 1 : 0)} ${['B', 'kB', 'MB', 'GB', 'TB'][i]}`;
};

const files = {
  worker: null,
  of: null,          // the machine it is connected to
  rows: new Map(),   // id -> what the panel shows of a transfer
  last: 0,
  reset() {
    this.worker?.terminate();
    this.worker = this.of = null;
    this.rows.clear();
    $('transfers').replaceChildren();
    $('files').replaceChildren();
    $('folder').textContent = '';
    $('drop').hidden = true;
    $('no-files-text').textContent = 'Loading';
    $('no-files').hidden = false;
    this.count();
  },
  /** Where it connects, which can change while the page is open. */
  aim() { this.worker?.postMessage({ t: 'files', op: 'open', machine: { ...way(), name: view.m.name, hostKey: view.m.hostKey, unlock: unlocked.get(view.m.name) } }); },
  tell(op, d = {}) {
    if (!this.worker) {
      // Apart from the picture's worker, so that neither waits for the other.
      const w = this.worker = new Worker('worker.js', { type: 'module' });
      w.onmessage = ({ data }) => { if (this.worker === w) this.hear(data); };
      w.onerror = () => { if (this.worker === w) this.hear({ op: 'problem', text: 'Files cannot be shown. Reload the page.' }); };
      this.of = view.m.name;
      this.aim();
    }
    this.worker.postMessage({ t: 'files', op, ...d });
  },
  busy() { return [...this.rows.values()].some((r) => r.active); },
  count() { $('files-count').textContent = [...this.rows.values()].filter((r) => r.active).length || ''; },
  row(name, what) {
    const id = ++this.last;
    const bar = el('progress'), more = el('small', '', 'Waiting');
    more.setAttribute('role', 'status');
    const stop = act('close', `Cancel ${name}`, () => { if (r.active) this.tell('cancel', { id }); else { li.remove(); this.rows.delete(id); } });
    const li = row(fileTile(name), name, [more], stop), r = { li, bar, more, stop, what, name, active: true, since: null };
    li.append(bar);
    this.rows.set(id, r);
    $('transfers').prepend(li);
    this.count();
    return id;
  },
  upload(list) {
    if (!list.length) return;
    side.show('files');
    for (const file of list) this.tell('put', { id: this.row(file.name, 'Uploading'), file });
  },
  async download({ name, size }) {
    let handle;
    // Straight to disk where the browser can, for what may not fit in its own storage.
    if (size > 1e9 && self.showSaveFilePicker) {
      try { handle = await showSaveFilePicker({ suggestedName: name }); } catch (e) { if (e.name === 'AbortError') return; }
    }
    this.tell('get', { id: this.row(name, 'Downloading'), name, handle });
  },
  hear(d) {
    if (d.op === 'list') return this.list(d);
    if (d.op === 'problem') { $('no-files-text').textContent = d.text; $('no-files').hidden = false; $('files').replaceChildren(); return; }
    const r = this.rows.get(d.id);
    if (!r) return;
    if (d.op === 'progress') {
      r.since ??= [performance.now(), d.got];
      const secs = (performance.now() - r.since[0]) / 1000;
      r.bar.max = d.size || 1;
      r.bar.value = d.got;
      r.more.textContent = `${r.what}, ${size(d.got)} of ${size(d.size)}${secs > 1 ? `, ${size((d.got - r.since[1]) / secs).replace(' ', '\u00a0')}/s` : ''}`;
      return;
    }
    r.active = false;
    r.bar.remove();
    this.count();
    r.stop.title = 'Clear';
    r.stop.setAttribute('aria-label', `Clear ${r.name}`);
    if (d.op === 'failed') { r.more.textContent = d.text; return; }
    if (d.blob) save(d.blob, r.name);
    r.more.textContent = r.what === 'Downloading' ? 'Downloaded' : d.name === r.name ? 'Uploaded' : `Uploaded as ${d.name}`;
    if (r.what === 'Uploading' && side.visible('files')) this.tell('list');
  },
  list({ folder, list }) {
    $('folder').textContent = `Kept in ${folder} on ${view?.m.name ?? this.of}`;
    $('files').replaceChildren(...list.map((f) => row(fileTile(f.name), f.name, [el('small', '', `${size(f.size)}, ${when(f.modified * 1000)}`)],
      act('down', `Download ${f.name}`, () => this.download(f)))));
    $('no-files-text').textContent = 'No files yet. Upload some, or drop them on the picture.';
    $('no-files').hidden = list.length > 0;
  },
};
$('files-reload').onclick = () => files.tell('list');
$('upload').onclick = () => $('pick').click();
$('pick').onchange = () => { files.upload([...$('pick').files]); $('pick').value = ''; };
const carriesFiles = (e) => e.dataTransfer?.types.includes('Files');
// Everywhere, as the browser would otherwise leave the page to show a dropped file.
addEventListener('dragover', (e) => {
  if (!carriesFiles(e)) return;
  e.preventDefault();
  const ok = !$('viewer').hidden && view?.info?.files;
  e.dataTransfer.dropEffect = ok ? 'copy' : 'none';
  $('drop').hidden = !ok;
});
addEventListener('dragleave', (e) => { if (!e.relatedTarget) $('drop').hidden = true; });
addEventListener('drop', (e) => {
  if (!carriesFiles(e)) return;
  e.preventDefault();
  $('drop').hidden = true;
  if ($('viewer').hidden || !view?.info?.files) return;
  const items = [...e.dataTransfer.items].filter((i) => i.kind === 'file');
  const plain = items.filter((i) => !i.webkitGetAsEntry?.()?.isDirectory);
  if (plain.length < items.length) notice('Folders cannot be uploaded. Pack them into an archive first.', true);
  files.upload(plain.map((i) => i.getAsFile()).filter(Boolean));
});
addEventListener('beforeunload', (e) => {
  // Ctrl+W closes this page, though it was meant for the other computer. Browsers keep it for themselves.
  const typed = ctrl.waiting || ['ControlLeft', 'ControlRight', 'MetaLeft', 'MetaRight'].some((k) => view?.held.has(KEYS[k]));
  if (typed) releaseAll();
  if (files.busy() || recording.on || typed) e.preventDefault();
});

// ---------------------------------------------------------------- microphone

const mic = {
  on: false,
  turn: 0,
  async start() {
    const v = view, turn = ++this.turn, over = () => this.turn !== turn || view !== v;
    this.on = true;
    this.show();
    let stream, ctx;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
      ctx = new AudioContext({ sampleRate: 48000, latencyHint: 'interactive' });
      await ctx.audioWorklet.addModule('mic.js');
      // Turned off, or even on again, while the browser was asking. Or left.
      if (over()) { stream.getTracks().forEach((t) => t.stop()); ctx.close(); return; }
      const node = new AudioWorkletNode(ctx, 'mic', { numberOfOutputs: 0 }), { port1, port2 } = new MessageChannel();
      node.port.postMessage({ port: port1 }, [port1]);
      ctx.createMediaStreamSource(stream).connect(node);
      this.used = { stream, ctx, node };
      // Unplugged, or permission taken back.
      stream.getAudioTracks()[0].onended = () => { if (this.used?.stream === stream) this.stop('The microphone is gone.'); };
      send('mic', { on: true, port: port2 }, [port2]);
      await ctx.resume();
    } catch (e) {
      stream?.getTracks().forEach((t) => t.stop());
      if (this.used?.ctx !== ctx) ctx?.close();
      if (over()) return;
      this.stop({ NotAllowedError: 'This browser does not allow the microphone. Change it in the settings of this page.', NotFoundError: 'There is no microphone.' }[e.name] ?? `The microphone cannot be used. ${e.message}`);
    }
  },
  /** Stops listening here. */
  off() {
    this.on = false;
    this.turn++;
    this.used?.stream.getTracks().forEach((t) => t.stop());
    this.used?.ctx.close();
    this.used = null;
    this.show();
  },
  stop(why) {
    if (this.used) send('mic', { on: false });
    this.off();
    if (why) notice(why, true);
  },
  hear(d) {
    if (d.failed) this.stop(d.failed);
    // Only one speaks at a time, and the last one to ask does.
    else if (d.on && !d.yours && this.used) { this.stop(); notice('Another of your browsers uses its microphone now.'); }
  },
  show() {
    label('mic', this.on ? 'Microphone on' : 'Microphone');
    $('mic').setAttribute('aria-pressed', this.on);
    $('mic-badge').hidden = !this.on;
  },
};
$('attention').onclick = () => send('attention');
$('mic').onclick = () => { if (mic.on) mic.stop(); else mic.start(); };

// ---------------------------------------------------------------- recording

const save = (blob, name) => {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 60000);
};

const recording = {
  on: false,
  // size: the height to encode at, or 0 to keep the video as it comes
  settings: { size: 720, fps: 60, quality: 'high' },
  load() {
    try { Object.assign(this.settings, JSON.parse(localStorage.recording ?? '{}')); } catch {}
    this.show();
  },
  show() {
    for (const k in this.settings) {
      const s = $(`rec-${k}`);
      s.value = this.settings[k];
      // Not one of the choices any more.
      if (s.selectedIndex < 0) { s.selectedIndex = 0; this.settings[k] = k === 'quality' ? s.value : +s.value; }
      s.disabled = this.on || (k !== 'size' && !this.settings.size);
    }
    $('rec-hint').hidden = this.settings.size > 0;
    $('rec-start').textContent = this.on ? 'Stop recording' : 'Record';
    label('record', $('rec-start').textContent);
    $('record').setAttribute('aria-pressed', this.on);
    $('rec-start').classList.toggle('primary', !this.on);
  },
  memory: new Map(),  // name -> Blob, where the browser has no storage for them
  start() {
    this.on = true;
    this.since = null;
    this.now = new Set();
    this.show();
    $('rec-note').textContent = '';
    send('record', { on: true, name: view.m.name, ...this.settings });
    clearInterval(this.timer);
    this.timer = setInterval(() => this.tick(), 500);
    this.tick();
    unseen();
  },
  tick() {
    const s = this.since === null ? null : Math.floor((performance.now() - this.since) / 1000);
    $('rec-badge').textContent = s === null ? 'Starting to record' : `Recording ${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
    $('rec-badge').hidden = false;
  },
  hear(d) {
    if (d.op === 'as it comes') notice('This browser cannot encode video, so the recording keeps the size and quality of the stream.');
    else if (d.op === 'started') { this.since = performance.now(); this.tick(); }
    else if (d.op === 'file') {
      if (d.blob) this.memory.set(d.name, d.blob);
      this.now.add(d.name);
    } else if (d.op === 'stopped') this.stopped(d.error);
  },
  async stopped(error) {
    this.on = false;
    clearInterval(this.timer);
    $('rec-badge').hidden = true;
    this.show();
    unseen();
    const made = this.now;
    this.now = new Set();
    if (error) notice(`Recording has stopped. ${error}`, true);
    else if (!made.size) notice('Nothing was recorded.');
    if (made.size) {
      // Browsers allow one download without asking. The list has the rest.
      if (made.size === 1) for (const f of await this.all()) if (made.has(f.name)) save(f.file, f.name);
      $('rec-note').textContent = `${made.size === 1 ? 'The recording was sent to your downloads.' : `This recording has ${made.size} files, as the picture changed its size. Save each one.`} Recordings also stay in this browser until you delete them.`;
      if (view && !$('viewer').hidden) side.show('rec');
    }
    await this.list();
  },
  async folder() { return (await navigator.storage.getDirectory()).getDirectoryHandle('recordings'); },
  /** Also finds what an earlier visit left, for example when the browser was cut short. */
  async all() {
    const out = [...this.memory].map(([name, file]) => ({ name, file }));
    try { for await (const [name, h] of (await this.folder()).entries()) out.push({ name, file: await h.getFile() }); } catch {}
    const key = (f) => f.name.replace(/\.mp4$/, ''); // so that "part 2" comes after the first
    return out.filter((f) => f.file.size).sort((a, b) => key(b).localeCompare(key(a), undefined, { numeric: true }));
  },
  async list() {
    const all = await this.all();
    for (const ul of document.querySelectorAll('.recordings')) ul.replaceChildren(...all.map(({ name, file }) => {
      const tile = el('span', 'tile', icon('film'));
      tile.style.setProperty('--hue', '#b18cf0');
      const del = act('bin', `Delete ${name}`, async () => {
        if (!del.dataset.sure) { del.dataset.sure = 1; del.textContent = 'Delete?'; return; }
        try { if (!this.memory.delete(name)) await (await this.folder()).removeEntry(name); } catch { del.textContent = 'In use'; return; }
        this.list();
      });
      del.classList.add('danger');
      return row(tile, name.replace(/\.mp4$/, ''), [el('small', '', `${size(file.size)}, MP4`)], act('down', `Save ${name}`, () => save(file, name)), del);
    }));
    $('no-saved').hidden = $('no-recs').hidden = all.length > 0;
  },
};
$('record').onclick = $('rec-start').onclick = () => { if (recording.on) send('record', { on: false }); else recording.start(); };
for (const k in recording.settings) $(`rec-${k}`).onchange = (e) => {
  recording.settings[k] = k === 'quality' ? e.target.value : +e.target.value;
  try { localStorage.recording = JSON.stringify(recording.settings); } catch {}
  recording.show();
};
recording.load();

// ---------------------------------------------------------------- input

// KeyboardEvent.code -> Linux evdev key code. Physical positions, so any layout works.
const KEYS = {};
const seq = (first, names) => names.split(' ').forEach((n, i) => { KEYS[n] = first + i; });
seq(1, 'Escape Digit1 Digit2 Digit3 Digit4 Digit5 Digit6 Digit7 Digit8 Digit9 Digit0 Minus Equal Backspace Tab KeyQ KeyW KeyE KeyR KeyT KeyY KeyU KeyI KeyO KeyP BracketLeft BracketRight Enter ControlLeft KeyA KeyS KeyD KeyF KeyG KeyH KeyJ KeyK KeyL Semicolon Quote Backquote ShiftLeft Backslash KeyZ KeyX KeyC KeyV KeyB KeyN KeyM Comma Period Slash ShiftRight NumpadMultiply AltLeft Space CapsLock F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 NumLock ScrollLock Numpad7 Numpad8 Numpad9 NumpadSubtract Numpad4 Numpad5 Numpad6 NumpadAdd Numpad1 Numpad2 Numpad3 Numpad0 NumpadDecimal');
seq(86, 'IntlBackslash F11 F12 IntlRo');
seq(96, 'NumpadEnter ControlRight NumpadDivide PrintScreen AltRight');
seq(102, 'Home ArrowUp PageUp ArrowLeft ArrowRight End ArrowDown PageDown Insert Delete');
seq(113, 'AudioVolumeMute AudioVolumeDown AudioVolumeUp');
Object.assign(KEYS, { KanaMode: 93, Convert: 92, NonConvert: 94, NumpadEqual: 117, Pause: 119, NumpadComma: 121, IntlYen: 124, MetaLeft: 125, MetaRight: 126, ContextMenu: 127, OSLeft: 125, OSRight: 126 });

const bytes = (type, ...vals) => {
  const b = new Uint8Array(1 + vals.length * 2), v = new DataView(b.buffer);
  b[0] = type;
  vals.forEach((x, i) => v.setInt16(1 + i * 2, x));
  return b;
};
const emit = (b, fast = false) => { if (view?.input) send('input', { b, fast }); };
const letGo = () => { ctrl.forget(); if (view?.held.size) { view.held.clear(); emit(Uint8Array.of(6)); } };
/** For when the page may not hear of these keys again. So those that wait behind a paste must not go down after it. */
const releaseAll = () => { if (view) view.releases++; letGo(); };

/**
 * Windows reports AltGr as left Ctrl and then right Alt, and Ctrl+AltGr types nothing on Linux.
 * So left Ctrl waits a moment there, and is dropped when AltGr follows.
 */
const ctrl = {
  windows: /Windows/.test(navigator.userAgent),
  waiting: null, // the event of a left Ctrl not passed on yet
  at: -1e9, // when left Ctrl last went down
  down: false, // whether the machine was told
  forget() { clearTimeout(this.timer); this.waiting = null; this.down = false; },
  /** Passes on a Ctrl that waits, before whatever comes next. */
  flush() {
    const e = this.waiting;
    if (!e) return;
    clearTimeout(this.timer);
    this.waiting = null;
    this.down = true;
    pass(e, true);
  },
  /** Whether this took care of the event. */
  takes(e, down) {
    if (!this.windows) return false;
    if (e.code === 'ControlLeft') {
      if (down && !this.down) {
        if (!this.waiting) {
          this.waiting = e;
          this.at = e.timeStamp;
          this.timer = setTimeout(() => this.flush(), 10);
        }
        return true;
      }
      if (down) return false;
      this.flush();
      const was = this.down;
      this.down = false;
      return !was;
    }
    if (down && e.code === 'AltRight' && e.key === 'AltGraph' && e.timeStamp - this.at < 10) {
      // The timer can win when the page is busy. Then the machine has to let go again.
      if (this.down) { pass(new KeyboardEvent('keyup', { code: 'ControlLeft' }), false); this.down = false; }
      clearTimeout(this.timer);
      this.waiting = null;
    }
    this.flush();
    return false;
  },
};

function position(e) {
  const r = view.canvas.getBoundingClientRect();
  const f = (v, from, size) => Math.round(Math.min(1, Math.max(0, (v - from) / size)) * 65535);
  return [f(e.clientX, r.left, r.width), f(e.clientY, r.top, r.height)];
}
const u16 = (x) => (x > 32767 ? x - 65536 : x);

function bind(c) {
  const locked = () => document.pointerLockElement === c;
  const relative = (e) => { const x = Math.round(e.movementX), y = Math.round(e.movementY); if (locked() && (x || y)) emit(bytes(2, x, y), true); };
  if ('onpointerrawupdate' in c) c.addEventListener('pointerrawupdate', relative);
  c.addEventListener('pointermove', (e) => {
    // Only the first button down and the last one up have events of their own. Those between come as moves.
    if (e.button >= 0) button(e, e.buttons & [1, 4, 2, 8, 16][e.button] ? 1 : 0);
    if (locked()) { if (!('onpointerrawupdate' in c)) relative(e); return; }
    emit(bytes(1, ...position(e).map(u16)), true);
  });
  const button = (e, down) => {
    e.preventDefault();
    ctrl.flush();
    const pos = locked() ? [] : position(e);
    const b = new Uint8Array(3 + pos.length * 2), v = new DataView(b.buffer);
    b[0] = 3; b[1] = e.button; b[2] = down;
    pos.forEach((p, i) => v.setUint16(3 + i * 2, p));
    view.held[down ? 'add' : 'delete'](`b${e.button}`);
    emit(b);
  };
  c.addEventListener('pointerdown', (e) => { document.activeElement?.blur(); if (!locked()) c.setPointerCapture(e.pointerId); button(e, 1); });
  c.addEventListener('pointerup', (e) => button(e, 0));
  c.addEventListener('pointercancel', releaseAll);
  c.addEventListener('contextmenu', (e) => e.preventDefault());
  c.addEventListener('wheel', (e) => {
    e.preventDefault();
    ctrl.flush();
    // wheelDelta counts 120 per notch, whatever pixel distance the browser made of it.
    const px = e.deltaMode ? 40 : 1.2;
    const clamp = (x) => Math.max(-32000, Math.min(32000, Math.round(x)));
    emit(bytes(4, clamp(-(e.wheelDeltaX ?? -e.deltaX * px)), clamp(-(e.wheelDeltaY ?? -e.deltaY * px))));
  }, { passive: false });
}

/** What the browser is about to paste. Its paste event needs no permission, unlike reading the clipboard. */
let pasted = null;
addEventListener('paste', (e) => {
  if (!pasted) return;
  e.preventDefault();
  pasted(e.clipboardData?.getData('text/plain') ?? '');
});
const pasting = () => new Promise((ok) => {
  const done = (t) => { clearTimeout(timer); if (pasted === done) pasted = null; ok(t); };
  // No event comes where these keys do not paste, such as Ctrl+V on a Mac.
  const timer = setTimeout(async () => done(await navigator.clipboard?.readText().catch(() => null)), 150);
  pasted = done;
});

/** With Ctrl+Alt, as in `deskstream-view`. */
const SHORTCUTS = {
  KeyF: () => $('full').click(),
  KeyG: () => { if (document.pointerLockElement) document.exitPointerLock(); else if (!$('lock').hidden) $('lock').click(); },
  KeyD: () => { const s = $('display'); if (!s.hidden) { s.value = (+s.value + 1) % s.options.length; s.onchange(); } },
  KeyS: () => $('info').click(),
  KeyQ: () => home(),
};

function key(e, down) {
  if (!view || $('viewer').hidden) return;
  const code = KEYS[e.code], away = e.target.closest?.('select, #side, #bar');
  // AltGr looks the same on Windows, and types letters.
  if (down && !away && e.ctrlKey && e.altKey && !e.shiftKey && !e.metaKey && !e.getModifierState('AltGraph') && SHORTCUTS[e.code]) {
    e.preventDefault();
    if (!e.repeat) { releaseAll(); SHORTCUTS[e.code](); }
    return;
  }
  if (!view.input || !code) return;
  // What was pressed on the picture is let go there too, wherever the focus is by then.
  if (away && (down || !view.held.has(code))) return;
  const paste = down && !e.repeat && e.code === 'KeyV' && (e.ctrlKey || e.metaKey) && !e.getModifierState('AltGraph') && view.info?.clipboard;
  // The browser has to act on the keys that paste, or it sends no paste event.
  if (!paste) e.preventDefault();
  if (!ctrl.takes(e, down)) pass(e, down, paste);
}

function pass(e, down, paste = false) {
  const v = view, code = KEYS[e.code];
  if (!v) return;
  const { releases } = v;
  const go = () => {
    if (down && (view !== v || v.releases !== releases)) return;
    const b = new Uint8Array(4);
    new DataView(b.buffer).setUint16(1, code);
    b[0] = 5;
    b[3] = down ? (e.repeat ? 2 : 1) : 0;
    v.held[down ? 'add' : 'delete'](code);
    emit(b);
    // macOS never reports the release of keys that were held together with Command.
    if (!down && e.code.startsWith('Meta')) letGo();
  };
  if (!paste && !v.busy) return go();
  // Hand over the clipboard first; later keys wait their turn behind it.
  v.busy = (v.busy ?? 0) + 1;
  const text = paste && pasting();
  v.chain = v.chain.then(async () => {
    if (paste) {
      const t = await text;
      if (t?.length >= 200000) {
        // Without the key: it would paste what was copied before.
        if (view === v) notice(`This text is too long to paste. It has ${t.length.toLocaleString()} characters, and 200,000 is the limit.`, true);
        v.busy--;
        return;
      }
      if (t && t !== v.clip) {
        v.clip = t;
        send('clip', { text: t });
        await new Promise((r) => setTimeout(r, 120));
      }
    }
    go();
    v.busy--;
  });
}
addEventListener('keydown', (e) => key(e, true));
addEventListener('keyup', (e) => key(e, false));
addEventListener('blur', releaseAll);
document.addEventListener('visibilitychange', () => {
  unseen();
  if (document.hidden) return releaseAll();
  next?.();
  look();
});

start();
