// Drives a running emo window through the Chrome DevTools Protocol, which WebView2 opens
// when emo starts with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port.
// Starts emo, runs one check, closes emo. No packages: Node 22+ has fetch and WebSocket.
//
//   node tests/e2e.mjs [--exe <emo.exe>] formats <file>...
//   node tests/e2e.mjs [--exe <emo.exe>] play <file>
//   node tests/e2e.mjs [--exe <emo.exe>] link <url>...
//   node tests/e2e.mjs [--exe <emo.exe>] render <file> <speed> <reverb> [<out.mp3|out.wav>]
//   node tests/e2e.mjs [--exe <emo.exe>] live [<seconds> [<speed>]]
//   node tests/e2e.mjs [--exe <emo.exe>] hold
//
// The default exe is the debug build. `link` also fails if a file is left in %TEMP%\emo. `live`
// and `hold` need the Spotify app playing a song.
// `render` uses a second player in the page and calls export_audio directly, skipping
// the save dialog.

import { execFileSync, spawn } from 'node:child_process';
import { readdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';

const PORT = 9229;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const args = process.argv.slice(2);
let exe = fileURLToPath(new URL('../src-tauri/target/debug/emo.exe', import.meta.url));
if (args[0] === '--exe') {
  exe = args[1];
  args.splice(0, 2);
}
const [scenario, ...rest] = args;

// Its own browser data folder: an emo window that is already open would otherwise share
// its browser process with the test's emo, and that process has no debugging port.
const browserData = join(tmpdir(), 'emo-e2e-webview');

async function start() {
  const emo = spawn(exe, [], {
    env: {
      ...process.env,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
      WEBVIEW2_USER_DATA_FOLDER: browserData,
    },
    stdio: 'ignore',
  });
  let page;
  for (let i = 0; i < 100 && !page; i++) {
    await sleep(200);
    try {
      const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
      page = targets.find((t) => t.type === 'page');
    } catch {}
  }
  if (!page) throw new Error('emo did not open its window');
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve) => (ws.onopen = resolve));
  let id = 0;
  const pending = new Map();
  ws.onmessage = (message) => {
    const data = JSON.parse(message.data);
    pending.get(data.id)?.(data);
    pending.delete(data.id);
  };
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      pending.set(++id, (data) => (data.error ? reject(new Error(`${method}: ${data.error.message}`)) : resolve(data.result)));
      ws.send(JSON.stringify({ id, method, params }));
    });
  const evaluate = async (expression) => {
    const result = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
    return result.result.value;
  };
  while (!(await evaluate("!!document.getElementById('title')"))) await sleep(100);
  return { pid: emo.pid, send, evaluate, stop: () => (ws.close(), emo.kill()) };
}

const state = `({
  status: document.getElementById('status').hidden ? '' : document.getElementById('status-text').textContent,
  error: document.getElementById('status').classList.contains('error'),
  title: document.getElementById('title').textContent,
  subtitle: document.getElementById('subtitle').textContent,
  time: document.getElementById('time').textContent,
  playing: document.getElementById('player').classList.contains('playing'),
})`;

async function waitFor(emo, expression, ms = 15000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(100)) {
    const value = await emo.evaluate(expression);
    if (value) return value;
  }
  throw new Error(`timed out waiting for ${expression}`);
}

/** Picks a file in the Open input; resolves when its title shows or an error does. */
async function open(emo, file) {
  const stem = file.split(/[\\/]/).pop().replace(/\.[^.]+$/, '');
  await emo.evaluate("document.getElementById('status').hidden = true; document.getElementById('status').className = 'status'; document.getElementById('title').textContent = ''");
  const { result } = await emo.send('Runtime.evaluate', { expression: "document.getElementById('file')" });
  await emo.send('DOM.setFileInputFiles', { files: [file], objectId: result.objectId });
  return waitFor(emo, `(() => { const s = ${state}; return (s.title === ${JSON.stringify(stem)} && !s.status) || s.error ? s : null })()`);
}

async function setRange(emo, id, value, change = false) {
  await emo.evaluate(`{ const e = document.getElementById('${id}'); e.value = ${value}; e.dispatchEvent(new Event('input')); ${change ? "e.dispatchEvent(new Event('change'));" : ''} }`);
}

