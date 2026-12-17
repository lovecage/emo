//! Reading a song at any speed and sample rate with a windowed-sinc kernel (docs/sound.md,
//! *Speed*). One output frame is a weighted sum of the source frames around a fractional position.
//! Its cutoff sits at `RESAMPLE_CUTOFF` of the lower of the two Nyquist frequencies, so a song read
//! faster than its rate (sped up, or a higher file rate) doesn't alias.

use std::sync::OnceLock;

/// Zero crossings of the kernel on each side at full cutoff. More makes the cutoff steeper.
const RESAMPLE_ZEROS: usize = 48;
/// Kernel table entries per zero crossing; values between them are interpolated.
const RESAMPLE_PHASES: usize = 512;
/// Where the cutoff sits, as a fraction of the lower Nyquist frequency.
const RESAMPLE_CUTOFF: f64 = 0.95;
/// The Kaiser window's shape: higher keeps more out of the stopband and widens the transition.
const RESAMPLE_BETA: f64 = 9.0;

/// Source frames, read by index; outside the source, silence.
pub trait Frames {
    fn frame(&self, index: i64) -> [f32; 2];
}

/// A song's channels. A mono song passes the same slice twice.
pub struct Slices<'a>(pub &'a [f32], pub &'a [f32]);

impl Frames for Slices<'_> {
    fn frame(&self, index: i64) -> [f32; 2] {
        match usize::try_from(index) {
            Ok(i) if i < self.0.len() => [self.0[i], self.1[i]],
            _ => [0.0, 0.0],
        }
    }
}

/// The kernel's right half, `RESAMPLE_PHASES` entries per zero crossing, with one entry past the end.
fn table() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let i0 = |x: f64| {
            // The modified Bessel function of the first kind, order 0, by its series.
            let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
            while term > 1e-12 * sum {
                term *= (x / (2.0 * k)).powi(2);
                sum += term;
                k += 1.0;
            }
            sum
        };
        let size = RESAMPLE_ZEROS * RESAMPLE_PHASES;
        (0..=size + 1)
            .map(|i| {
                let u = i as f64 / RESAMPLE_PHASES as f64;
                if u >= RESAMPLE_ZEROS as f64 {
                    return 0.0;
                }
                let sinc = if i == 0 {
                    1.0
                } else {
                    (std::f64::consts::PI * u).sin() / (std::f64::consts::PI * u)
                };
                let edge = u / RESAMPLE_ZEROS as f64;
                let window = i0(RESAMPLE_BETA * (1.0 - edge * edge).sqrt()) / i0(RESAMPLE_BETA);
                (sinc * window) as f32
            })
            .collect()
    })
}

/// Reads frames at fractional positions. Holds the weights of the last frame read.
#[derive(Default)]
pub struct Resampler {
    weights: Vec<f32>,
}

impl Resampler {
    /// How many source frames on each side of a position a read at `step` uses. A caller feeding a
    /// source as it arrives keeps this many ahead.
    pub fn reach(step: f64) -> usize {
        (RESAMPLE_ZEROS as f64 / cutoff(step)).ceil() as usize + 1
    }

    /// The frame at `position` in source frames, read `step` source frames per output frame.
    pub fn frame(&mut self, source: &impl Frames, position: f64, step: f64) -> [f32; 2] {
        // Read at the source's own rate and on a sample: the sample itself, untouched.
        if step == 1.0 && position.fract() == 0.0 {
            return source.frame(position as i64);
        }
        let table = table();
        let cutoff = cutoff(step);
        let reach = RESAMPLE_ZEROS as f64 / cutoff;
        let first = (position - reach).ceil() as i64;
        let last = (position + reach).floor() as i64;
        let scale = cutoff * RESAMPLE_PHASES as f64;
        self.weights.clear();
        let mut total = 0.0f32;
        for index in first..=last {
            let at = ((index as f64 - position).abs() * scale) as f32;
            let whole = at as usize;
            let weight = if whole + 1 < table.len() {
                let a = table[whole];
                a + (table[whole + 1] - a) * (at - whole as f32)
            } else {
                0.0
            };
            self.weights.push(weight);
            total += weight;
        }
        let mut out = [0.0f32; 2];
        for (index, &weight) in (first..=last).zip(&self.weights) {
            let [left, right] = source.frame(index);
            out[0] += left * weight;
            out[1] += right * weight;
        }
        // Scaled by the weights' sum, so the level of the bass is exactly kept.
        if total != 0.0 {
            out[0] /= total;
            out[1] /= total;
        }
        out
    }
}

