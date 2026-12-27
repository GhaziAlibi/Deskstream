// The recorder without a browser: real H.264, HEVC and AV1 from FFmpeg, and sound with every kind of trouble.
//   node tests/record.mjs [folder to keep the files in]
import assert from 'node:assert';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Recorder, obus, units } from '../web/record.js';

const dir = process.argv[2] ?? mkdtempSync(join(tmpdir(), 'ds-record-'));
const run = (cmd, args, input) => execFileSync(cmd, args, { input, maxBuffer: 1 << 30, stdio: ['pipe', 'pipe', 'pipe'] });
const FPS = 100, W = 320, H = 192;

/** Frames as the machine sends them, each a keyframe or not. */
function encode(codec, frames, crf = 30) {
  const x265 = codec === 'hevc';
  const raw = run('ffmpeg', ['-v', 'error', '-f', 'lavfi', '-i', `testsrc2=s=${W}x${H}:r=${FPS}`, '-frames:v', String(frames), '-pix_fmt', 'yuv420p', '-c:v', x265 ? 'libx265' : 'libx264',
    '-preset', 'ultrafast', '-tune', 'zerolatency', '-crf', String(crf), '-g', '100000', ...(x265 ? ['-x265-params', 'log-level=none:aud=1:repeat-headers=1'] : ['-aud', '1']), '-f', codec, '-']);
  // Each begins with a delimiter.
  const out = [], kind = (u) => (x265 ? u[0] >> 1 & 63 : u[0] & 31);
  for (const u of units(new Uint8Array(raw))) {
    if (kind(u) === (x265 ? 35 : 9)) out.push({ parts: [], key: false });
    out.at(-1).parts.push(0, 0, 0, 1, ...u);
    if (x265 ? kind(u) >= 16 && kind(u) <= 21 : kind(u) === 5) out.at(-1).key = true;
  }
  return { raw, frames: out.map((f) => ({ key: f.key, data: Uint8Array.from(f.parts) })) };
}
/** AV1, with a delimiter before each frame and a sequence header in keyframes only. */
function encodeAv1(frames) {
  const raw = run('ffmpeg', ['-v', 'error', '-f', 'lavfi', '-i', `testsrc2=s=${W}x${H}:r=${FPS}`, '-frames:v', String(frames), '-pix_fmt', 'yuv420p', '-c:v', 'libaom-av1',
    '-usage', 'realtime', '-cpu-used', '8', '-lag-in-frames', '0', '-crf', '40', '-g', '100000', '-f', 'obu', '-']);
  const out = [], kind = (u) => u[0] >> 3 & 15;
  for (const u of obus(new Uint8Array(raw))) {
    if (kind(u) === 2) out.push({ parts: [], key: false });
    out.at(-1).parts.push(...u);
    if (kind(u) === 1) out.at(-1).key = true;
  }
  return { raw, frames: out.map((f) => ({ key: f.key, data: Uint8Array.from(f.parts) })) };
}
const md5 = (args, input) => String(run('ffmpeg', ['-v', 'error', '-xerror', ...args, '-map', '0:v', '-fps_mode', 'passthrough', '-f', 'framemd5', '-'], input)).split('\n').filter((l) => l && l[0] !== '#').map((l) => l.split(',').at(-1).trim());
const packets = (f, s) => JSON.parse(run('ffprobe', ['-v', 'error', '-select_streams', s, '-show_packets', '-of', 'json', f])).packets;

async function record(name, sound, feed) {
  const files = [], said = [];
  const r = new Recorder({ name, sound, askKey() {}, post: (op, d) => { said.push(op); if (op === 'file') files.push(d); } });
  // Fed faster than time passes.
  const real = performance.now.bind(performance);
  let ahead = 0;
  performance.now = () => real() + ahead;
  await feed(r, (ms) => ahead += ms);
  await r.stop();
  performance.now = real;
  assert.deepEqual(said, ['started', ...files.map(() => 'file'), 'stopped']);
  return Promise.all(files.map(async (f, i) => {
    const path = join(dir, `${name}${i || ''}.mp4`);
    writeFileSync(path, new Uint8Array(await f.blob.arrayBuffer()));
    return path;
  }));
}
const settle = () => new Promise((r) => setTimeout(r, 20));

for (const codec of ['h264', 'hevc', 'av1']) {
  const { raw, frames } = codec === 'av1' ? encodeAv1(300) : encode(codec, 300);
  assert.equal(frames.length, 300);
  const [f, ...more] = await record(codec, false, async (r, pass) => {
    const t0 = 3e9; // anywhere on the machine's clock
    r.video({ key: false, ts: t0 }, codec, W, H, frames[5].data); // must wait for a keyframe
    for (const [i, x] of frames.entries()) { r.video({ key: x.key, ts: t0 + i * 10 }, codec, W, H, x.data); pass(10); if (!i) await settle(); }
  });
  assert.equal(more.length, 0);
  assert.deepEqual(md5(['-i', f]), md5(['-f', codec === 'av1' ? 'obu' : codec, '-i', '-'], raw), `${codec} pictures changed`);
  const p = packets(f, 'v');
  assert.equal(p.length, 300);
  p.forEach((x, i) => assert(Math.abs(x.pts_time - i / 100) < 1e-4));
  console.log(`ok    ${codec}: 300 pictures come out as they went in`);
}

