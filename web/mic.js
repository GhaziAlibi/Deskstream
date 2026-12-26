// Hands on what the microphone picks up, 10 ms at a time.
registerProcessor('mic', class extends AudioWorkletProcessor {
  constructor() {
    super();
    this.buf = new Float32Array(480);
    this.n = 0;
    this.port.onmessage = (e) => { this.out = e.data.port; };
  }

  process([input]) {
    const c = input[0];
    // Nothing arrives while the microphone starts.
    for (let i = 0; c && i < c.length; i++) {
      this.buf[this.n++] = c[i];
      if (this.n < 480) continue;
      this.out?.postMessage(this.buf, [this.buf.buffer]);
      this.buf = new Float32Array(480);
      this.n = 0;
    }
    return true;
  }
});
