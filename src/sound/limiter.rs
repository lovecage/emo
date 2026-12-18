//! The limiter (docs/sound.md, *Limiter*): the last step of playback and export. It turns the
//! sound down just enough, just before a peak, that nothing goes over `LIMIT_CEILING`, and lets it
//! back up over `LIMIT_RELEASE`. It looks `LIMIT_LOOKAHEAD` ahead, so everything is that late.

use std::collections::VecDeque;

/// Nothing comes out louder than this.
pub const LIMIT_CEILING: f32 = 0.95;
/// Seconds the limiter sees ahead: it turns the sound down over this long before a peak.
const LIMIT_LOOKAHEAD: f64 = 0.005;
/// Seconds the gain takes to come back about two-thirds of the way after a peak.
const LIMIT_RELEASE: f64 = 0.1;

/// A stereo look-ahead peak limiter, both channels turned down together.
pub struct Limiter {
    /// The last `lookahead` frames in, played out that late.
    delay: Vec<[f32; 2]>,
    /// Where the delay is read and written.
    at: usize,
    /// The gains each frame in the window needs, rising from the front: the front is the lowest.
    needed: VecDeque<(usize, f32)>,
    /// Frames taken so far.
    count: usize,
    /// The lowest needed gain, released slowly back up.
    held: f64,
    release: f64,
    /// The last `lookahead` held gains, averaged so the gain ramps down instead of jumping.
    ramp: Vec<f64>,
    ramp_sum: f64,
}

impl Limiter {
    pub fn new(rate: u32) -> Limiter {
        let lookahead = ((LIMIT_LOOKAHEAD * rate as f64).round() as usize).max(1);
        Limiter {
            delay: vec![[0.0; 2]; lookahead],
            at: 0,
            needed: VecDeque::with_capacity(lookahead + 2),
            count: 0,
            held: 1.0,
            release: 1.0 - (-1.0 / (LIMIT_RELEASE * rate as f64)).exp(),
            ramp: vec![1.0; lookahead],
            ramp_sum: lookahead as f64,
        }
    }

    /// Frames between a frame going in and coming out.
    pub fn latency(&self) -> usize {
        self.delay.len()
    }

    /// Takes a frame and gives back the one from `latency` frames before, limited.
    pub fn frame(&mut self, frame: [f32; 2]) -> [f32; 2] {
        let lookahead = self.delay.len();
        let peak = frame[0].abs().max(frame[1].abs());
        let need = if peak > LIMIT_CEILING {
            LIMIT_CEILING / peak
        } else {
            1.0
        };
        // The lowest gain any frame from `lookahead` ago up to this one needs.
        while self.needed.back().is_some_and(|&(_, g)| g >= need) {
            self.needed.pop_back();
        }
        self.needed.push_back((self.count, need));
        while self.needed.front().is_some_and(|&(i, _)| i + lookahead < self.count) {
            self.needed.pop_front();
        }
        let lowest = self.needed.front().map_or(1.0, |&(_, g)| g) as f64;
        self.held = if lowest < self.held {
            lowest
        } else {
            self.held + (lowest - self.held) * self.release
        };
        // Every held gain averaged here is at most what the frame coming out needs.
        let slot = self.count % lookahead;
        self.ramp_sum += self.held - self.ramp[slot];
        self.ramp[slot] = self.held;
        let gain = (self.ramp_sum / lookahead as f64).min(1.0) as f32;
        let out = self.delay[self.at];
        self.delay[self.at] = frame;
        self.at = (self.at + 1) % lookahead;
        self.count += 1;
        [out[0] * gain, out[1] * gain]
    }

    /// Limits interleaved stereo in place, `latency` frames late.
    pub fn process(&mut self, out: &mut [f32]) {
        for frame in out.chunks_exact_mut(2) {
            [frame[0], frame[1]] = self.frame([frame[0], frame[1]]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_goes_over_the_ceiling() {
        let rate = 48000;
        let mut limiter = Limiter::new(rate);
        let latency = limiter.latency();
        // Quiet, then a burst four times too loud, then quiet again.
        let input = |i: usize| {
            let level = if (10000..20000).contains(&i) { 3.8 } else { 0.5 };
            [(i as f32 * 0.05).sin() * level, (i as f32 * 0.07).cos() * level]
        };
        let mut peak = 0f32;
        for i in 0..60000 + latency {
            let out = limiter.frame(input(i));
            peak = peak.max(out[0].abs()).max(out[1].abs());
            if i >= latency {
                // Quiet stretches well before the burst pass untouched.
                let source = input(i - latency);
                if i - latency < 9000 {
                    assert_eq!(out, source);
                }
            }
        }
        assert!(peak <= LIMIT_CEILING + 1e-6, "{peak}");
    }

    #[test]
    fn comes_back_up_after_a_peak() {
        let mut limiter = Limiter::new(48000);
        limiter.frame([4.0, 0.0]);
        for _ in 0..48000 {
            limiter.frame([0.5, 0.5]);
        }
        let out = limiter.frame([0.5, 0.5]);
        assert!((out[0] - 0.5).abs() < 1e-4, "{}", out[0]);
    }
}
