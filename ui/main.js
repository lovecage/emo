// @ts-check
import { Player, SPEED_MIN, SPEED_MAX } from './engine.js';

/** @param {string} id */
const $ = (id) => /** @type {any} */ (document.getElementById(id));

const player = new Player();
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

// Loading ----------------------------------------------------------------------

/**
 * Returns whether the song loaded.
 * @param {ArrayBuffer} bytes
 * @param {{ title: string, artist: string, note?: string }} meta
 */
async function loadSong(bytes, meta) {
  showStatus('Reading the song…');
  try {
    await player.load(bytes);
  } catch {
    showError("emo can't read this file. MP3, WAV, FLAC, AAC, OGG and Opus files work, and the audio of MP4 videos.");
    return false;
  }
  song.title = meta.title;
  song.artist = meta.artist;
  $('title').textContent = meta.title;
  $('title').title = meta.title;
  $('subtitle').textContent = meta.note || meta.artist;
  $('player').hidden = false;
  hideStatus();
  updateTransport();
  return true;
}

/** @param {File} file */
async function openFile(file) {
  loadSong(await file.arrayBuffer(), { title: file.name.replace(/\.[^.]+$/, ''), artist: '' });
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
  const url = asLink(text);
  $('link').value = url;
  const request = ++linkRequest;
  const events = new Channel();
  events.onmessage = (/** @type {{ text: string, progress: number | null }} */ event) => {
    if (request === linkRequest) showStatus(event.text, { progress: event.progress, cancel: true });
  };
  showStatus('Starting…', { cancel: true });
  try {
    const song = await invoke('fetch_link', { url, onEvent: events });
    if (request !== linkRequest) return;
    linkRequest++; // late progress messages for this fetch are ignored from here on
    const bytes = await invoke('take_audio');
    // A song from a link plays as soon as it's in (the owner's call, 2026-12-14).
    if (await loadSong(bytes, song)) {
      player.play();
      tick();
    }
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
  document.body.classList.toggle('playing', player.playing);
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
  if (event.code === 'Space' && !typing && !$('player').hidden) {
    event.preventDefault();
    togglePlay();
  }
});

// Sliders ----------------------------------------------------------------------

const speed = $('speed');
speed.min = SPEED_MIN;
speed.max = SPEED_MAX;

function applySpeed() {
  player.setSpeed(Number(speed.value));
  $('speed-out').textContent = `${Number(speed.value).toFixed(2)}×`;
  paintFill(speed);
  updateTransport();
}

function applyReverb() {
  player.setReverb(Number($('reverb').value));
  $('reverb-out').textContent = `${Math.round(Number($('reverb').value) * 100)}%`;
  paintFill($('reverb'));
}

speed.addEventListener('input', applySpeed);
$('reverb').addEventListener('input', applyReverb);
speed.addEventListener('dblclick', () => {
  speed.value = 1;
  applySpeed();
});
$('reverb').addEventListener('dblclick', () => {
  $('reverb').value = 0;
  applyReverb();
});
applySpeed();
applyReverb();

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
  showStatus('Rendering…', { progress: 0 });
  try {
    const { channels, frames, sampleRate } = await player.render((progress) => showStatus('Rendering…', { progress }));
    showStatus('Saving…');
    const header = { path, format, sampleRate, title: name, artist: song.artist };
    await invoke('export_audio', exportBody(header, channels, frames));
    showStatus(`Saved ${path.split('\\').pop()}`, { done: true });
  } catch (error) {
    showError(`Couldn't export: ${error}`);
  } finally {
    $('export').disabled = false;
  }
}

$('export').addEventListener('click', exportSong);
