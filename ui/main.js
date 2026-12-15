// @ts-check
import { Player, SPEED_MIN, SPEED_MAX } from './engine.js';
import { LiveSound } from './live.js';

/** @param {string} id */
const $ = (id) => /** @type {any} */ (document.getElementById(id));

const player = new Player();
const live = new LiveSound(player.ctx, player.chain.input);
/** The current song's names, for the export's file name and tags. */
const song = { title: '', artist: '' };
let seeking = false;

// Status line ----------------------------------------------------------------

/**
 * @param {string} text
 * @param {{ progress?: number | null, cancel?: boolean, error?: boolean, done?: boolean }} [options]
 */
function showStatus(text, { progress = null, cancel = false, error = false, done = false } = {}) {
  $('status').hidden = false;
  $('status').classList.toggle('error', error);
  $('status').classList.toggle('done', done);
  $('status').classList.toggle('busy', !error && !done && progress === null);
  $('status-text').textContent = text;
  $('status-bar').style.width = progress === null ? '' : `${Math.round(progress * 100)}%`;
  $('cancel').hidden = !cancel;
}

function hideStatus() {
  $('status').hidden = true;
}

/** @param {string} text */
function showError(text) {
  showStatus(text, { error: true });
}

// emo updates itself on launch (src-tauri/src/update.rs); the status line shows the download.
/** @typedef {{ text: string, progress: number | null, error: boolean }} UpdateStatus */
/** @type {any} */ (window).__TAURI__.event.listen('update', (/** @type {{ payload: UpdateStatus }} */ { payload }) => {
  if (payload.error) showError(payload.text);
  else showStatus(payload.text, { progress: payload.progress });
});

// Tabs -------------------------------------------------------------------------

/** @type {'song' | 'spotify'} */
let tab = 'song';

/** Shows a tab. The spotify tab is Spotify mode: opening it starts emo playing Spotify, leaving it stops. @param {'song' | 'spotify'} name */
function showTab(name) {
  if (name === tab) return;
  tab = name;
  for (const each of /** @type {const} */ (['song', 'spotify'])) {
    $(`${each}-tab`).hidden = each !== name;
    $(`tab-${each}`).setAttribute('aria-selected', String(each === name));
  }
  if (name === 'spotify') {
    if (player.playing) togglePlay();
    applyReverb();
    live.start(onLiveEvent).catch((error) => showLiveError(String(error)));
    tickLive();
  } else {
    live.stop();
    applyReverb();
  }
}

$('tab-song').addEventListener('click', () => showTab('song'));
$('tab-spotify').addEventListener('click', () => showTab('spotify'));

// Loading ----------------------------------------------------------------------

/**
 * Returns whether the song loaded.
 * @param {ArrayBuffer} bytes
 * @param {{ title: string, artist: string, note?: string }} meta
 */
async function loadSong(bytes, meta) {
  showStatus('reading the song…');
  try {
    await player.load(bytes);
  } catch {
    showError("emo can't read this file. mp3, wav, flac, aac, ogg and opus files work, and the audio of mp4 videos.");
    return false;
  }
  song.title = meta.title;
  song.artist = meta.artist;
  $('title').textContent = meta.title;
  $('title').title = meta.title;
  $('subtitle').textContent = meta.note || meta.artist;
  $('player').hidden = false;
  // With a song in, the drop zone gives way to the player; the folder button opens the next file.
  $('drop').hidden = true;
  $('open').hidden = false;
  $('link').placeholder = 'paste a link';
  hideStatus();
  updateTransport();
  return true;
}

/** A loaded song plays at once, from a file or a link (the owner's calls, 2026-12-14). */
function playNow() {
  player.play();
  tick();
}

/** @param {File} file */
async function openFile(file) {
  showTab('song');
  if (await loadSong(await file.arrayBuffer(), { title: file.name.replace(/\.[^.]+$/, ''), artist: '' })) playNow();
}

$('file').addEventListener('change', () => {
  const file = $('file').files[0];
  $('file').value = '';
  if (file) openFile(file);
});

document.addEventListener('dragover', (event) => {
  event.preventDefault();
  document.body.classList.add('dragging');
});
document.addEventListener('dragleave', (event) => {
  if (!event.relatedTarget) document.body.classList.remove('dragging');
});
document.addEventListener('drop', (event) => {
  event.preventDefault();
  document.body.classList.remove('dragging');
  const file = event.dataTransfer?.files[0];
  const text = event.dataTransfer?.getData('text/uri-list') || event.dataTransfer?.getData('text/plain');
  if (file) openFile(file);
  else if (text) loadLink(text.split('\n')[0]);
});

// Links ------------------------------------------------------------------------

const { invoke, Channel } = /** @type {any} */ (window).__TAURI__.core;
/** Counts link loads, so a cancelled or replaced one is ignored when it finishes. */
let linkRequest = 0;

/** Adds https:// to a link pasted without it ("youtu.be/…"). @param {string} text */
function asLink(text) {
  const link = text.trim();
  return /^[\w-]+(\.[\w-]+)+\//.test(link) ? `https://${link}` : link;
}

