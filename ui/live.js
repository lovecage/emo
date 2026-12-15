// @ts-check
// The spotify tab's sound. Rust captures the Spotify app (src-tauri/src/live) and writes the sound
// into a ring in a WebView2 shared buffer (ring.rs, which holds its layout); this moves it into
// live-worklet.js, which plays it at the chosen speed into the same reverb chain as the song tab.
// No stretch of sound passes through emo's main thread, which Windows holds while a title-bar
// button is held down. Each move follows a report from the worklet, which runs on the audio
// thread: the window's timers slow down while it's minimized, the worklet doesn't. See docs/live.md.

const { invoke, Channel } = /** @type {any} */ (window).__TAURI__.core;
const webview = /** @type {any} */ (window).chrome.webview;

const AHEAD = 0.15; // seconds of sound the worklet keeps ready

// The ring's counters, by slot (ring.rs). Written by Rust:
const WRITTEN = 0; // frames written so far
const CLEARS = 1; // jumps so far
const CLEARED_AT = 2; // WRITTEN at the last jump: the sound before it is dropped
const WAITING = 3; // seconds Rust still holds beyond the ring
// Written here:
const WANTED = 4; // frames wanted written so far
const TAKEN = 5; // frames copied out so far
const SLOTS = 8;

/**
 * @typedef {{ kind: 'waiting' } | { kind: 'song', title: string, artist: string, playing: boolean } | { kind: 'jump', off: number, position: number, left: number, age: number, paused: boolean } | { kind: 'joined', how: 'matched' | 'silent' | 'timed' | 'plain', score: number | null, fresh: boolean } | { kind: 'error', text: string }} LiveEvent
 * @typedef {{ buffer: ArrayBuffer, counters: Float64Array, samples: Float32Array, frames: number }} Ring
 */

/**
 * Resolves with the shared buffer Rust posts for `session`, or never; `cancel` stops listening.
 * @param {number} session
 */
function nextRing(session) {
  /** @type {(event: any) => void} */
  let received = () => {};
  /** @type {Promise<Ring>} */
  const ring = new Promise((resolve) => {
    received = (event) => {
      if (event.additionalData.session !== session) return; // an earlier start's
      webview.removeEventListener('sharedbufferreceived', received);
      const buffer = event.getBuffer();
      resolve({
        buffer,
        counters: new Float64Array(buffer, 0, SLOTS),
        samples: new Float32Array(buffer, SLOTS * 8),
        frames: event.additionalData.frames,
      });
    };
    webview.addEventListener('sharedbufferreceived', received);
  });
  return { ring, cancel: () => webview.removeEventListener('sharedbufferreceived', received) };
}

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
    /** @type {Ring | null} */
    this.ring = null;
    this.sessions = 0; // starts so far, which number the shared buffers
    this.taken = 0; // frames copied out of the ring
    this.clears = 0; // jumps seen in the ring
    this.pushed = 0; // frames sent to the worklet
    this.read = 0; // frames the worklet has played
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
      this.feed();
    };
    node.port.postMessage({ speed: this.speed });
    node.connect(this.output);
    this.node = node;
    this.pushed = 0;
    this.read = 0;
    this.ctx.resume();
    const events = new Channel();
    events.onmessage = onEvent;
    // Rust posts the buffer during live_start, so the page listens first.
    const session = ++this.sessions;
    const next = nextRing(session);
    try {
      this.leadMax = await invoke('live_start', { sampleRate: this.ctx.sampleRate, session, onEvent: events });
    } catch (error) {
      next.cancel();
      throw error;
    }
    const ring = await next.ring;
    if (this.node !== node) {
      webview.releaseBuffer(ring.buffer); // stopped meanwhile
      return;
    }
    this.ring = ring;
    this.taken = 0;
    this.clears = 0;
  }

  stop() {
    if (!this.node) return;
    this.node.disconnect();
    this.node = null;
    if (this.ring) webview.releaseBuffer(this.ring.buffer);
    this.ring = null;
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

  /** Moves the sound Rust has written into the worklet, and asks for what keeps `AHEAD` there. */
  feed() {
    const { node, ring } = this;
    if (!node || !ring) return;
    const { counters, samples, frames: size } = ring;
    // WRITTEN before CLEARS: Rust counts a jump before it writes the sound after it.
    const written = counters[WRITTEN];
    if (counters[CLEARS] !== this.clears) {
      // The user moved Spotify: drop what the worklet holds and what's left in the ring.
      this.clears = counters[CLEARS];
      this.taken = Math.max(this.taken, counters[CLEARED_AT]);
      node.port.postMessage({ clear: true });
      this.read = this.pushed;
    }
    const frames = written - this.taken;
    if (frames > 0) {
      const out = new Float32Array(frames * 2);
      const start = this.taken % size;
      const first = Math.min(frames, size - start);
      out.set(samples.subarray(start * 2, (start + first) * 2));
      out.set(samples.subarray(0, (frames - first) * 2), first * 2);
      node.port.postMessage({ samples: out }, [out.buffer]);
      this.pushed += frames;
      this.taken = written;
    }
    const rate = this.ctx.sampleRate;
    const held = this.pushed - this.read;
    counters[TAKEN] = this.taken;
    counters[WANTED] = this.taken + Math.max(0, Math.ceil(AHEAD * rate * this.speed) - held);
    this.behind = held / rate + counters[WAITING];
  }
}
