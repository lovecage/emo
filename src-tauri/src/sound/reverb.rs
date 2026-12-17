//! The hall: a seeded impulse response, and the convolution that applies it (docs/sound.md,
//! *The hall*). Playback convolves in partitions that grow along the impulse; export in large
//! blocks across threads. Both compute the same convolution.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

// The hall's impulse response: seeded noise, so playback and export use the same one.
/// Seconds; also the tail an export adds.
pub const REVERB_LENGTH: f64 = 4.0;
/// Seconds for the tail to fall 60 dB.
const REVERB_DECAY: f64 = 3.5;
/// Seconds of silence before the reverb starts. Playback's first partition fits inside it.
const REVERB_PREDELAY: f64 = 0.02;
/// Seconds for the reverb to build up.
const REVERB_ATTACK: f64 = 0.05;
/// Seconds of fade-out at the impulse's end.
const REVERB_FADE: f64 = 0.1;
/// Hz the tail's treble fades down to.
const REVERB_DARK: f64 = 1200.0;
/// Hz of extra treble at the tail's start.
const REVERB_BRIGHT: f64 = 8000.0;
/// Seconds for that extra treble to fall by 1/e.
const REVERB_DARKEN: f64 = 0.8;
const REVERB_SEED: u32 = 0x656d6f;

/// Playback's largest partition, in frames. Its block is computed in one go, so a larger one makes a
/// longer burst of work on the audio thread.
const LIVE_BLOCK_MAX: usize = 8192;
/// Each partition size along the impulse is this many times the one before.
const LIVE_BLOCK_GROWTH: usize = 4;
/// Export's partition, in frames.
const OFFLINE_BLOCK: usize = 1 << 16;

/// The impulse's two channels.
pub type Impulse = Arc<[Vec<f32>; 2]>;

/// The two channels of the hall at `rate`, built once per rate.
pub fn impulse(rate: u32) -> Impulse {
    static BUILT: OnceLock<Mutex<HashMap<u32, Impulse>>> = OnceLock::new();
    let mut built = BUILT.get_or_init(Default::default).lock().unwrap();
    built.entry(rate).or_insert_with(|| Arc::new(build(rate))).clone()
}

/// mulberry32, as the window's `random()` computed it.
fn random(mut seed: u32) -> impl FnMut() -> f64 {
    move || {
        seed = seed.wrapping_add(0x6d2b79f5);
        let mut t = (seed ^ (seed >> 15)).wrapping_mul(1 | seed);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        (t ^ (t >> 14)) as f64 / 4294967296.0
    }
}

/// Two decorrelated channels of decaying noise whose treble fades faster than its bass. Scaled so
/// frequencies below the low-pass pass at unity gain: the wet path is about as loud as the dry one.
fn build(rate: u32) -> [Vec<f32>; 2] {
    let rate = rate as f64;
    let length = (REVERB_LENGTH * rate).round() as usize;
    let start = (REVERB_PREDELAY * rate).round() as usize;
    let fade_start = length - (REVERB_FADE * rate).round() as usize;
    let mut next = random(REVERB_SEED);
    let mut channel = || {
        let mut data = vec![0.0f32; length];
        let (mut lowpass, mut energy) = (0.0, 0.0);
        for (i, sample) in data.iter_mut().enumerate().skip(start) {
            let t = (i - start) as f64 / rate;
            let cutoff = REVERB_DARK + REVERB_BRIGHT * (-t / REVERB_DARKEN).exp();
            let a = (-2.0 * std::f64::consts::PI * cutoff / rate).exp();
            lowpass = (1.0 - a) * (next() * 2.0 - 1.0) + a * lowpass;
            let mut envelope = (-6.9078 * t / REVERB_DECAY).exp() * (t / REVERB_ATTACK).min(1.0);
            if i > fade_start {
                envelope *= (length - i) as f64 / (length - fade_start) as f64;
            }
            *sample = (lowpass * envelope) as f32;
            // The unfiltered noise's power: uniform noise has variance 1/3.
            energy += envelope * envelope / 3.0;
        }
        let scale = 1.0 / energy.sqrt();
        for sample in &mut data[start..] {
            *sample = (*sample as f64 * scale) as f32;
        }
        data
    };
    let left = channel();
    [left, channel()]
}

