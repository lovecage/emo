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
 * @param {{ progress?: number | null, cancel?: boolean, error?: boolean }} [options]
 */
function showStatus(text, { progress = null, cancel = false, error = false } = {}) {
  $('status').hidden = false;
  $('status').classList.toggle('error', error);
  $('status').classList.toggle('busy', !error && progress === null);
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
 * @param {ArrayBuffer} bytes
 * @param {{ title: string, artist: string, note?: string }} meta
 */
async function loadSong(bytes, meta) {
  showStatus('Reading the song…');
  try {
    await player.load(bytes);
  } catch {
    showError("emo can't read this file. MP3, WAV, FLAC, AAC, OGG and Opus files work, and the audio of MP4 videos.");
    return;
  }
  song.title = meta.title;
  song.artist = meta.artist;
  $('title').textContent = meta.title;
  $('title').title = meta.title;
  $('subtitle').textContent = meta.note || meta.artist;
  $('player').hidden = false;
  hideStatus();
  updateTransport();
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
    await loadSong(bytes, song);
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
