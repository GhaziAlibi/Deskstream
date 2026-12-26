// Plays decoded audio behind the shortest buffer the network allows. How low the buffer gets
// between packets is what counts: anything above a small reserve is delay for nothing, and is
// removed by playing up to 1% faster. After a gap the reserve grows for a while.
const RING = 48000, RAMP = 48, RESERVE = 240, STEP = 120, MOST = 960;

registerProcessor('sound', class extends AudioWorkletProcessor {
  constructor() {
    super();
    this.l = new Float32Array(RING);
    this.r = new Float32Array(RING);
    this.end = 4;               // samples written so far
    this.pos = 2;               // where playback is, between samples while the speed is not 1
    this.speed = 1;
    this.reserve = RESERVE;
    this.lows = [];             // lowest level in each of the last ten half seconds
    this.low = Infinity;
    this.count = 0;
    this.playing = false;
    this.dryAt = -Infinity;
    this.dry = 0;
    this.level = 0;             // gain, ramped at each start and stop
    this.last = [0, 0];
    this.port.onmessage = (e) => {
      this.input = e.data.port;
      if (this.input) this.input.onmessage = (m) => this.push(m.data);
    };
  }

  get held() { return this.end - this.pos; }

  write(l, r) {
    for (let i = 0; i < l.length; i++) {
      const at = (this.end + i) % RING;
      this.l[at] = l[i];
      this.r[at] = r[i];
    }
    this.end += l.length;
  }

  push([l, r, missing]) {
    // A lost packet: the sound before it, backwards and fading, is less audible than a hole.
    if (missing && this.end > missing + 4) {
      const patch = [this.l, this.r].map((c) => Float32Array.from({ length: missing }, (_, i) => c[(this.end - 1 - i) % RING] * (1 - i / missing)));
      this.write(...patch);
      for (let i = 0; i < RAMP && i < l.length; i++) { l[i] *= i / RAMP; r[i] *= i / RAMP; }
    }
    this.write(l, r);
    // Far behind, as after the page was asleep: jump.
    if (this.held > 5760 + this.reserve) {
      this.pos = this.end - this.reserve - 480;
      this.level = 0;
      this.lows = [];
      this.low = Infinity;
    }
  }

  /** Cubic interpolation, which keeps the high notes that a straight line would dull. */
  at(c) {
    const i = Math.floor(this.pos), t = this.pos - i;
    const b = c[i % RING];
    if (!t) return b;
    const a = c[(i - 1) % RING], d = c[(i + 1) % RING], e = c[(i + 2) % RING];
    return b + 0.5 * t * (d - a + t * (2 * a - 5 * b + 4 * d - e + t * (3 * (b - d) + e - a)));
  }

  /** Once per half second. */
  adjust() {
    this.lows.push(this.low);
    if (this.lows.length > 10) this.lows.shift();
    this.low = Infinity;
    if (this.reserve > RESERVE && currentTime - this.dryAt > 60) this.reserve -= STEP;
    const extra = Math.min(...this.lows) - this.reserve;
    const wanted = this.lows.length < 2 || (extra > -48 && extra < 96) ? 0 : extra / 48000;
    this.speed = 1 + Math.max(-0.005, Math.min(extra > 960 ? 0.01 : 0.005, wanted));
    this.port.postMessage({ held: Math.round(this.held / 48), dry: this.dry });
  }

  process(_, [out]) {
    const L = out[0], R = out[1] ?? out[0], n = L.length;
    if (!this.playing && this.held >= this.reserve + 240 + n) {
      this.playing = true;
      // Half a second of nothing means that nothing was sent, which is not a network fault.
      if (currentTime - this.dryAt < 0.5) {
        this.dry++;
        this.reserve = Math.min(MOST, this.reserve + STEP);
        this.lows = [];
        this.low = Infinity;
      } else this.pos = this.end - this.reserve - 240 - n; // begin with the newest sound
    }
    for (let i = 0; i < n; i++) {
      if (this.playing && this.held < 3) { this.playing = false; this.dryAt = currentTime; }
      if (this.playing) {
        this.level = Math.min(1, this.level + 1 / RAMP);
        this.last = [this.at(this.l), this.at(this.r)];
        const before = Math.floor(this.pos);
        this.pos += this.speed;
        // Back at normal speed, settle on whole samples, where no interpolation is needed.
        if (this.speed === 1 && this.pos % 1) {
          this.pos += 0.002;
          if (Math.floor(this.pos) > before + 1) this.pos = Math.floor(this.pos);
        }
      } else this.level = Math.max(0, this.level - 1 / RAMP);
      L[i] = this.last[0] * this.level;
      R[i] = this.last[1] * this.level;
    }
    if (this.playing) {
      this.low = Math.min(this.low, this.held);
      // Levels seen earlier shrink along with the buffer.
      if (this.speed !== 1) this.lows = this.lows.map((x) => x - (this.speed - 1) * n);
      if ((this.count += n) >= 24000) { this.count = 0; this.adjust(); }
    }
    return true;
  }
});