/// The FFTs for one block size, shared by every segment of that size.
fn ffts(block: usize) -> (Arc<dyn Fft<f32>>, Arc<dyn Fft<f32>>) {
    static PLANNER: OnceLock<Mutex<FftPlanner<f32>>> = OnceLock::new();
    let mut planner = PLANNER.get_or_init(|| Mutex::new(FftPlanner::new())).lock().unwrap();
    (planner.plan_fft_forward(2 * block), planner.plan_fft_inverse(2 * block))
}

/// One stretch of the impulse, convolved block by block (uniformly partitioned overlap-save). Two
/// real channels share each complex FFT: the left as the real part, the right as the imaginary.
struct Segment {
    block: usize,
    /// Where the stretch starts in the impulse, in frames.
    offset: usize,
    /// Each partition's left and right spectra, `block + 1` bins, scaled for the inverse FFT.
    spectra: Arc<Vec<[Vec<Complex32>; 2]>>,
    /// The latest input blocks' spectra, newest at `head`.
    history: Vec<[Vec<Complex32>; 2]>,
    head: usize,
    /// The last two input blocks.
    window: [Vec<f32>; 2],
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    buffer: Vec<Complex32>,
    scratch: Vec<Complex32>,
    sum: [Vec<Complex32>; 2],
}

impl Segment {
    /// The stretch `offset .. offset + length` of `impulse`, in partitions of `block`.
    fn new(impulse: &[Vec<f32>; 2], block: usize, offset: usize, length: usize) -> Segment {
        let (forward, inverse) = ffts(block);
        let size = 2 * block;
        let scratch_len = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        let mut scratch = vec![Complex32::default(); scratch_len];
        let partitions = length.div_ceil(block);
        let scale = 1.0 / size as f32;
        let spectra = (0..partitions)
            .map(|p| {
                let mut buffer = vec![Complex32::default(); size];
                for (n, value) in buffer.iter_mut().take(block).enumerate() {
                    let at = offset + p * block + n;
                    if at < (offset + length).min(impulse[0].len()) {
                        *value = Complex32::new(impulse[0][at], impulse[1][at]);
                    }
                }
                forward.process_with_scratch(&mut buffer, &mut scratch);
                let [mut left, mut right] = split(&buffer);
                for bin in left.iter_mut().chain(right.iter_mut()) {
                    *bin *= scale;
                }
                [std::mem::take(&mut left), std::mem::take(&mut right)]
            })
            .collect();
        let bins = vec![Complex32::default(); block + 1];
        Segment {
            block,
            offset,
            spectra: Arc::new(spectra),
            history: vec![[bins.clone(), bins.clone()]; partitions],
            head: 0,
            window: [vec![0.0; size], vec![0.0; size]],
            forward,
            inverse,
            buffer: vec![Complex32::default(); size],
            scratch,
            sum: [bins.clone(), bins],
        }
    }

    /// A segment with the same stretch and its own state, for another thread.
    fn fresh(&self) -> Segment {
        let bins = vec![Complex32::default(); self.block + 1];
        Segment {
            block: self.block,
            offset: self.offset,
            spectra: self.spectra.clone(),
            history: vec![[bins.clone(), bins.clone()]; self.history.len()],
            head: 0,
            window: [vec![0.0; 2 * self.block], vec![0.0; 2 * self.block]],
            forward: self.forward.clone(),
            inverse: self.inverse.clone(),
            buffer: vec![Complex32::default(); 2 * self.block],
            scratch: vec![Complex32::default(); self.scratch.len()],
            sum: [bins.clone(), bins],
        }
    }

    fn clear(&mut self) {
        for spectra in &mut self.history {
            for bins in spectra {
                bins.fill(Complex32::default());
            }
        }
        for channel in &mut self.window {
            channel.fill(0.0);
        }
    }

