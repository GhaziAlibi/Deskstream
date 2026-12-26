// Measures this device's download from the relay. The counterpart of crates/wire/src/probe.rs.

const RATES = [5, 10, 20, 30, 40, 50, 60, 80, 100, 150, 200];
const PROBE = 9;

/** `net` is a connection the relay accepted for the role "test". */
export async function download(net, cap, onStep) {
  let base = Infinity, step = 0, late = [];
  net.datagrams((d) => {
    if (d[0] !== PROBE || d[1] !== step) return;
    const off = performance.now() - new DataView(d.buffer, d.byteOffset).getUint32(4);
    base = Math.min(base, off);
    late.push(off);
  }).catch(() => {});
  let best = 0, over = null, floor = null, loss = 0;
  const next = () => {
    if (over === null) return RATES.map((r) => Math.min(r, cap)).find((r) => r > best);
    return best > 0 && over - best > Math.max(1, Math.floor(over / 10)) ? Math.floor((over + best) / 2) : undefined;
  };
  for (let mbps; (mbps = next());) {
    step++;
    late = [];
    onStep(mbps);
    await net.io.writeJson({ t: 'down', step, mbps, ms: 1000 });
    const { packets } = await net.io.readJson();
    await new Promise((r) => setTimeout(r, 300));
    const lost = 100 * Math.max(0, 1 - late.length / Math.max(1, packets));
    // Loss that is there even at low rates is not congestion; error correction covers it.
    floor ??= Math.min(lost, 10);
    const tail = late.slice(Math.floor(late.length * 0.75));
    const queue = tail.length ? tail.reduce((a, x) => a + x, 0) / tail.length - base : 0;
    if (lost <= floor + 3 && queue < 25) { best = mbps; loss = lost; } else over = mbps;
  }
  return { mbps: best, loss, atLimit: over === null };
}

/** Bitrate for a clean moving picture, including error correction. Same figures as `tune`. */
const wanted = (codec, h, fps) => (Math.floor(h * 16 / 9) * h * fps * (codec === 'hevc' ? 0.075 : 0.11) * 1.1) / 1e6;

const TYPES = { h264: 'video/mp4; codecs="avc1.640034"', hevc: 'video/mp4; codecs="hev1.1.6.L156.B0"' };

/** What this device says it decodes at 120 fps, per codec: the largest height, or 0. */
export async function decoding(fps = 120) {
  const out = {};
  for (const [codec, contentType] of Object.entries(TYPES)) {
    out[codec] = 0;
    for (const h of [720, 1080, 1440, 2160]) {
      const video = { contentType, width: Math.floor(h * 16 / 9), height: h, bitrate: Math.round(wanted(codec, h, fps) * 1e6), framerate: fps };
      const r = await navigator.mediaCapabilities?.decodingInfo({ type: 'file', video }).catch(() => null);
      if (r?.supported && r.smooth) out[codec] = h;
    }
  }
  return out;
}

/** Best settings for a download rate, given `decoding()`. */
export function choose(link, able) {
  const budget = link.mbps * 0.85;
  let height = 720;
  for (const h of [720, 1080, 1440, 2160])
    for (const c of ['hevc', 'h264'])
      if (able[c] >= h && wanted(c, h, 120) <= budget) height = h;
  return { height, mbps: Math.max(2, Math.round(budget)) };
}