/** @param {string} text */
async function loadLink(text) {
  showTab('song');
  const url = asLink(text);
  $('link').value = url;
  const request = ++linkRequest;
  const events = new Channel();
  events.onmessage = (/** @type {{ text: string, progress: number | null }} */ event) => {
    if (request === linkRequest) showStatus(event.text, { progress: event.progress, cancel: true });
  };
  showStatus('starting…', { cancel: true });
  try {
    const song = await invoke('fetch_link', { url, onEvent: events });
    if (request !== linkRequest) return;
    linkRequest++; // late progress messages for this fetch are ignored from here on
    const bytes = await invoke('take_audio');
    if (await loadSong(bytes, song)) playNow();
  } catch (error) {
    if (request === linkRequest && error !== 'cancelled') showError(String(error));
  }
}

$('link-form').addEventListener('submit', (/** @type {Event} */ event) => {
  event.preventDefault();
  if ($('link').value.trim()) loadLink($('link').value);
});

$('cancel').addEventListener('click', () => {
  linkRequest++;
  invoke('cancel_fetch');
  hideStatus();
});

document.addEventListener('paste', (event) => {
  if (event.target === $('link')) return;
  const text = event.clipboardData?.getData('text') ?? '';
  if (/^\s*(https?:\/\/|[\w-]+(\.[\w-]+)+\/)\S+\s*$/.test(text)) loadLink(text);
});

// Transport --------------------------------------------------------------------