    /// Takes one block of input from `window`'s second half and leaves the stretch's output for it in
    /// `out`: what the stretch adds `offset` frames after each input frame.
    fn process(&mut self, out: [&mut [f32]; 2]) {
        let block = self.block;
        for (n, value) in self.buffer.iter_mut().enumerate() {
            *value = Complex32::new(self.window[0][n], self.window[1][n]);
        }
        self.forward.process_with_scratch(&mut self.buffer, &mut self.scratch);
        self.head = (self.head + 1) % self.history.len();
        let [left, right] = &mut self.history[self.head];
        split_into(&self.buffer, left, right);
        for channel in 0..2 {
            let sum = &mut self.sum[channel];
            sum.fill(Complex32::default());
            for (p, spectra) in self.spectra.iter().enumerate() {
                let input = &self.history[(self.head + self.history.len() - p) % self.history.len()][channel];
                for ((s, x), h) in sum.iter_mut().zip(input).zip(&spectra[channel]) {
                    *s += x * h;
                }
            }
        }
        // Both real outputs in one inverse FFT: the left as the real part, the right as the imaginary.
        let size = 2 * block;
        let i = Complex32::new(0.0, 1.0);
        for k in 0..=block {
            self.buffer[k] = self.sum[0][k] + i * self.sum[1][k];
        }
        for k in 1..block {
            self.buffer[size - k] = self.sum[0][k].conj() + i * self.sum[1][k].conj();
        }
        self.inverse.process_with_scratch(&mut self.buffer, &mut self.scratch);
        let [out_left, out_right] = out;
        for n in 0..block {
            let value = self.buffer[block + n];
            out_left[n] = value.re;
            out_right[n] = value.im;
        }
        // The current block becomes the previous one.
        for channel in &mut self.window {
            channel.copy_within(block.., 0);
        }
    }
}

/// The left and right half spectra, `N/2 + 1` bins each, of a complex FFT of left + i·right.
fn split(buffer: &[Complex32]) -> [Vec<Complex32>; 2] {
    let bins = buffer.len() / 2 + 1;
    let mut left = vec![Complex32::default(); bins];
    let mut right = vec![Complex32::default(); bins];
    split_into(buffer, &mut left, &mut right);
    [left, right]
}

fn split_into(buffer: &[Complex32], left: &mut [Complex32], right: &mut [Complex32]) {
    let size = buffer.len();
    for k in 0..left.len() {
        let z = buffer[k];
        let mirror = buffer[(size - k) % size].conj();
        left[k] = (z + mirror) * 0.5;
        // (z − mirror) / 2i
        let d = z - mirror;
        right[k] = Complex32::new(d.im * 0.5, -d.re * 0.5);
    }
}

/// Playback's convolution: no delay beyond the hall's own. The first partition fits in the hall's
/// silent start, so each partition's output is ready before it is heard.
pub struct Convolver {
    segments: Vec<Segment>,
    /// Input frames each segment has taken into its current block.
    filled: Vec<usize>,
    /// Output waiting to be heard, by frame time.
    ahead: [Vec<f32>; 2],
    time: usize,
    out: [Vec<f32>; 2],
}

impl Convolver {
    pub fn new(rate: u32) -> Convolver {
        let impulse = impulse(rate);
        let start = (REVERB_PREDELAY * rate as f64).round() as usize;
        let length = impulse[0].len();
        // Partitions of `first`, then each `LIVE_BLOCK_GROWTH` times larger, up to `LIVE_BLOCK_MAX`.
        // A partition of size b starts b frames into the impulse, so its block is done in time.
        let first = prev_power_of_two(start.clamp(1, LIVE_BLOCK_MAX));
        let mut segments = Vec::new();
        let mut block = first;
        while block < length {
            let next = block * LIVE_BLOCK_GROWTH;
            let end = if next > LIVE_BLOCK_MAX {
                length
            } else {
                next.min(length)
            };
            segments.push(Segment::new(&impulse, block, block, end - block));
            if end == length {
                break;
            }
            block = next;
        }
        let reach = segments
            .iter()
            .map(|s| s.offset + s.block)
            .max()
            .unwrap_or(1)
            .next_power_of_two()
            * 2;
        let biggest = segments.iter().map(|s| s.block).max().unwrap_or(1);
        Convolver {
            filled: vec![0; segments.len()],
            segments,
            ahead: [vec![0.0; reach], vec![0.0; reach]],
            time: 0,
            out: [vec![0.0; biggest], vec![0.0; biggest]],
        }
    }

    /// Forgets all input: the reverb starts again from silence.
    pub fn clear(&mut self) {
        for segment in &mut self.segments {
            segment.clear();
        }
        self.filled.fill(0);
        for channel in &mut self.ahead {
            channel.fill(0.0);
        }
    }

