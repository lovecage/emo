//! emo's sound (docs/sound.md): a song decoded into memory, played through one resampler (pitch
//! follows speed) and the bass boost, then a dry and a reverb path mixed with equal-power gains, then
//! the limiter. Export renders the same chain offline, so the file sounds like what was heard.

pub mod bass;
pub mod beats;
pub mod decode;
pub mod limiter;
pub mod live;
pub mod player;
pub mod render;
pub mod resample;
pub mod reverb;
pub mod spectrum;
mod windows_decode;

/// Speed slider range.
pub const SPEED_MIN: f64 = 0.5;
pub const SPEED_MAX: f64 = 1.5;

/// Seconds a slider's change glides over, so a moving slider makes no zipper noise.
pub const MIX_SMOOTHING: f64 = 0.015;

/// A decoded song: one or two channels at the file's own sample rate. A mono song plays the same
/// channel on both sides.
pub struct Song {
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
}

impl Song {
    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    /// Length in song seconds.
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.rate as f64
    }

    /// Channel 0 or 1; a mono song's only channel for both.
    pub fn channel(&self, index: usize) -> &[f32] {
        &self.channels[index.min(self.channels.len() - 1)]
    }
}

/// The loudness of `parts` stretches of a song, the loudest being 1: the window's seek bar.
pub fn waveform(song: &Song, parts: usize) -> Vec<f32> {
    let (left, right, frames) = (song.channel(0), song.channel(1), song.frames());
    let mut loudness: Vec<f32> = (0..parts)
        .map(|i| {
            let from = i * frames / parts;
            let to = ((i + 1) * frames / parts).clamp(from, frames);
            let power: f64 = (from..to)
                .map(|f| (left[f] as f64).powi(2) + (right[f] as f64).powi(2))
                .sum();
            (power / (2 * (to - from).max(1)) as f64).sqrt() as f32
        })
        .collect();
    let loudest = loudness.iter().copied().fold(0.0, f32::max);
    if loudest > 0.0 {
        loudness.iter_mut().for_each(|v| *v /= loudest);
    }
    loudness
}

/// The dry and wet gains for a reverb amount from 0 (dry) to 1 (all reverb): equal power, so the
/// mix is as loud at every amount.
pub fn mix_gains(amount: f64) -> (f64, f64) {
    let angle = amount * std::f64::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_a_songs_loudness_along_its_length() {
        let song = |sound: Vec<f32>| Song {
            rate: 100,
            channels: vec![sound],
        };
        let wave = waveform(&song([vec![0.0; 50], vec![0.25; 50], vec![-0.5; 100]].concat()), 4);
        assert_eq!(wave, [0.0, 0.5, 1.0, 1.0]);
        assert_eq!(waveform(&song(vec![0.0; 10]), 4), [0.0; 4]);
        // Shorter than its parts.
        assert_eq!(waveform(&song(vec![1.0; 2]), 4).len(), 4);
    }
}
