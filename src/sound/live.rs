//! The spotify tab's sound between Spotify mode's feeder thread and the player (docs/live.md, *The
//! sound path*). The feeder writes captured sound into a ring; the audio thread reads it at the
//! chosen speed. Only `AHEAD` of sound leaves `join::Stream`, so a cut can still drop what isn't
//! heard yet.
//!
//! Each counter has one writer. The feeder writes sound before the `written` that covers it, and on a
//! jump `cleared_at` before `clears`; the player reads `written` before `clears`, so it never plays
//! sound from before a jump it hasn't seen.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::resample::{Frames, Resampler};

/// Frames the ring holds: far more than `AHEAD` at any rate.
const RING_FRAMES: usize = 1 << 16;
/// Seconds of song the player keeps ready in the ring.
const AHEAD: f64 = 0.15;

pub struct Ring {
    samples: Box<[AtomicU32]>,
    /// The capture's sample rate.
    pub rate: u32,
    // Written by the feeder:
    /// Frames written so far.
    written: AtomicU64,
    /// Jumps so far.
    clears: AtomicU64,
    /// `written` at the last jump: the sound before it is dropped.
    cleared_at: AtomicU64,
    /// Seconds of sound still held in the stream beyond the ring, as f64 bits.
    waiting: AtomicU64,
    // Written by the player:
    /// Frames it wants written so far.
    wanted: AtomicU64,
    /// The oldest frame it still reads.
    oldest: AtomicU64,
    /// Where it is playing, in frames, as f64 bits.
    played: AtomicU64,
}

impl Ring {
    pub fn new(rate: u32) -> Ring {
        Ring {
            samples: (0..RING_FRAMES * 2).map(|_| AtomicU32::new(0)).collect(),
            rate,
            written: AtomicU64::new(0),
            clears: AtomicU64::new(0),
            cleared_at: AtomicU64::new(0),
            waiting: AtomicU64::new(0),
            wanted: AtomicU64::new(0),
            oldest: AtomicU64::new(0),
            played: AtomicU64::new(0),
        }
    }

    /// Frames the player asks for now, within the room the ring has.
    pub fn wanted(&self) -> usize {
        let wanted = self.wanted.load(Ordering::Acquire);
        let room = self.oldest.load(Ordering::Acquire) + RING_FRAMES as u64;
        let written = self.written.load(Ordering::Relaxed);
        wanted.min(room).saturating_sub(written) as usize
    }

    /// The feeder: appends interleaved stereo sound, and how much the stream still holds beyond it.
    pub fn write(&self, samples: &[f32], waiting: f64) {
        let written = self.written.load(Ordering::Relaxed);
        for (i, frame) in samples.chunks_exact(2).enumerate() {
            let at = (written as usize + i) % RING_FRAMES * 2;
            self.samples[at].store(frame[0].to_bits(), Ordering::Relaxed);
            self.samples[at + 1].store(frame[1].to_bits(), Ordering::Relaxed);
        }
        self.written
            .store(written + (samples.len() / 2) as u64, Ordering::Release);
        self.waiting.store(waiting.to_bits(), Ordering::Release);
    }

    /// The feeder: the user moved Spotify, so the player drops what it hasn't played.
    pub fn clear(&self) {
        self.cleared_at
            .store(self.written.load(Ordering::Relaxed), Ordering::Release);
        self.clears.fetch_add(1, Ordering::Release);
    }

    /// Frames the player has played, by the count `write` gives them.
    pub fn played(&self) -> f64 {
        f64::from_bits(self.played.load(Ordering::Acquire))
    }

    /// Frame `index` by `write`'s count, for the window's rings; silence once it's overwritten or
    /// before it's written.
    pub fn frame(&self, index: i64) -> [f32; 2] {
        let to = self.written.load(Ordering::Acquire);
        let from = to.saturating_sub(RING_FRAMES as u64);
        Written { ring: self, from, to }.frame(index)
    }

    /// Seconds of song between what Spotify plays and what emo plays.
    pub fn behind(&self) -> f64 {
        let written = self.written.load(Ordering::Acquire) as f64;
        let played = f64::from_bits(self.played.load(Ordering::Acquire));
        (written - played).max(0.0) / self.rate as f64 + f64::from_bits(self.waiting.load(Ordering::Acquire))
    }
}

/// The ring's frames by their number since the start; outside what's written, silence.
struct Written<'a> {
    ring: &'a Ring,
    from: u64,
    to: u64,
}