    /// Replaces `left` and `right` with the hall's response to them.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mask = self.ahead[0].len() - 1;
        for n in 0..left.len() {
            for (s, segment) in self.segments.iter_mut().enumerate() {
                let at = segment.block + self.filled[s];
                segment.window[0][at] = left[n];
                segment.window[1][at] = right[n];
                self.filled[s] += 1;
                if self.filled[s] == segment.block {
                    self.filled[s] = 0;
                    let block = segment.block;
                    let [out_left, out_right] = &mut self.out;
                    segment.process([&mut out_left[..block], &mut out_right[..block]]);
                    // The block's first input frame was `block - 1` frames ago.
                    let base = self.time + 1 - block + segment.offset;
                    for i in 0..block {
                        self.ahead[0][(base + i) & mask] += out_left[i];
                        self.ahead[1][(base + i) & mask] += out_right[i];
                    }
                }
            }
            let at = self.time & mask;
            left[n] = std::mem::take(&mut self.ahead[0][at]);
            right[n] = std::mem::take(&mut self.ahead[1][at]);
            self.time += 1;
        }
    }
}

fn prev_power_of_two(n: usize) -> usize {
    1 << (usize::BITS - 1 - n.leading_zeros())
}

/// Export's convolution: the hall's response to `input`, `frames` long, split across threads.
/// `progress` gets the fraction done.
pub fn convolve(input: [&[f32]; 2], rate: u32, frames: usize, progress: &(dyn Fn(f64) + Sync)) -> [Vec<f32>; 2] {
    let impulse = impulse(rate);
    let block = OFFLINE_BLOCK;
    let template = Segment::new(&impulse, block, 0, impulse[0].len());
    let partitions = template.history.len();
    let blocks = frames.div_ceil(block);
    let mut out = [vec![0.0f32; blocks * block], vec![0.0f32; blocks * block]];
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(blocks.max(1));
    let per_thread = blocks.div_ceil(threads.max(1));
    let done = AtomicUsize::new(0);
    let [out_left, out_right] = &mut out;
    // Writes input block `k` into the segment's window.
    let load = |segment: &mut Segment, k: usize| {
        for (channel, source) in input.iter().enumerate() {
            let window = &mut segment.window[channel][block..];
            let start = (k * block).min(source.len());
            let end = ((k + 1) * block).min(source.len());
            window[..end - start].copy_from_slice(&source[start..end]);
            window[end - start..].fill(0.0);
        }
    };
    std::thread::scope(|scope| {
        let chunks = out_left
            .chunks_mut(per_thread * block)
            .zip(out_right.chunks_mut(per_thread * block))
            .enumerate();
        for (t, (left, right)) in chunks {
            let mut segment = template.fresh();
            let (done, load) = (&done, &load);
            scope.spawn(move || {
                let first = t * per_thread;
                // The blocks before this thread's first fill the history its first block uses.
                let mut discard = [vec![0.0; block], vec![0.0; block]];
                for k in first.saturating_sub(partitions)..first {
                    load(&mut segment, k);
                    let [a, b] = &mut discard;
                    segment.process([a, b]);
                }
                for (i, (l, r)) in left.chunks_mut(block).zip(right.chunks_mut(block)).enumerate() {
                    load(&mut segment, first + i);
                    segment.process([l, r]);
                    let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
                    progress(finished as f64 / blocks as f64);
                }
            });
        }
    });
    for channel in &mut out {
        channel.truncate(frames);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The convolution done the plain way, for `frames` output frames.
    fn direct(input: &[f32], impulse: &[f32], frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                let mut sum = 0.0f64;
                for (j, h) in impulse.iter().enumerate().take(n + 1) {
                    if let Some(x) = input.get(n - j) {
                        sum += *x as f64 * *h as f64;
                    }
                }
                sum as f32
            })
            .collect()
    }

    fn noise(frames: usize, seed: u32) -> Vec<f32> {
        let mut next = random(seed);
        (0..frames).map(|_| (next() * 2.0 - 1.0) as f32).collect()
    }

    #[test]
    fn builds_the_windows_hall() {
        // Values of the window's impulseChannels (ui/engine.js until the full-Rust change), run in
        // Node on 2026-12-17: [frame, left, right].
        let expected: [(u32, &[(usize, f64, f64)]); 2] = [
            (
                48000,
                &[
                    (960, 0.0, 0.0),
                    (961, -0.000002772394736894057, 1.3817044930419797e-7),
                    (1000, 0.00015210210403893143, 0.00006452346133301035),
                    (5000, -0.0041016326285898685, 0.0014624156756326556),
                    (50000, -0.0004696181567851454, 0.0007233126671053469),
                    (191000, 9.418504731684152e-8, -1.9290568786800577e-7),
                ],
            ),
            (
                44100,
                &[
                    (960, -0.0004831836558878422, 0.0002775418688543141),
                    (1000, 0.00010439781181048602, 0.000033516756957396865),
                    (5000, 0.004356126766651869, -0.0073973978869616985),
                    (50000, -0.00045002103433944285, 0.00042197288712486625),
                ],
            ),
        ];
        for (rate, values) in expected {
            let hall = impulse(rate);
            assert_eq!(hall[0].len(), (REVERB_LENGTH * rate as f64).round() as usize);
            for &(i, left, right) in values {
                for (got, want) in [(hall[0][i] as f64, left), (hall[1][i] as f64, right)] {
                    assert!(
                        (got - want).abs() <= want.abs() * 1e-5 + 1e-12,
                        "{rate} {i}: {got} vs {want}"
                    );
                }
            }
        }
    }

    #[test]
    fn plays_the_same_as_plain_convolution() {
        // Checked over the first 20 000 frames of a 48 kHz hall: every partition size gets used.
        let rate = 48000;
        let hall = impulse(rate);
        let input = [noise(6000, 1), noise(6000, 2)];
        let frames = 20000;
        let expected = [direct(&input[0], &hall[0], frames), direct(&input[1], &hall[1], frames)];
        let mut convolver = Convolver::new(rate);
        let mut left = input[0].clone();
        let mut right = input[1].clone();
        left.resize(frames, 0.0);
        right.resize(frames, 0.0);
        // In uneven pieces, as the audio thread asks for them.
        let mut at = 0;
        for size in [480, 441, 1, 512, 1024, 7].iter().cycle() {
            if at >= frames {
                break;
            }
            let end = (at + size).min(frames);
            convolver.process(&mut left[at..end], &mut right[at..end]);
            at = end;
        }
        for n in 0..frames {
            assert!(
                (left[n] - expected[0][n]).abs() < 1e-3,
                "left {n}: {} vs {}",
                left[n],
                expected[0][n]
            );
            assert!(
                (right[n] - expected[1][n]).abs() < 1e-3,
                "right {n}: {} vs {}",
                right[n],
                expected[1][n]
            );
        }
    }

    /// The live convolver's cost on the audio thread: `cargo test --release times_the_live_reverb
    /// -- --ignored --nocapture`. Prints the share of real time it takes and its slowest 10 ms chunk.
    #[test]
    #[ignore]
    fn times_the_live_reverb() {
        let rate = 48000;
        let mut convolver = Convolver::new(rate);
        let mut left = noise(480, 5);
        let mut right = noise(480, 6);
        let mut slowest = std::time::Duration::ZERO;
        let started = std::time::Instant::now();
        for _ in 0..6000 {
            let chunk = std::time::Instant::now();
            convolver.process(&mut left, &mut right);
            slowest = slowest.max(chunk.elapsed());
        }
        let total = started.elapsed();
        println!(
            "60 s of reverb in {total:?} ({:.2}% of real time), slowest 10 ms chunk {slowest:?}",
            total.as_secs_f64() / 60.0 * 100.0
        );
    }

    #[test]
    fn exports_the_same_as_plain_convolution() {
        let rate = 22050;
        let hall = impulse(rate);
        let input = [noise(150_000, 3), noise(150_000, 4)];
        let frames = 150_000 + hall[0].len();
        let out = convolve([&input[0], &input[1]], rate, frames, &|_| {});
        // Spot checks across the blocks and threads.
        for n in [0, 500, 65_535, 65_536, 70_000, 131_071, 131_072, 150_000, frames - 1] {
            let want: f64 = hall[0]
                .iter()
                .enumerate()
                .filter_map(|(j, h)| input[0].get(n.checked_sub(j)?).map(|x| *x as f64 * *h as f64))
                .sum();
            assert!((out[0][n] as f64 - want).abs() < 1e-3, "{n}: {} vs {want}", out[0][n]);
        }
        assert_eq!(out[1].len(), frames);
    }
}
