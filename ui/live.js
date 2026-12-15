// @ts-check
// The spotify tab's sound. Rust captures the Spotify app (src-tauri/src/live); this pulls the
// captured sound a short stretch at a time and plays it through live-worklet.js at the chosen speed,
// into the same reverb chain as the song tab. Each pull follows a report from the worklet, which
// runs on the audio thread: the window's timers slow down while it's minimized, the worklet doesn't.
// See docs/live.md.

const { invoke, Channel } = /** @type {any} */ (window).__TAURI__.core;

const AHEAD = 0.15; // seconds of sound the worklet keeps ready

/**
 * @typedef {{ kind: 'waiting' } | { kind: 'song', title: string, artist: string, playing: boolean } | { kind: 'jump', off: number, position: number, left: number, age: number, paused: boolean } | { kind: 'joined', how: 'matched' | 'silent' | 'timed' | 'plain', score: number | null, fresh: boolean } | { kind: 'error', text: string }} LiveEvent
 */

export class LiveSound {
  /** @param {AudioContext} ctx @param {AudioNode} output */
  constructor(ctx, output) {
    this.ctx = ctx;
    this.output = output;
    this.speed = 1;
    /** Seconds of song between what Spotify plays and what emo plays. */
    this.behind = 0;
    /** @type {AudioWorkletNode | null} */
    this.node = null;
    this.pushed = 0; // frames sent to the worklet
    this.read = 0; // frames the worklet has played
    this.waiting = 0; // seconds Rust still held after the last pull
    this.pulling = false;
    /** @type {Promise<void> | null} */
    this.loaded = null;
    /** The most song emo holds ahead before it pauses Spotify, in seconds (`LIVE_LEAD_MAX`). */
    this.leadMax = 1;
  }

  get running() {
    return this.node !== null;
  }

  /** @param {(event: LiveEvent) => void} onEvent */
  async start(onEvent) {
    if (this.node) return;
    this.loaded ??= this.ctx.audioWorklet.addModule('live-worklet.js');
    await this.loaded;
    const node = new AudioWorkletNode(this.ctx, 'live-sound', { numberOfInputs: 0, outputChannelCount: [2] });
    node.port.onmessage = ({ data }) => {
      this.read = data.read;
      this.pull();
    };
    node.port.postMessage({ speed: this.speed });
    node.connect(this.output);
    this.node = node;
    this.pushed = 0;
    this.read = 0;
    this.ctx.resume();
    const events = new Channel();
    events.onmessage = onEvent;
    this.leadMax = await invoke('live_start', { sampleRate: this.ctx.sampleRate, onEvent: events });
  }

  stop() {
    if (!this.node) return;
    this.node.disconnect();
    this.node = null;
    invoke('live_stop');
  }

  /** @param {number} speed */
  setSpeed(speed) {
    this.speed = speed;
    this.node?.port.postMessage({ speed });
  }

  /** Presses play or pause in Spotify, as the user; emo's own sound pauses at once. @param {boolean} play */
  press(play) {
    if (!play) this.setPaused(true);
    return invoke('live_press', { play });
  }

  /** Holds emo's sound while the user has Spotify paused. @param {boolean} paused */
  setPaused(paused) {
    this.node?.port.postMessage({ paused });
  }

  /** Drops the sound the worklet holds: the user moved Spotify elsewhere. */
  clear() {
    this.node?.port.postMessage({ clear: true });
    this.read = this.pushed;
  }

  async pull() {
    const node = this.node;
    if (!node || this.pulling) return;
    const rate = this.ctx.sampleRate;
    const held = this.pushed - this.read;
    const wanted = Math.ceil(AHEAD * rate * this.speed) - held;
    this.behind = held / rate + this.waiting;
    if (wanted <= 0) return;
    this.pulling = true;
    try {
      /** @type {ArrayBuffer} */
      const bytes = await invoke('live_take', { frames: wanted });
      if (bytes.byteLength < 4 || this.node !== node) return;
      this.waiting = new DataView(bytes).getFloat32(0, true);
      const samples = new Float32Array(bytes, 4);
      const frames = samples.length / 2; // read before the transfer empties `samples`
      if (frames) {
        node.port.postMessage({ samples }, [bytes]);
        this.pushed += frames;
      }
    } finally {
      this.pulling = false;
    }
  }
}
