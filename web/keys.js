// This browser's identity and the machines it is paired with. The private key is stored as a
// non-extractable CryptoKey: script can use it but never read it.

const open = () => new Promise((ok, no) => {
  const r = indexedDB.open('deskstream', 1);
  r.onupgradeneeded = () => {
    r.result.createObjectStore('identity');
    r.result.createObjectStore('machines', { keyPath: 'name' });
  };
  r.onsuccess = () => ok(r.result);
  r.onerror = () => no(r.error);
});
async function run(store, mode, f) {
  const db = await open();
  try {
    return await new Promise((ok, no) => {
      const t = db.transaction(store, mode), r = f(t.objectStore(store));
      t.oncomplete = () => ok(r.result);
      t.onerror = () => no(t.error);
    });
  } finally { db.close(); }
}

export async function identity() {
  const have = await run('identity', 'readonly', (s) => s.get('key'));
  if (have) return have;
  const pair = await crypto.subtle.generateKey('Ed25519', false, ['sign', 'verify']);
  await run('identity', 'readwrite', (s) => s.put(pair, 'key'));
  navigator.storage?.persist?.();
  return pair;
}
export const machines = () => run('machines', 'readonly', (s) => s.getAll());
export const machine = (name) => run('machines', 'readonly', (s) => s.get(name));
export const saveMachine = (m) => run('machines', 'readwrite', (s) => s.put(m));
export const forgetMachine = (name) => run('machines', 'readwrite', (s) => s.delete(name));