{
  // AMD's encoder gives 1920x1082 for 1920x1080. Players must show only the part that was asked for.
  const { frames } = encodeAv1(20);
  const [f] = await record('padded', false, async (r, pass) => {
    for (const [i, x] of frames.entries()) { r.video({ key: x.key, ts: 1000 + i * 10 }, 'av1', W, H - 2, x.data); pass(10); if (!i) await settle(); }
  });
  const frame = run('ffmpeg', ['-v', 'error', '-xerror', '-i', f, '-frames:v', '1', '-f', 'rawvideo', '-pix_fmt', 'gray', '-']);
  assert.equal(frame.length, W * (H - 2));
  console.log('ok    av1: what the encoder adds at the edge is cut off');
}

{
  // The bitrate changes the parameter sets, but not the size: one file. Then the size changes.
  const a = encode('h264', 50, 20).frames, b = encode('h264', 50, 45).frames;
  const files = await record('change', false, async (r, pass) => {
    let ts = 5000;
    for (const [list, w] of [[a, W], [b, W], [a, W * 2]]) for (const x of list) { r.video({ key: x.key, ts }, 'h264', w, H, x.data); ts += 10; pass(10); await (x.key && settle()); }
  });
  assert.equal(files.length, 2);
  assert.equal(md5(['-i', files[0]]).length, 100);
  assert.equal(packets(files[0], 'v').filter((p) => p.flags.includes('K')).length, 2);
  console.log('ok    a changed bitrate stays in one file, a changed size starts another');
}

{
  // A 5 ms packet of a tone, so that sound can be told from the silence put in.
  const ogg = run('ffmpeg', ['-v', 'error', '-f', 'lavfi', '-i', 'sine=440:r=48000:d=0.05', '-ac', '2', '-c:a', 'libopus', '-application', 'lowdelay', '-frame_duration', '5', '-vbr', 'off', '-b:a', '128k', '-f', 'opus', '-']);
  // The third page holds the packets, 80 bytes each.
  let at = 0;
  for (let page = 0; page < 2; page++) at += 27 + ogg[at + 26] + ogg.subarray(at + 27, at + 27 + ogg[at + 26]).reduce((x, y) => x + y, 0);
  const from = at + 27 + ogg[at + 26], tone = new Uint8Array(ogg.subarray(from, from + ogg[at + 27]));
  const { frames } = encode('h264', 1500);
  const DRIFT = 1.0005; // the sound device runs 0.05% slow, which is a lot
  const [f] = await record('sound', true, async (r, pass) => {
    let next = 0;
    for (const [i, x] of frames.entries()) {
      const now = i * 10;
      r.video({ key: x.key, ts: 100000 + now }, 'h264', W, H, x.data);
      if (!i) await settle();
      // Sound arrives 40 ms late, is off from 3 to 5 s, and loses 4 packets at 7 s.
      for (; next * 5 * DRIFT < now - 40; next++) {
        const t = next * 5 * DRIFT;
        if ((t > 3000 && t < 5000) || (next >= 1400 && next < 1404)) continue;
        r.audio(tone, Math.round(100000 + t) & 0xffff, 5000, next === 1404 ? 4 : 0);
      }
      pass(10);
    }
  });
  const p = packets(f, 'a').map((x) => ({ at: x.pts_time * 1000, tone: +x.size > 3 }));
  const quiet = p.filter((x) => !x.tone).map((x) => x.at), pause = quiet.filter((t) => t < 6000), lost = quiet.filter((t) => t > 6000 && t < 8000);
  assert(Math.abs(pause[0] - 3000) < 12 && Math.abs(pause.at(-1) - 4995) < 12, `pause from ${pause[0]} to ${pause.at(-1)}`);
  assert(lost.length === 4 && Math.abs(lost[0] - 7003) < 12, `lost at ${lost}`);
  // Without a correction the last packet would be 7 ms early for the drift alone.
  const last = p.filter((x) => x.tone).at(-1).at, played = Math.floor(14950 / (5 * DRIFT)) * 5 * DRIFT;
  assert(Math.abs(last - played) < 8, `the last packet is at ${last}, not ${played}`);
  for (let i = 1; i < p.length; i++) assert(Math.abs(p[i].at - p[i - 1].at - 5) < 0.05, `a hole at ${p[i].at}`);
  run('ffmpeg', ['-v', 'error', '-xerror', '-i', f, '-f', 'null', '-']);
  console.log(`ok    sound: pauses, losses and drift keep their place, ${(last - played).toFixed(1)} ms off after 15 s`);
}
if (!process.argv[2]) rmSync(dir, { recursive: true });
