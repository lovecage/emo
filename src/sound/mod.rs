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

/// The dry and wet gains for a reverb amount from 0 (dry) to 1 (all reverb): equal power, so the
/// mix is as loud at every amount.
pub fn mix_gains(amount: f64) -> (f64, f64) {
    let angle = amount * std::f64::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}