/** @param {number} seconds */
function clock(seconds) {
  const s = Math.floor(seconds);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${ss}` : `${m}:${ss}`;
}

/** Paints a range input's filled part. @param {HTMLInputElement} input */
function paintFill(input) {
  const min = Number(input.min);
  const span = Number(input.max) - min;
  input.style.setProperty('--fill', `${((Number(input.value) - min) / span) * 100}%`);
}

/** The times shown are as heard: song seconds divided by the speed. */
function updateTransport() {
  const { duration, speed } = player;
  const position = seeking ? Number($('seek').value) * duration : player.position;
  if (!seeking) $('seek').value = duration ? position / duration : 0;
  paintFill($('seek'));
  $('time').textContent = `${clock(position / speed)} / ${clock(duration / speed)}`;
  $('player').classList.toggle('playing', player.playing);
}

function tick() {
  updateTransport();
  if (player.playing) requestAnimationFrame(tick);
}

function togglePlay() {
  if (player.playing) player.pause();
  else player.play();
  tick();
}

player.onEnd = updateTransport;
$('play').addEventListener('click', togglePlay);

$('seek').addEventListener('input', () => {
  seeking = true;
  updateTransport();
});
$('seek').addEventListener('change', () => {
  seeking = false;
  player.seek(Number($('seek').value) * player.duration);
  tick();
});

document.addEventListener('keydown', (event) => {
  const typing = event.target instanceof HTMLInputElement && event.target.type === 'text';
  if (event.code !== 'Space' || typing) return;
  if (tab === 'song' && !$('player').hidden) {
    event.preventDefault();
    togglePlay();
  } else if (tab === 'spotify' && !$('live-now').hidden) {
    event.preventDefault();
    pressLive();
  }
});

// Sliders ----------------------------------------------------------------------

const VOLUME_KEY = 'volume'; // where the song tab's volume is remembered between launches

/**
 * Wires a slider: shows its value, applies it, and resets to `initial` on double-click.
 * @param {string} id
 * @param {(value: number) => string} format
 * @param {(value: number) => void} apply
 * @param {number} initial
 */
function slider(id, format, apply, initial) {
  const input = $(id);
  const update = () => {
    const out = $(`${id}-out`);
    if (out) out.textContent = format(Number(input.value));
    paintFill(input);
    apply(Number(input.value));
  };
  input.addEventListener('input', update);
  input.addEventListener('dblclick', () => {
    input.value = initial;
    update();
  });
  update();
}

const speedText = (/** @type {number} */ value) => `${value.toFixed(2)}×`;
const percent = (/** @type {number} */ value) => `${Math.round(value * 100)}%`;

$('speed').min = SPEED_MIN;
$('speed').max = SPEED_MAX;
slider('speed', speedText, (value) => {
  player.setSpeed(value);
  updateTransport();
}, 1);

/** The reverb chain is shared: the open tab's slider sets it. */
function applyReverb() {
  player.setReverb(Number($(tab === 'song' ? 'reverb' : 'live-reverb').value));
}
slider('reverb', percent, applyReverb, 0);

$('volume').value = localStorage.getItem(VOLUME_KEY) ?? 1;
slider('volume', percent, (value) => {
  player.setVolume(value);
  localStorage.setItem(VOLUME_KEY, String(value));
}, 1);
$('volume').closest('label').title = 'volume (double-click to reset)';

// Spotify tab ------------------------------------------------------------------

$('live-speed').min = SPEED_MIN;
$('live-speed').max = 1; // emo can't play Spotify's sound before Spotify does
slider('live-speed', speedText, (value) => live.setSpeed(value), 1);
slider('live-reverb', percent, applyReverb, 0);

let livePlaying = false;

/** @param {string} text */
function showLiveError(text) {
  $('live-error').textContent = text;
  $('live-error').hidden = false;
}

const LIVE_LOG_MAX = 50; // jumps and joins kept for the end-to-end test

/** The latest jumps and joins with what emo saw, numbered, for the end-to-end test. @type {object[]} */
const liveLog = [];
let liveLogged = 0;

/** @param {import('./live.js').LiveEvent} event */
function logLive(event) {
  liveLog.push({ n: ++liveLogged, at: Math.round(performance.now()), ...event });
  if (liveLog.length > LIVE_LOG_MAX) liveLog.shift();
  $('live').dataset.log = JSON.stringify(liveLog);
}

/** @param {import('./live.js').LiveEvent} event */
function onLiveEvent(event) {
  if (event.kind === 'jump') {
    // The ring carries the jump to the sound itself (live.js).
    $('live').dataset.jumps = String(Number($('live').dataset.jumps ?? 0) + 1); // counted for the end-to-end test
    logLive(event);
    return;
  }
  if (event.kind === 'joined') {
    // Counted for the end-to-end test, by how each join was made.
    const joins = JSON.parse($('live').dataset.joins ?? '{}');
    joins[event.how] = (joins[event.how] ?? 0) + 1;
    $('live').dataset.joins = JSON.stringify(joins);
    logLive(event);
    return;
  }
  $('live-error').hidden = event.kind !== 'error';
  if (event.kind === 'error') {
    showLiveError(event.text);
    return;
  }
  const now = event.kind === 'song';
  $('live-waiting').hidden = now;
  $('live-now').hidden = !now;
  if (event.kind !== 'song') return;
  livePlaying = event.playing;
  live.setPaused(!event.playing);
  $('live-title').textContent = event.title || 'spotify';
  $('live-title').title = event.title;
  $('live-artist').textContent = event.artist;
  $('live-state').textContent = event.playing ? 'playing from spotify' : 'paused in spotify';
  $('live').classList.toggle('playing', event.playing);
  $('live').classList.toggle('paused', !event.playing);
}

function pressLive() {
  live.press(!livePlaying).catch((error) => showLiveError(String(error)));
}
$('live-play').addEventListener('click', pressLive);

let liveTicking = false;

/** Shows how far emo is behind Spotify while the spotify tab is open. */
function tickLive() {
  if (liveTicking) return;
  liveTicking = true;
  const step = () => {
    if (tab !== 'spotify') {
      liveTicking = false;
      return;
    }
    $('live-behind').textContent = livePlaying ? `${live.behind.toFixed(1)} s behind spotify` : '';
    $('live-bar').style.width = livePlaying ? `${Math.min(1, live.behind / live.leadMax) * 100}%` : '0%';
    setTimeout(step, 250);
  };
  step();
}

// Export -----------------------------------------------------------------------

/** "Song (slowed + reverb)", "Song (sped up)", or just "Song". */
function exportName() {
  const speedWord = player.speed < 1 ? 'slowed' : player.speed > 1 ? 'sped up' : '';
  const words = [speedWord, player.reverb > 0 ? 'reverb' : ''].filter(Boolean).join(' + ');
  return words ? `${song.title} (${words})` : song.title;
}

/**
 * The body `export_audio` reads: [u32 header length][header JSON, padded with spaces to a
 * multiple of 4][f32 samples, stereo interleaved].
 * @param {object} header
 * @param {Float32Array[]} channels
 * @param {number} frames
 */
function exportBody(header, [left, right], frames) {
  const json = new TextEncoder().encode(JSON.stringify(header));
  const jsonLength = Math.ceil(json.length / 4) * 4;
  const bytes = new Uint8Array(4 + jsonLength + frames * 2 * 4);
  new DataView(bytes.buffer).setUint32(0, jsonLength, true);
  bytes.fill(32, 4, 4 + jsonLength);
  bytes.set(json, 4);
  const samples = new Float32Array(bytes.buffer, 4 + jsonLength, frames * 2);
  for (let i = 0; i < frames; i++) {
    samples[2 * i] = left[i];
    samples[2 * i + 1] = right[i];
  }
  return bytes;
}

async function exportSong() {
  const format = $('format').value;
  const name = exportName();
  const path = await invoke('pick_save_path', { name, format });
  if (!path) return;
  $('export').disabled = true;
  showStatus('rendering…', { progress: 0 });
  try {
    const { channels, frames, sampleRate } = await player.render((progress) => showStatus('rendering…', { progress }));
    showStatus('saving…');
    const header = { path, format, sampleRate, title: name, artist: song.artist };
    await invoke('export_audio', exportBody(header, channels, frames));
    showStatus(`saved ${path.split('\\').pop()}`, { done: true });
  } catch (error) {
    showError(`couldn't export: ${error}`);
  } finally {
    $('export').disabled = false;
  }
}

$('export').addEventListener('click', exportSong);
