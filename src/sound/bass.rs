//! The bass boost (docs/sound.md, *Bass boost*): a low shelf, the RBJ cookbook's, that raises
//! everything under `BASS_FREQ` by up to `BASS_MAX_DB`.

/// The shelf's corner, in Hz.
const BASS_FREQ: f64 = 120.0;
/// The boost at 100%, in dB.
pub const BASS_MAX_DB: f64 = 12.0;

/// A stereo low shelf, in transposed direct form II.
pub struct Shelf {
    /// b0, b1, b2, a1, a2, divided by a0.
    coefficients: [f64; 5],
    /// Two state values per channel.
    state: [[f64; 2]; 2],
}

impl Shelf {
    /// A shelf boosting by `db` at `rate`.
    pub fn new(db: f64, rate: u32) -> Shelf {
        let mut shelf = Shelf {
            coefficients: [1.0, 0.0, 0.0, 0.0, 0.0],
            state: [[0.0; 2]; 2],
        };
        shelf.set(db, rate);
        shelf
    }

    /// Changes the boost; the state is kept, so a gliding boost plays on smoothly.
    pub fn set(&mut self, db: f64, rate: u32) {
        let a = 10f64.powf(db / 40.0);
        let w = std::f64::consts::TAU * BASS_FREQ / rate as f64;
        let (sin, cos) = w.sin_cos();
        // A shelf slope of 1: the steepest without a bump.
        let alpha = sin / 2.0 * std::f64::consts::SQRT_2;
        let root = 2.0 * a.sqrt() * alpha;
        let b0 = a * ((a + 1.0) - (a - 1.0) * cos + root);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos - root);
        let a0 = (a + 1.0) + (a - 1.0) * cos + root;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos);
        let a2 = (a + 1.0) + (a - 1.0) * cos - root;
        self.coefficients = [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0];
    }

    /// Forgets all input.
    pub fn clear(&mut self) {
        self.state = [[0.0; 2]; 2];
    }

    /// One frame through the shelf.
    pub fn frame(&mut self, frame: [f32; 2]) -> [f32; 2] {
        let [b0, b1, b2, a1, a2] = self.coefficients;
        let mut out = [0.0; 2];
        for (channel, (input, state)) in frame.into_iter().zip(&mut self.state).enumerate() {
            let x = input as f64;
            let y = b0 * x + state[0];
            state[0] = b1 * x - a1 * y + state[1];
            state[1] = b2 * x - a2 * y;
            out[channel] = y as f32;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The level a tone at `freq` comes out at, in dB.
    fn gain_at(db: f64, freq: f64) -> f64 {
        let rate = 48000;
        let mut shelf = Shelf::new(db, rate);
        let tone = |i: usize| (std::f64::consts::TAU * freq * i as f64 / rate as f64).sin() as f32;
        let (mut peak_in, mut peak_out) = (0f32, 0f32);
        for i in 0..rate as usize {
            let out = shelf.frame([tone(i); 2]);
            // After half a second the filter has settled.
            if i > rate as usize / 2 {
                peak_in = peak_in.max(tone(i).abs());
                peak_out = peak_out.max(out[0].abs());
            }
        }
        20.0 * (peak_out / peak_in).log10() as f64
    }

    #[test]
    fn boosts_the_bass_and_leaves_the_rest() {
        assert!((gain_at(BASS_MAX_DB, 30.0) - BASS_MAX_DB).abs() < 0.5);
        assert!((gain_at(BASS_MAX_DB, BASS_FREQ) - BASS_MAX_DB / 2.0).abs() < 0.5);
        assert!(gain_at(BASS_MAX_DB, 2000.0).abs() < 0.2);
        assert!(gain_at(BASS_MAX_DB, 10000.0).abs() < 0.05);
    }

    #[test]
    fn passes_untouched_at_zero() {
        let mut shelf = Shelf::new(0.0, 44100);
        for i in 0..1000 {
            let x = (i as f32 * 0.37).sin();
            let [l, r] = shelf.frame([x, -x]);
            assert!((l - x).abs() < 1e-6 && (r + x).abs() < 1e-6);
        }
    }
}
