//! What the window's rings show (docs/window.md, *The rings*): how loud each part of the sound is
//! now, in each ear, from a short stretch around the moment being played.

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

/// Bands per ear, from `LOW` to `HIGH` in even musical steps.
const BANDS: usize = 40;
const LOW: f32 = 38.0;
const HIGH: f32 = 11_000.0;
/// The heights of one ring: the left ear's bands, then the right's, bass in the middle.
pub const HEIGHTS: usize = 2 * BANDS;
/// Frames in one stretch.
const SIZE: usize = 4096;
/// The level that shows as nothing, in dB, and what each octave above 100 Hz is lifted by, since
/// music gets quieter towards the treble.
const FLOOR_DB: f32 = 46.0;
const TILT_DB: f32 = 3.8;
/// How fast a band rises and falls, per second.
const RISE: f32 = 26.0;
const FALL: f32 = 7.0;
/// The bass boost as the rings show it: this many dB at 100%, under `BOOSTED_BELOW` Hz.
const BOOST_DB: f32 = 10.0;
const BOOSTED_BELOW: f32 = 160.0;
/// The lowest bands, whose average is the bass.
const BASS_BANDS: usize = 7;
/// The highest bands over which one ear turns into the other.
const SHARED: usize = 6;
/// `Lift` takes this many seconds to forget most of a loud moment, and lifts no sound whose peaks
/// stay under `LIFT_FLOOR`.
const LIFT_MEMORY: f32 = 8.0;
const LIFT_FLOOR: f32 = 3e-4;

pub struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buffer: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    bands: [[f32; BANDS]; 2],
}

impl Default for Spectrum {
    fn default() -> Spectrum {
        let fft = FftPlanner::new().plan_fft_forward(SIZE);
        let turn = std::f32::consts::TAU / SIZE as f32;
        Spectrum {
            scratch: vec![Complex::default(); fft.get_inplace_scratch_len()],
            fft,
            window: (0..SIZE).map(|i| 0.5 - 0.5 * (turn * i as f32).cos()).collect(),
            buffer: vec![Complex::default(); SIZE],
            bands: [[0.0; BANDS]; 2],
        }
    }
}

impl Spectrum {
    /// Moves the bands `dt` seconds towards the sound around frame `at`. `frame` reads one, `rate`
    /// is the frames heard a second (the sound's rate times its speed), `boost` the bass boost.
    pub fn step(&mut self, frame: impl Fn(i64) -> [f32; 2], at: i64, rate: f32, boost: f32, dt: f32) {
        // Both ears in one transform: left as the real part, right as the imaginary.
        let first = at - SIZE as i64 / 2;
        for (i, (value, window)) in self.buffer.iter_mut().zip(&self.window).enumerate() {
            let [left, right] = frame(first + i as i64);
            *value = Complex::new(left * window, right * window);
        }
        self.fft.process_with_scratch(&mut self.buffer, &mut self.scratch);
        let hz = rate / SIZE as f32;
        let edge = |band: f32| LOW * (HIGH / LOW).powf(band / BANDS as f32);
        // The square of a full-scale tone's peak through the window.
        let full = (SIZE as f32 / 4.0).powi(2);
        for band in 0..BANDS {
            let low = ((edge(band as f32) / hz) as usize).max(1);
            let high = ((edge(band as f32 + 1.0) / hz).ceil() as usize).clamp(low + 1, SIZE / 2);
            let mut power = [0f32; 2];
            for k in low.min(high - 1)..high {
                let (x, y) = (self.buffer[k], self.buffer[SIZE - k].conj());
                power[0] = power[0].max(((x + y) * 0.5).norm_sqr());
                power[1] = power[1].max(((x - y) * 0.5).norm_sqr());
            }
            let centre = edge(band as f32 + 0.5);
            let lift = TILT_DB * (centre / 100.0).log2().max(-1.0)
                + if centre < BOOSTED_BELOW { boost * BOOST_DB } else { 0.0 };
            for (ear, power) in power.iter().enumerate() {
                let db = 10.0 * (power / full + 1e-9).log10() + lift;
                let level = ((db + FLOOR_DB) / FLOOR_DB).clamp(0.0, 1.25);
                let now = &mut self.bands[ear][band];
                let speed = if level > *now { RISE } else { FALL };
                *now += (level - *now) * (1.0 - (-speed * dt).exp());
            }
        }
    }

    pub fn clear(&mut self) {
        self.bands = [[0.0; BANDS]; 2];
    }

    /// How loud the bass is, about 0 to 1.
    pub fn bass(&self) -> f32 {
        self.bands.iter().flat_map(|ear| &ear[..BASS_BANDS]).sum::<f32>() / (2 * BASS_BANDS) as f32
    }

