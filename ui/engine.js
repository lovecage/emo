// @ts-check
// emo's sound: the song plays through playbackRate (pitch follows speed), then a dry and a
// reverb path mixed with equal-power gains. Export renders the same chain offline, so the
// file sounds like what was heard.

/** Speed slider range. */
export const SPEED_MIN = 0.5;
export const SPEED_MAX = 1.5;

// The hall's impulse response: seeded noise, so preview and export use the same one.
const REVERB_LENGTH = 4; // seconds; also the tail an export adds
const REVERB_DECAY = 3.5; // seconds for the tail to fall 60 dB
const REVERB_PREDELAY = 0.02; // seconds of silence before the reverb starts
const REVERB_ATTACK = 0.05; // seconds for the reverb to build up
const REVERB_FADE = 0.1; // seconds of fade-out at the impulse's end
const REVERB_DARK = 1200; // Hz the tail's treble fades down to
const REVERB_BRIGHT = 8000; // Hz of extra treble at the tail's start
const REVERB_DARKEN = 0.8; // seconds for that extra treble to fall by 1/e
const REVERB_SEED = 0x656d6f;
const MIX_SMOOTHING = 0.015; // seconds; stops zipper noise while the slider moves

/** @param {number} seed */
function random(seed) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** @type {Map<number, Float32Array[]>} */
const impulses = new Map();

/**
 * Two decorrelated channels of decaying noise whose treble fades faster than its bass.
 * Scaled so frequencies below the low-pass pass at unity gain: the wet path is about as
 * loud as the dry one.
 * @param {number} rate
 */
function impulseChannels(rate) {
  const cached = impulses.get(rate);
  if (cached) return cached;
  const length = Math.round(REVERB_LENGTH * rate);
  const start = Math.round(REVERB_PREDELAY * rate);
  const fadeStart = length - Math.round(REVERB_FADE * rate);
  const next = random(REVERB_SEED);
  const channels = [new Float32Array(length), new Float32Array(length)];
  for (const data of channels) {
    let lowpass = 0;
    let energy = 0;
    for (let i = start; i < length; i++) {
      const t = (i - start) / rate;
      const cutoff = REVERB_DARK + REVERB_BRIGHT * Math.exp(-t / REVERB_DARKEN);
      const a = Math.exp((-2 * Math.PI * cutoff) / rate);
      lowpass = (1 - a) * (next() * 2 - 1) + a * lowpass;
      let envelope = Math.exp((-6.9078 * t) / REVERB_DECAY) * Math.min(1, t / REVERB_ATTACK);
      if (i > fadeStart) envelope *= (length - i) / (length - fadeStart);
      data[i] = lowpass * envelope;
      energy += (envelope * envelope) / 3; // the unfiltered noise's power: uniform noise has variance 1/3
    }
    const scale = 1 / Math.sqrt(energy);
    for (let i = start; i < length; i++) data[i] *= scale;
  }
  impulses.set(rate, channels);
  return channels;
}

/** @param {number} amount 0 (dry) to 1 (all reverb) */
function mixGains(amount) {
  return { dry: Math.cos((amount * Math.PI) / 2), wet: Math.sin((amount * Math.PI) / 2) };
}

/**
 * The chain both playback and export use: input → dry → out and input → convolver → wet → out.
 * The convolver is connected only while the reverb is above 0, so it costs no CPU when off.
 * @param {BaseAudioContext} ctx
 * @param {number} amount
 */
function chain(ctx, amount) {
  const channels = impulseChannels(ctx.sampleRate);
  const impulse = new AudioBuffer({ length: channels[0].length, numberOfChannels: 2, sampleRate: ctx.sampleRate });
  channels.forEach((data, i) => impulse.copyToChannel(data, i));
  const gains = mixGains(amount);
  const input = new GainNode(ctx);
  const dry = new GainNode(ctx, { gain: gains.dry });
  const wet = new GainNode(ctx, { gain: gains.wet });
  const convolver = new ConvolverNode(ctx, { buffer: impulse, disableNormalization: true });
  input.connect(dry).connect(ctx.destination);
  convolver.connect(wet).connect(ctx.destination);
  if (amount > 0) input.connect(convolver);
  return { input, dry, wet, convolver };
}

export class Player {
  constructor() {
    this.ctx = new AudioContext({ latencyHint: 'playback' });
    /** @type {AudioBuffer | null} */
    this.buffer = null;
    /** @type {AudioBufferSourceNode | null} */
    this.source = null;
    this.speed = 1;
    this.reverb = 0;
    this.offset = 0; // song seconds at `startedAt`
    this.startedAt = 0; // ctx.currentTime when playback last started or changed speed
    this.onEnd = () => {};
    this.chain = chain(this.ctx, 0);
  }

  get playing() {
    return this.source !== null;
  }

  get duration() {
    return this.buffer?.duration ?? 0;
  }

  /** Where the song is, in song seconds. */
  get position() {
    if (!this.source) return this.offset;
    return Math.min(this.duration, this.offset + (this.ctx.currentTime - this.startedAt) * this.speed);
  }

  /** Decodes a whole file into memory and makes it the current song. @param {ArrayBuffer} bytes */
  async load(bytes) {
    const buffer = await this.ctx.decodeAudioData(bytes);
    this.stop();
    this.buffer = buffer;
    this.offset = 0;
  }

  play() {
    if (!this.buffer || this.source) return;
    if (this.offset >= this.duration) this.offset = 0;
    this.ctx.resume();
    const source = new AudioBufferSourceNode(this.ctx, { buffer: this.buffer, playbackRate: this.speed });
    source.connect(this.chain.input);
    source.onended = () => {
      if (this.source !== source) return;
      this.source = null;
      this.offset = 0;
      this.onEnd();
    };
    source.start(0, this.offset);
    this.startedAt = this.ctx.currentTime;
    this.source = source;
  }

  pause() {
    this.offset = this.position;
    this.stop();
  }

  stop() {
    const source = this.source;
    this.source = null;
    if (!source) return;
    source.onended = null;
    source.stop();
    source.disconnect();
  }

  /** @param {number} seconds song seconds */
  seek(seconds) {
    const wasPlaying = this.playing;
    this.pause();
    this.offset = Math.max(0, Math.min(this.duration, seconds));
    if (wasPlaying) this.play();
  }

  /** @param {number} speed */
  setSpeed(speed) {
    this.offset = this.position;
    this.startedAt = this.ctx.currentTime;
    this.speed = speed;
    if (this.source) this.source.playbackRate.value = speed;
  }

  /** @param {number} amount 0 to 1 */
  setReverb(amount) {
    const { input, dry, wet, convolver } = this.chain;
    const gains = mixGains(amount);
    const now = this.ctx.currentTime;
    dry.gain.setTargetAtTime(gains.dry, now, MIX_SMOOTHING);
    wet.gain.setTargetAtTime(gains.wet, now, MIX_SMOOTHING);
    if (amount > 0 && this.reverb === 0) input.connect(convolver);
    if (amount === 0 && this.reverb > 0) input.disconnect(convolver);
    this.reverb = amount;
  }
}