/** A PowerShell script that posts a press on the title bar's close button to emo's window. */
function pressCloseScript(pid) {
  return `
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class Press {
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  public static bool Close(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      var title = new StringBuilder(64); GetWindowText(h, title, 64);
      if (p == pid && title.ToString() == "emo") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    // WM_NCLBUTTONDOWN on HTCLOSE
    return found != IntPtr.Zero && PostMessage(found, 0xA1, (IntPtr)20, IntPtr.Zero);
  }
}
'@
if (-not [Press]::Close(${pid})) { throw 'no emo window' }`;
}

function filesIn(dir) {
  try {
    return readdirSync(dir, { recursive: true }).filter((name) => statSync(join(dir, name)).isFile());
  } catch {
    return [];
  }
}

let failed = false;
const check = (ok, text) => {
  console.log(ok ? '  ok  ' : '  FAIL', text);
  if (!ok) failed = true;
};

const scenarios = {
  async formats(emo, files) {
    for (const file of files) {
      const s = await open(emo, file);
      console.log(file.split(/[\\/]/).pop().padEnd(20), s.error ? `error: ${s.status}` : `ok ${s.time}`);
    }
  },

  async play(emo, [file]) {
    await open(emo, file);
    await sleep(1500);
    const playing = await emo.evaluate(state);
    check(playing.playing && playing.time.startsWith('0:01'), `plays as soon as it opens: ${playing.time}`);
    await setRange(emo, 'speed', 0.5);
    // 1.5 s at 1x plus 2.4 s at 0.5x is 2.7 s of song, heard as 5.4 s: mid-second, so a
    // small startup delay doesn't flip the rounded display.
    await sleep(2400);
    const slow = await emo.evaluate(state);
    check(slow.time.startsWith('0:05'), `at 0.5x, 1.5 s + 2.4 s shows as 0:05: ${slow.time}`);
    await setRange(emo, 'seek', 0.5, true);
    await sleep(200);
    console.log('  after seeking to half:', (await emo.evaluate(state)).time);
    await emo.evaluate("document.getElementById('play').click()");
    const paused = (await emo.evaluate(state)).time;
    await sleep(800);
    const later = await emo.evaluate(state);
    check(!later.playing && later.time === paused, `pause holds: ${paused} -> ${later.time}`);
  },

  async link(emo, urls) {
    for (const url of urls) {
      console.log(url);
      await emo.evaluate(`{ document.getElementById('title').textContent = ''; document.getElementById('link').value = ${JSON.stringify(url)}; document.getElementById('link-form').requestSubmit(); }`);
      const start = Date.now();
      let last = '';
      for (;;) {
        const s = await emo.evaluate(state);
        const line = s.status || (s.title ? `loaded "${s.title}" / ${s.subtitle} ${s.time}` : '');
        if (line !== last) console.log(`  ${((Date.now() - start) / 1000).toFixed(1)}s ${line}`);
        last = line;
        if (s.error || (s.title && !s.status)) break;
        if (Date.now() - start > 300000) throw new Error('timed out');
        await sleep(250);
      }
      if (!(await emo.evaluate(state)).error) {
        await sleep(1200);
        const s = await emo.evaluate(state);
        check(s.playing && s.time.startsWith('0:01'), `plays as soon as it loads: ${s.time}`);
        await emo.evaluate("document.getElementById('play').click()");
      }
      const left = filesIn(join(tmpdir(), 'emo'));
      check(left.length === 0, `no files left in %TEMP%\\emo (${left.length})`);
    }
  },

  // Opens the spotify tab at `speed` for `seconds`, then goes back to the song tab. Prints each jump
  // and join with what emo saw as it comes, what the tab shows when that changes, and how far behind
  // it is every 10 s. Slowed down, emo should pause and rewind Spotify to stay within its lead, and
  // join over the fades on the sound. Needs a Spotify app that plays; prints no song names.
  async live(emo, [seconds = '8', speed = '1']) {
    const liveState = `({
      waiting: !document.getElementById('live-waiting').hidden,
      now: !document.getElementById('live-now').hidden,
      titled: document.getElementById('live-title').textContent !== '',
      state: document.getElementById('live-state').textContent,
      songs: window.liveSongs,
      paused: window.livePaused,
      behind: document.getElementById('live-behind').textContent,
      joins: JSON.parse(document.getElementById('live').dataset.joins ?? '{}'),
      jumps: Number(document.getElementById('live').dataset.jumps ?? 0),
      log: JSON.parse(document.getElementById('live').dataset.log ?? '[]'),
      error: document.getElementById('live-error').hidden ? '' : document.getElementById('live-error').textContent,
    })`;
    await setRange(emo, 'live-speed', Number(speed));
    // Counts song changes, and each time the tab turns to "paused in spotify", which a look every
    // second could miss.
    await emo.evaluate(`{
      window.liveSongs = 0;
      window.livePaused = 0;
      const watch = (id, changed) => {
        let last = document.getElementById(id).textContent;
        new MutationObserver(() => {
          const text = document.getElementById(id).textContent;
          if (text !== last) changed(text, last);
          last = text;
        }).observe(document.getElementById(id), { childList: true });
      };
      watch('live-title', (_, last) => { if (last) window.liveSongs++; });
      watch('live-state', (text) => { if (text === 'paused in spotify') window.livePaused++; });
    }`);
    await emo.evaluate("document.getElementById('tab-spotify').click()");
    let s = {};
    let most = 0;
    let printed = 0; // log entries printed so far
    let shown = '';
    for (let i = 1; i <= Number(seconds); i++) {
      await sleep(1000);
      s = await emo.evaluate(liveState);
      most = Math.max(most, parseFloat(s.behind) || 0);
      for (const entry of s.log.filter((e) => e.n > printed)) {
        console.log(`  ${i}s`, JSON.stringify(entry));
        printed = entry.n;
      }
      const { waiting, now, titled, state, songs, paused, error } = s;
      const line = JSON.stringify({ waiting, now, titled, state, songs, paused, error });
      if (line !== shown || i % 10 === 0) console.log(`  ${i}s`, line, s.behind);
      shown = line;
      if (s.error) break;
    }
    check(/^\d+\.\d s behind spotify$/.test(s.behind), `shows how far behind spotify: ${s.behind}`);
    // Nobody touches Spotify during the test, so emo should never see the user jump or pause.
    check(s.jumps === 0, `no jumps seen: ${s.jumps}`);
    check(s.paused === 0, `never showed "paused in spotify": ${s.paused}`);
    if (Number(speed) < 1) {
      // Over silence a join by timing can't be heard; anywhere else it must match on the sound.
      const { matched = 0, silent = 0, timed = 0, plain = 0 } = s.joins;
      check(matched + silent > 0 && timed + plain === 0, `every join matched on the sound or fell in silence: ${JSON.stringify(s.joins)}`);
      check(most < 8, `stays within its lead: at most ${most.toFixed(1)} s behind`);
    }
    await emo.evaluate("document.getElementById('tab-song').click()");
    await sleep(1500);
  },

  // Presses the title bar's close button and holds it while the spotify tab plays at 1×, and checks
  // that sound keeps reaching the worklet. The press is posted to the window; Windows' button loop
  // then holds emo's main thread until the real mouse button comes up, so the run ends by closing
  // emo. At 1× emo never pauses Spotify, and the guard puts Spotify's level back. Needs a Spotify
  // app that plays.
  async hold(emo) {
    // Notes each stretch of sound sent to the worklet, with when.
    await emo.evaluate(`{
      window.sent = [];
      const post = MessagePort.prototype.postMessage;
      MessagePort.prototype.postMessage = function (message, ...rest) {
        if (message?.samples) window.sent.push([performance.now(), message.samples.length / 2]);
        return post.call(this, message, ...rest);
      };
    }`);
    await emo.evaluate("document.getElementById('tab-spotify').click()");
    // The page's text says "playing from spotify" before Spotify reports anything: wait for its
    // report, and for sound.
    try {
      await waitFor(emo, "!document.getElementById('live-now').hidden && document.getElementById('live-state').textContent === 'playing from spotify' && window.sent.length > 0", 5000);
    } catch {
      throw new Error('no sound came in: is Spotify playing?');
    }
    await sleep(3000);
    const pressed = await emo.evaluate('performance.now()');
    execFileSync('powershell', ['-NoProfile', '-Command', pressCloseScript(emo.pid)]);
    await sleep(500);
    // The main thread is held: a call into Rust doesn't come back.
    const answered = await emo.evaluate(
      "Promise.race([window.__TAURI__.core.invoke('cancel_fetch').then(() => true), new Promise((r) => setTimeout(() => r(false), 1000))])",
    );
    check(!answered, 'the held close button holds the main thread');
    await sleep(2000);
    const frames = await emo.evaluate(`(() => {
      const now = performance.now();
      const sum = (from, to) => window.sent.filter(([at]) => at >= from && at < to).reduce((all, [, n]) => all + n, 0);
      return { before: sum(${pressed} - 2000, ${pressed}) / 2, held: sum(${pressed} + 500, now) / ((now - ${pressed} - 500) / 1000) };
    })()`);
    console.log(`  frames a second sent to the worklet: ${Math.round(frames.before)} before the press, ${Math.round(frames.held)} while held`);
    check(frames.held > frames.before * 0.9, 'sound keeps coming while the close button is held');
  },

  async render(emo, [file, speed, reverb, out = '']) {
    const format = out.endsWith('.wav') ? 'wav' : 'mp3';
    const result = await emo.evaluate(`(async () => {
      const { Player } = await import('./engine.js');
      const text = atob(${JSON.stringify(readFileSync(file).toString('base64'))});
      const input = new Uint8Array(text.length);
      for (let i = 0; i < text.length; i++) input[i] = text.charCodeAt(i);
      const player = new Player();
      await player.load(input.buffer);
      player.setSpeed(${Number(speed)});
      player.setReverb(${Number(reverb)});
      const t0 = performance.now();
      const r = await player.render();
      const t1 = performance.now();
      let sum = 0, peak = 0;
      for (const d of r.channels) for (let i = 0; i < r.frames; i++) { sum += d[i] * d[i]; peak = Math.max(peak, Math.abs(d[i])); }
      const info = { seconds: +(r.frames / r.sampleRate).toFixed(2), rmsDb: +(10 * Math.log10(sum / (2 * r.frames))).toFixed(1), peak: +peak.toFixed(3), renderMs: Math.round(t1 - t0) };
      if (${JSON.stringify(out)}) {
        const json = new TextEncoder().encode(JSON.stringify({ path: ${JSON.stringify(out)}, format: '${format}', sampleRate: r.sampleRate, title: 'emo test', artist: 'emo' }));
        const jsonLength = Math.ceil(json.length / 4) * 4;
        const bytes = new Uint8Array(4 + jsonLength + r.frames * 8);
        new DataView(bytes.buffer).setUint32(0, jsonLength, true);
        bytes.fill(32, 4, 4 + jsonLength);
        bytes.set(json, 4);
        const samples = new Float32Array(bytes.buffer, 4 + jsonLength, r.frames * 2);
        for (let i = 0; i < r.frames; i++) { samples[2 * i] = r.channels[0][i]; samples[2 * i + 1] = r.channels[1][i]; }
        const t2 = performance.now();
        await window.__TAURI__.core.invoke('export_audio', bytes);
        info.saveMs = Math.round(performance.now() - t2);
      }
      await player.ctx.close();
      return info;
    })()`);
    console.log(`${file.split(/[\\/]/).pop()} at ${speed}x, reverb ${reverb}:`, JSON.stringify(result));
  },
};

if (!scenarios[scenario]) {
  console.log('Scenarios:', Object.keys(scenarios).join(', '));
  process.exit(1);
}
const emo = await start();
try {
  await scenarios[scenario](emo, rest);
} finally {
  emo.stop();
  // The browser processes close a moment after emo does.
  for (let i = 0; i < 20; i++) {
    try {
      rmSync(browserData, { recursive: true, force: true });
      break;
    } catch {
      await sleep(250);
    }
  }
}
process.exit(failed ? 1 : 0);
