//! The spotify tab's sound on its way to the window: a WebView2 shared buffer, mapped into emo and
//! into the page, that the feeder thread writes captured sound into and the page reads from. No
//! stretch of sound goes through emo's main thread, which Windows holds while a title-bar button is
//! held down (docs/live.md, *The sound path*).
//!
//! The buffer starts with `SLOTS` counters (f64), then a ring of `RING_FRAMES` frames of f32 stereo.
//! Each counter has one writer. The feeder writes sound before the `WRITTEN` that covers it, and on
//! a jump `CLEARED_AT` before `CLEARS`; the page reads `WRITTEN` before `CLEARS`, so it never takes
//! sound from before a jump it hasn't seen. live.js holds the page's side.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::webview::PlatformWebview;
use tauri::Webview;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Environment12, ICoreWebView2SharedBuffer, ICoreWebView2_17,
    COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_WRITE,
};
use windows::core::{Interface, PCWSTR};

use super::join::Stream;

/// Frames the ring holds: far more than the page asks for ahead (`AHEAD` in live.js) at any rate.
const RING_FRAMES: usize = 1 << 16;
/// How often the feeder looks at what the page asks for. Well within `AHEAD`.
const FEED_EVERY: Duration = Duration::from_millis(5);
/// How long `share` waits for the main thread to make the buffer.
const SHARE_WAIT: Duration = Duration::from_secs(5);

// The counters, by slot. Written by the feeder:
/// Frames written into the ring so far.
const WRITTEN: usize = 0;
/// Jumps so far.
const CLEARS: usize = 1;
/// `WRITTEN` at the last jump: the sound before it is dropped.
const CLEARED_AT: usize = 2;
/// Seconds of sound still held beyond the ring.
const WAITING: usize = 3;
// Written by the page:
/// Frames it wants written so far.
const WANTED: usize = 4;
/// Frames it has copied out so far.
const TAKEN: usize = 5;
const SLOTS: usize = 8;

thread_local! {
    /// The shared buffer, kept on the main thread, where WebView2's objects live.
    static SHARED: RefCell<Option<ICoreWebView2SharedBuffer>> = const { RefCell::new(None) };
}

pub struct Ring {
    base: *mut u8,
    written: u64,
    clears: u64,
}

// Only the feeder uses the memory through a `Ring`, and `stop` ends the feeder before `close`.
unsafe impl Send for Ring {}

impl Ring {
    /// Makes the buffer and posts it to the page, on the main thread, where WebView2's calls go.
    /// `session`: the page's number for this start of Spotify mode, so it takes only this buffer.
    pub fn share(webview: &Webview, session: u32) -> Result<Ring, String> {
        let (sent, made) = channel();
        webview
            .with_webview(move |platform| {
                let _ = sent.send(unsafe { make(platform, session) }.map_err(|e| e.to_string()));
            })
            .map_err(|e| e.to_string())?;
        // From the main thread, `with_webview` has already run it.
        let base = made
            .recv_timeout(SHARE_WAIT)
            .map_err(|_| "the window didn't make the sound buffer".to_string())?
            .map_err(|e| format!("couldn't share sound with the window ({e})"))?;
        Ok(Ring {
            base: base as *mut u8,
            written: 0,
            clears: 0,
        })
    }

    fn counter(&self, slot: usize) -> &AtomicU64 {
        // The buffer is page-aligned and starts with the counters.
        unsafe { &*(self.base as *const AtomicU64).add(slot) }
    }

    fn get(&self, slot: usize) -> f64 {
        f64::from_bits(self.counter(slot).load(Ordering::Acquire))
    }

    fn set(&self, slot: usize, value: f64) {
        self.counter(slot).store(value.to_bits(), Ordering::Release);
    }

    /// Frames the page asks for now, within the room the ring has.
    fn wanted(&self) -> usize {
        let wanted = self.get(WANTED) as u64;
        let room = self.get(TAKEN) as u64 + RING_FRAMES as u64;
        wanted.min(room).saturating_sub(self.written) as usize
    }

    /// Writes interleaved stereo sound after what's written, and how much is still held beyond it.
    fn write(&mut self, samples: &[f32], waiting: f64) {
        let ring = unsafe { self.base.add(SLOTS * 8) } as *mut f32;
        for (i, frame) in samples.chunks_exact(2).enumerate() {
            let at = (self.written as usize + i) % RING_FRAMES * 2;
            unsafe {
                ring.add(at).write(frame[0]);
                ring.add(at + 1).write(frame[1]);
            }
        }
        self.written += (samples.len() / 2) as u64;
        self.set(WRITTEN, self.written as f64);
        self.set(WAITING, waiting);
    }

    /// The user moved Spotify: the page drops what it hasn't played.
    fn clear(&mut self) {
        self.clears += 1;
        self.set(CLEARED_AT, self.written as f64);
        self.set(CLEARS, self.clears as f64);
    }
}

/// Creates the buffer, keeps it in `SHARED` and posts it to the page. Returns its address.
unsafe fn make(platform: PlatformWebview, session: u32) -> windows::core::Result<usize> {
    unsafe {
        let environment: ICoreWebView2Environment12 = platform.environment().cast()?;
        let buffer = environment.CreateSharedBuffer((SLOTS * 8 + RING_FRAMES * 2 * 4) as u64)?;
        let mut base = std::ptr::null_mut();
        buffer.Buffer(&mut base)?;
        let webview: ICoreWebView2_17 = platform.controller().CoreWebView2()?.cast()?;
        let data: Vec<u16> = format!("{{\"frames\":{RING_FRAMES},\"session\":{session}}}")
            .encode_utf16()
            .chain([0])
            .collect();
        webview.PostSharedBufferToScript(
            &buffer,
            COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_WRITE,
            PCWSTR(data.as_ptr()),
        )?;
        if let Some(old) = SHARED.with(|shared| shared.replace(Some(buffer))) {
            let _ = old.Close();
        }
        Ok(base as usize)
    }
}

/// Frees the buffer once the feeder has ended. On the main thread, where `share` made it.
pub fn close() {
    if let Some(buffer) = SHARED.with(|shared| shared.take()) {
        let _ = unsafe { buffer.Close() };
    }
}

/// The feeder thread: moves the sound the page asks for from the stream into the ring, and passes
/// jumps on, until `stop`.
pub fn feed(mut ring: Ring, stream: Arc<Mutex<Stream>>, rate: u32, stop: Arc<AtomicBool>) {
    let mut clears = 0;
    while !stop.load(Ordering::SeqCst) {
        let wanted = ring.wanted();
        let (samples, cleared, held) = {
            let mut stream = stream.lock().unwrap();
            (stream.take(wanted), stream.clears(), stream.held_frames())
        };
        if cleared != clears {
            clears = cleared;
            ring.clear();
        }
        ring.write(&samples, held as f64 / rate as f64);
        std::thread::sleep(FEED_EVERY);
    }
}