    /// The ring's heights: from the left ear's treble through the bass to the right ear's treble.
    pub fn heights(&self) -> [f32; HEIGHTS] {
        let mut row = [0f32; HEIGHTS];
        for band in 0..BANDS {
            row[BANDS - 1 - band] = self.bands[0][band];
            row[BANDS + band] = self.bands[1][band];
        }
        // The ears share the deepest bass, so the ring has no step in its middle.
        for i in 0..3 {
            let middle = (row[BANDS - 1 - i] + row[BANDS + i]) / 2.0;
            row[BANDS - 1 - i] = middle;
            row[BANDS + i] = middle;
        }
        // And they meet at the top, where the highest bands turn into each other.
        for i in 0..SHARED {
            let (left, right) = (i, HEIGHTS - 1 - i);
            let toward = (row[right] - row[left]) / 2.0 * (1.0 - i as f32 / SHARED as f32);
            row[left] += toward;
            row[right] -= toward;
        }
        for (i, height) in row.iter_mut().enumerate() {
            let away = (i as f32 - (BANDS as f32 - 0.5)).abs();
            if away < 9.0 {
                *height *= 0.80 + 0.32 * (1.0 - away / 9.0).powf(1.4);
            }
        }
        row
    }
}

/// Brings live sound to the level of a song's own file (the spotify tab). Spotify's volume slider
/// acts before emo hears the sound, and the rings and the beats shouldn't shrink with it.
#[derive(Default)]
pub struct Lift {
    /// The loudest sample lately.
    peak: f32,
    /// The first frame not looked at yet.
    next: i64,
}

impl Lift {
    /// What to multiply the sound around frame `at` by, `dt` seconds after the last time.
    pub fn follow(&mut self, frame: impl Fn(i64) -> [f32; 2], at: i64, dt: f32) -> f32 {
        // As far ahead as the bands look.
        let end = at + SIZE as i64 / 2;
        let newest = (self.next.clamp(end - SIZE as i64, end)..end)
            .flat_map(frame)
            .fold(0.0, |peak: f32, sample| peak.max(sample.abs()));
        self.next = end;
        self.peak = newest.max(self.peak * (-dt / LIFT_MEMORY).exp()).max(LIFT_FLOOR);
        1.0 / self.peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The band that's loudest in each ear after half a second of `sound`.
    fn loudest(sound: impl Fn(i64) -> [f32; 2], rate: f32) -> [usize; 2] {
        let mut spectrum = Spectrum::default();
        for i in 0..30 {
            spectrum.step(&sound, i * 800, rate, 0.0, 1.0 / 60.0);
        }
        spectrum
            .bands
            .map(|ear| (0..BANDS).max_by(|a, b| ear[*a].total_cmp(&ear[*b])).unwrap())
    }

    fn tone(hz: f32, i: i64) -> f32 {
        0.5 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()
    }

    #[test]
    fn keeps_the_ears_and_the_pitches_apart() {
        let [left, right] = loudest(|i| [tone(100.0, i), tone(4000.0, i)], 48_000.0);
        let band = |hz: f32| ((hz / LOW).ln() / (HIGH / LOW).ln() * BANDS as f32) as usize;
        assert!(left.abs_diff(band(100.0)) <= 1, "{left}");
        assert!(right.abs_diff(band(4000.0)) <= 1, "{right}");
        // Slowed to half, a tone sounds an octave lower.
        let slowed = loudest(|i| [tone(4000.0, i); 2], 24_000.0)[0];
        assert!(slowed.abs_diff(band(2000.0)) <= 1, "{slowed}");
    }

    #[test]
    fn the_ears_meet_at_the_top() {
        let mut spectrum = Spectrum::default();
        for _ in 0..30 {
            spectrum.step(|i| [tone(10_500.0, i), 0.0], 0, 48_000.0, 0.0, 1.0 / 60.0);
        }
        let row = spectrum.heights();
        assert!(row[0] > 0.1 && (row[0] - row[HEIGHTS - 1]).abs() < 1e-6);
    }

    #[test]
    fn quiet_live_sound_shows_as_loud_as_a_file() {
        let bass = |volume: f32| {
            let (mut spectrum, mut lift) = (Spectrum::default(), Lift::default());
            for i in 0..60 {
                let frame = |i: i64| [volume * tone(60.0, i); 2];
                let gain = lift.follow(frame, i * 800, 1.0 / 60.0);
                spectrum.step(|i| frame(i).map(|v| v * gain), i * 800, 48_000.0, 0.0, 1.0 / 60.0);
            }
            spectrum.bass()
        };
        assert!(bass(1.0) > 0.3);
        assert!((bass(0.003) - bass(1.0)).abs() < 0.01);
        assert!(bass(0.0) < 1e-3);
        // What's left under a silence stays small.
        assert!(bass(1e-5) < 0.5 * bass(1.0), "{}", bass(1e-5));
    }

    #[test]
    fn silence_settles_to_nothing() {
        let mut spectrum = Spectrum::default();
        for _ in 0..30 {
            spectrum.step(|i| [tone(60.0, i); 2], 0, 48_000.0, 0.0, 1.0 / 60.0);
        }
        assert!(spectrum.bass() > 0.3);
        for _ in 0..180 {
            spectrum.step(|_| [0.0; 2], 0, 48_000.0, 0.0, 1.0 / 60.0);
        }
        assert!(spectrum.heights().iter().all(|h| *h < 1e-3));
    }
}