impl Frames for Written<'_> {
    fn frame(&self, index: i64) -> [f32; 2] {
        match u64::try_from(index) {
            Ok(i) if i >= self.from && i < self.to => {
                let at = i as usize % RING_FRAMES * 2;
                [
                    f32::from_bits(self.ring.samples[at].load(Ordering::Relaxed)),
                    f32::from_bits(self.ring.samples[at + 1].load(Ordering::Relaxed)),
                ]
            }
            _ => [0.0, 0.0],
        }
    }
}

/// The audio thread's side: plays the ring at `speed`.
pub struct Reader {
    pub ring: std::sync::Arc<Ring>,
    position: f64,
    clears: u64,
    pub speed: f64,
    pub paused: bool,
}

impl Reader {
    pub fn new(ring: std::sync::Arc<Ring>, speed: f64) -> Reader {
        Reader {
            ring,
            position: 0.0,
            clears: 0,
            speed,
            paused: false,
        }
    }

    /// Adds the next `out.len() / 2` frames, interleaved stereo, into `out`. `rate`: the output's.
    pub fn play(&mut self, out: &mut [f32], rate: u32, resampler: &mut Resampler) {
        let ring = &*self.ring;
        let written = ring.written.load(Ordering::Acquire);
        let clears = ring.clears.load(Ordering::Acquire);
        if clears != self.clears {
            self.clears = clears;
            self.position = self.position.max(ring.cleared_at.load(Ordering::Acquire) as f64);
        }
        let step = self.speed * ring.rate as f64 / rate as f64;
        let reach = Resampler::reach(step) as f64;
        let frames = Written {
            ring,
            from: ring.oldest.load(Ordering::Relaxed),
            to: written,
        };
        for frame in out.chunks_exact_mut(2) {
            // Paused, or waiting for sound: silence, and the position holds.
            if self.paused || self.position + reach >= written as f64 {
                continue;
            }
            let [left, right] = resampler.frame(&frames, self.position, step);
            frame[0] += left;
            frame[1] += right;
            self.position += step;
        }
        let whole = self.position.floor() as u64;
        ring.oldest
            .store(whole.saturating_sub(reach as u64 + 1), Ordering::Release);
        let ahead = (AHEAD * ring.rate as f64 * self.speed).ceil() as u64;
        ring.wanted.store(whole + reach as u64 + ahead, Ordering::Release);
        ring.played.store(self.position.to_bits(), Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn plays_what_is_written_and_drops_it_on_a_jump() {
        let ring = Arc::new(Ring::new(48000));
        let mut reader = Reader::new(ring.clone(), 1.0);
        let mut resampler = Resampler::default();
        let mut out = vec![0.0; 200];
        // Nothing written: silence, and the player asks for sound.
        reader.play(&mut out, 48000, &mut resampler);
        assert!(out.iter().all(|v| *v == 0.0));
        assert!(ring.wanted() > 0);
        let sound: Vec<f32> = (0..1000).flat_map(|i| [i as f32, -(i as f32)]).collect();
        ring.write(&sound, 0.0);
        reader.play(&mut out, 48000, &mut resampler);
        assert_eq!(&out[..6], &[0.0, 0.0, 1.0, -1.0, 2.0, -2.0]);
        // What has played can still be looked at.
        assert_eq!(ring.frame(1), [1.0, -1.0]);
        assert_eq!((ring.frame(-1), ring.frame(1000)), ([0.0; 2], [0.0; 2]));
        assert!((ring.behind() - 900.0 / 48000.0).abs() < 1e-9);
        // A jump drops the rest of what was written.
        ring.clear();
        ring.write(&[7.0, 7.0].repeat(500), 0.0);
        out.fill(0.0);
        reader.play(&mut out, 48000, &mut resampler);
        assert_eq!(&out[..2], &[7.0, 7.0]);
    }

    #[test]
    fn holds_while_paused() {
        let ring = Arc::new(Ring::new(48000));
        let mut reader = Reader::new(ring.clone(), 1.0);
        let mut resampler = Resampler::default();
        ring.write(&[0.5; 2000], 0.25);
        reader.paused = true;
        let mut out = vec![0.0; 100];
        reader.play(&mut out, 48000, &mut resampler);
        assert!(out.iter().all(|v| *v == 0.0));
        assert!((ring.behind() - (1000.0 / 48000.0 + 0.25)).abs() < 1e-9);
    }
}