/// The kernel's cutoff for reading `step` source frames per output frame, as a fraction of the
/// source's Nyquist frequency.
fn cutoff(step: f64) -> f64 {
    RESAMPLE_CUTOFF * (1.0 / step).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frequency: f64, rate: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (i as f64 * frequency * std::f64::consts::TAU / rate).sin() as f32)
            .collect()
    }

    /// Reads `source` at `step` and returns the output's level of `frequency` (at `out_rate`) and
    /// its level of everything else, as root-mean-square amplitudes, away from the edges.
    fn levels(source: &[f32], step: f64, frequency: f64, out_rate: f64) -> (f64, f64) {
        let mut resampler = Resampler::default();
        let frames = Slices(source, source);
        let count = (source.len() as f64 / step) as usize;
        let out: Vec<f64> = (0..count)
            .map(|i| resampler.frame(&frames, i as f64 * step, step)[0] as f64)
            .collect();
        let range = count / 4..count * 3 / 4;
        // Project onto the expected sine and cosine; the rest is distortion or aliasing.
        let (mut s, mut c) = (0.0, 0.0);
        for i in range.clone() {
            let phase = i as f64 * frequency * std::f64::consts::TAU / out_rate;
            s += out[i] * phase.sin();
            c += out[i] * phase.cos();
        }
        let n = range.len() as f64;
        let (s, c) = (2.0 * s / n, 2.0 * c / n);
        let mut rest = 0.0;
        for i in range {
            let phase = i as f64 * frequency * std::f64::consts::TAU / out_rate;
            rest += (out[i] - s * phase.sin() - c * phase.cos()).powi(2);
        }
        (((s * s + c * c) / 2.0).sqrt(), (rest / n).sqrt())
    }

    #[test]
    fn keeps_a_tone_clean_when_slowed() {
        // 10 kHz in a 44.1 kHz song played at 0.8× on a 48 kHz device comes out at 8 kHz.
        let step = 0.8 * 44100.0 / 48000.0;
        let source = tone(10000.0, 44100.0, 44100);
        let (level, rest) = levels(&source, step, 8000.0, 48000.0);
        assert!((level - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.01, "{level}");
        assert!(rest < 1e-3, "{rest}");
    }

    #[test]
    fn keeps_a_high_tone_in_the_passband() {
        // 18 kHz at 44.1 kHz, read at the source's rate with a fractional offset.
        let source = tone(18000.0, 44100.0, 44100);
        let mut resampler = Resampler::default();
        let frames = Slices(&source, &source);
        let out: Vec<f32> = (0..44100)
            .map(|i| resampler.frame(&frames, i as f64 + 0.37, 1.0)[0])
            .collect();
        let peak = out[10000..30000].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!((peak - 1.0).abs() < 0.02, "{peak}");
    }

    #[test]
    fn removes_what_would_alias_when_sped_up() {
        // 20 kHz at 48 kHz read at 1.5×: 30 kHz, above the output's Nyquist. It must be gone, not
        // folded back down to 18 kHz.
        let source = tone(20000.0, 48000.0, 48000);
        let mut resampler = Resampler::default();
        let frames = Slices(&source, &source);
        let out: Vec<f32> = (0..32000)
            .map(|i| resampler.frame(&frames, i as f64 * 1.5, 1.5)[0])
            .collect();
        let rms = (out[8000..24000].iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / 16000.0).sqrt();
        assert!(rms < 1e-3, "{rms}");
    }

    #[test]
    fn passes_samples_through_at_one() {
        let source = tone(1000.0, 48000.0, 1000);
        let mut resampler = Resampler::default();
        let frames = Slices(&source, &source);
        for i in 0..1000 {
            assert_eq!(resampler.frame(&frames, i as f64, 1.0)[0], source[i]);
        }
    }

    #[test]
    fn keeps_the_bass_level() {
        let source = vec![0.5f32; 20000];
        let mut resampler = Resampler::default();
        let frames = Slices(&source, &source);
        for step in [0.5, 0.73, 1.0, 1.37, 3.1] {
            let v = resampler.frame(&frames, 10000.123, step)[1];
            assert!((v - 0.5).abs() < 1e-5, "{step}: {v}");
        }
    }
}
