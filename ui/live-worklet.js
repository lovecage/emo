// @ts-check
// The spotify tab's player, on the audio thread. live.js pushes captured sound in; this plays it at
// `speed`, reading between samples with linear interpolation like an AudioBufferSourceNode's
// playbackRate, so the two tabs sound alike.

const CAPACITY = 1 << 19; // frames the ring holds: far more than live.js keeps ahead
const REPORT_EVERY = 8; // render quanta between reports of how far playback has read

const scope = /** @type {any} */ (globalThis);

class LiveSoundProcessor extends scope.AudioWorkletProcessor {
  constructor() {
    super();
    this.left = new Float32Array(CAPACITY);
    this.right = new Float32Array(CAPACITY);
    this.written = 0; // frames pushed so far
    this.position = 0; // frames read so far, fractional
    this.speed = 1;
    this.paused = false;
    this.quanta = 0;
    this.port.onmessage = (/** @type {MessageEvent} */ { data }) => {
      if (data.samples) this.push(data.samples);
      if (data.speed) this.speed = data.speed;
      if (data.paused !== undefined) this.paused = data.paused;
      if (data.clear) this.position = this.written; // the user moved Spotify: drop what's held
    };
  }

  /** @param {Float32Array} samples interleaved stereo */
  push(samples) {
    const frames = samples.length / 2;
    for (let i = 0; i < frames; i++) {
      const at = (this.written + i) % CAPACITY;
      this.left[at] = samples[2 * i];
      this.right[at] = samples[2 * i + 1];
    }
    this.written += frames;
  }

  /** @param {Float32Array[][]} _inputs @param {Float32Array[][]} outputs */
  process(_inputs, outputs) {
    const [left, right] = outputs[0];
    for (let i = 0; i < left.length; i++) {
      const whole = Math.floor(this.position);
      if (this.paused || whole + 1 >= this.written) {
        // Paused, or waiting for sound: silence, and the position holds.
        left[i] = 0;
        right[i] = 0;
        continue;
      }
      const fraction = this.position - whole;
      const a = whole % CAPACITY;
      const b = (whole + 1) % CAPACITY;
      left[i] = this.left[a] + (this.left[b] - this.left[a]) * fraction;
      right[i] = this.right[a] + (this.right[b] - this.right[a]) * fraction;
      this.position += this.speed;
    }
    if (++this.quanta % REPORT_EVERY === 0) this.port.postMessage({ read: Math.floor(this.position) });
    return true;
  }
}

scope.registerProcessor('live-sound', LiveSoundProcessor);
