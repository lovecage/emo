//! The feeder thread: moves the sound the player asks for from `join::Stream` into the player's
//! ring (sound/live.rs), and passes jumps on. Only what the player asks for leaves the stream, so
//! the worker can still cut sound that hasn't been heard.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::join::Stream;
use crate::sound::live::Ring;

/// How often the feeder looks at what the player asks for. Well within what the player keeps ready.
const FEED_EVERY: Duration = Duration::from_millis(5);

/// Runs until `stop`.
pub fn feed(ring: &Ring, stream: &Mutex<Stream>, rate: u32, stop: &AtomicBool) {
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
