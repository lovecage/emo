//! The sound emo holds for the window, and the joins that hide Spotify's pause fades
//! (docs/live.md, *Slowing down*). When Spotify is paused, the held sound is cut where the fade-out
//! would begin; Spotify is moved back and resumed, and the replay is joined on where it matches the
//! sound before the cut, after its fade-in. Everything here counts frames; the worker turns times
//! into frames.

use std::collections::VecDeque;

use rustfft::num_complex::Complex64;
use rustfft::FftPlanner;

/// Seconds of sound just before a cut that are looked for in the replay.
pub const JOIN_WINDOW: f64 = 0.1;
/// How far either side of where the seek should have put the cut the replay is searched, in seconds.
pub const JOIN_SLACK: f64 = 0.4;
/// Seconds of crossfade at a join.
pub const JOIN_FADE: f64 = 0.01;
/// A best match below this correlation isn't the same sound: the join goes by the seek's timing.
pub const JOIN_MATCH: f64 = 0.9;
/// Sound before the cut quieter than this rms is silence, where a join by timing can't be heard.
pub const JOIN_QUIET: f64 = 1e-4;
/// A replay sample louder than this is Spotify's sound coming back after a resume.
const SOUND: f32 = 1e-6;

pub struct Stream {
    rate: usize,
    /// Sound waiting for the window, interleaved stereo.
    held: VecDeque<f32>,
    state: State,
    /// Jumps so far, which the feeder passes on to the window (ring.rs).
    clears: u64,
    /// Frames taken for the window so far: the ring numbers its frames the same way.
    taken: u64,
    /// Frames `limit` dropped unheard so far.
    limited: u64,
}

enum State {
    Flowing,
    /// Sound after the cut is dropped until Spotify resumes. `reference`: the mono sound of the
    /// `JOIN_WINDOW` before the cut.
    Cut {
        reference: Vec<f32>,
    },
    /// Sound captured since Spotify resumed, interleaved stereo.
    Replaying {
        reference: Vec<f32>,
        replay: Vec<f32>,
        /// Frames from the replay's first sound to the cut, by the seek's timing.
        expected: usize,
        /// Frames from the replay's start to the cut, should the replay stay silent.
        fallback: usize,
        /// Spotify carries on where it stopped, without a seek: join at its first sound.
        plain: bool,
    },
}

/// How a join was made, for the worker's log and the tests.
#[derive(Debug, PartialEq)]
pub enum Joined {
    /// On the best match, with its correlation.
    Matched(f64),
    /// Silence before the cut: by the seek's timing, which can't be heard there.
    Silent,
    /// By the seek's timing, with no match good enough: `best` is the best correlation found.
    Timed { best: Option<f64> },
    /// Without a seek: where Spotify's sound came back.
    Plain,
}

impl Stream {
    pub fn new(rate: u32) -> Stream {
        Stream {
            rate: rate as usize,
            held: VecDeque::new(),
            state: State::Flowing,
            clears: 0,
            taken: 0,
            limited: 0,
        }
    }

    fn frames(&self, seconds: f64) -> usize {
        (seconds * self.rate as f64).round() as usize
    }

    pub fn held_frames(&self) -> usize {
        self.held.len() / 2
    }

    pub fn clears(&self) -> u64 {
        self.clears
    }

    /// Frames that have left the front of the held sound: taken for the window, or dropped by `limit`.
    pub fn passed(&self) -> u64 {
        self.taken + self.limited
    }

    pub fn limited(&self) -> u64 {
        self.limited
    }

    pub fn is_flowing(&self) -> bool {
        matches!(self.state, State::Flowing)
    }

    /// Drops the oldest held sound beyond `most` frames.
    pub fn limit(&mut self, most: usize) {
        if self.held.len() > most * 2 {
            let extra = self.held.len() - most * 2;
            self.held.drain(..extra);
            self.limited += (extra / 2) as u64;
        }
    }

    /// Makes all the sound held `gain` times as loud.
    pub fn scale(&mut self, gain: f32) {
        let scale = |sound: &mut dyn Iterator<Item = &mut f32>| sound.for_each(|s| *s *= gain);
        scale(&mut self.held.iter_mut());
        match &mut self.state {
            State::Flowing => {}
            State::Cut { reference } => scale(&mut reference.iter_mut()),
            State::Replaying { reference, replay, .. } => scale(&mut reference.iter_mut().chain(replay)),
        }
    }

    /// Captured sound in, interleaved stereo. Returns how a join was made, if one was.
    pub fn push(&mut self, samples: &[f32]) -> Option<Joined> {
        match &mut self.state {
            State::Flowing => {
                self.held.extend(samples);
                None
            }
            State::Cut { .. } => None,
            State::Replaying { replay, .. } => {
                replay.extend_from_slice(samples);
                self.try_join(false)
            }
        }
    }

    /// Up to `frames` frames for the window. While a join is pending, the last `JOIN_FADE` stays
    /// held for its crossfade.
    pub fn take(&mut self, frames: usize) -> Vec<f32> {
        let reserve = if self.is_flowing() { 0 } else { self.frames(JOIN_FADE) };
        let count = frames.min(self.held_frames().saturating_sub(reserve)) * 2;
        self.taken += (count / 2) as u64;
        self.held.drain(..count).collect()
    }

    /// Spotify was paused: the held sound ends `after` frames before its end, where the fade-out
    /// would begin, and captured sound is dropped until Spotify resumes.
    pub fn cut(&mut self, after: usize) {
        if !self.is_flowing() {
            // Paused again before the last join was made: settle it first.
            self.try_join(true);
        }
        let keep = self.held_frames().saturating_sub(after);
        self.held.truncate(keep * 2);
        let window = self.frames(JOIN_WINDOW).min(keep);
        let reference = self.held.range((keep - window) * 2..).copied().collect::<Vec<_>>();
        self.state = State::Cut {
            reference: mono(&reference),
        };
    }

    /// Spotify resumes after a seek back: `expected` frames from its first sound to the cut, and
    /// `fallback` frames from now to the cut if the replay stays silent.
    pub fn replay(&mut self, expected: usize, fallback: usize) {
        self.start_replay(expected, fallback, false);
    }

    /// Spotify resumes where it stopped, without a seek (one an ad doesn't allow): a plain join.
    pub fn resume_plain(&mut self) {
        self.start_replay(0, 0, true);
    }

    fn start_replay(&mut self, expected: usize, fallback: usize, plain: bool) {
        let reference = match std::mem::replace(&mut self.state, State::Flowing) {
            State::Cut { reference } | State::Replaying { reference, .. } => reference,
            State::Flowing => return,
        };
        self.state = State::Replaying {
            reference,
            replay: Vec::new(),
            expected,
            fallback,
            plain,
        };
    }

    /// Drops everything held: the user jumped elsewhere in Spotify.
    pub fn clear(&mut self) {
        self.held.clear();
        self.state = State::Flowing;
        self.clears += 1;
    }

    /// Makes the join once the replay reaches far enough past where the cut should be, or now if
    /// `force`d.
    fn try_join(&mut self, force: bool) -> Option<Joined> {
        let slack = self.frames(JOIN_SLACK);
        let fade = self.frames(JOIN_FADE);
        let (at, joined, crossfade) = {
            let State::Replaying {
                reference,
                replay,
                expected,
                fallback,
                plain,
            } = &self.state
            else {
                return None;
            };
            let frames = replay.len() / 2;
            let first = replay
                .chunks_exact(2)
                .position(|f| f[0].abs() > SOUND || f[1].abs() > SOUND);
            if *plain {
                match (first, force) {
                    (Some(at), _) => (at, Joined::Plain, 0),
                    (None, true) => (frames, Joined::Plain, 0),
                    (None, false) => return None,
                }
            } else {
                let cut = first.map_or(*fallback, |at| at + expected);
                if !force && frames < cut + slack {
                    return None;
                }
                let quiet = rms(reference) < JOIN_QUIET;
                let found = if quiet {
                    None
                } else {
                    let from = cut.saturating_sub(reference.len() + slack);
                    let to = (cut + slack).min(frames).saturating_sub(reference.len());
                    best_match(reference, &mono(replay), from, to)
                };
                let (at, joined) = match found {
                    Some((start, score)) if score >= JOIN_MATCH => (start + reference.len(), Joined::Matched(score)),
                    _ if quiet => (cut.min(frames), Joined::Silent),
                    found => (
                        cut.min(frames),
                        Joined::Timed {
                            best: found.map(|(_, score)| score),
                        },
                    ),
                };
                // A join forced before the replay reached the cut has nothing to crossfade into.
                (at, joined, if at < frames { fade } else { 0 })
            }
        };
        let State::Replaying { replay, .. } = std::mem::replace(&mut self.state, State::Flowing) else {
            unreachable!("checked above");
        };
        self.append(&replay, at, crossfade);
        Some(joined)
    }

    /// Crossfades the last `fade` held frames into `replay[at - fade..at]`, then holds `replay[at..]`.
    fn append(&mut self, replay: &[f32], at: usize, fade: usize) {
        let at = at.min(replay.len() / 2);
        let fade = fade.min(self.held_frames()).min(at);
        let start = self.held.len() - fade * 2;
        for i in 0..fade * 2 {
            let weight = ((i / 2) as f32 + 0.5) / fade as f32;
            let held = &mut self.held[start + i];
            *held = *held * (1.0 - weight) + replay[(at - fade) * 2 + i] * weight;
        }
        self.held.extend(&replay[at * 2..]);
        self.state = State::Flowing;
    }
}

fn mono(stereo: &[f32]) -> Vec<f32> {
    stereo.chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5).collect()
}

fn rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|&s| s as f64 * s as f64).sum::<f64>() / samples.len() as f64).sqrt()
}

/// Where in `sound[from..to]` a stretch starts that best matches `reference`, by normalized
/// correlation, with that correlation. The products come from one FFT cross-correlation, so a wide
/// search costs milliseconds while the stream is locked.
fn best_match(reference: &[f32], sound: &[f32], from: usize, to: usize) -> Option<(usize, f64)> {
    let n = reference.len();
    if n == 0 || to <= from || to + n > sound.len() {
        return None;
    }
    let products = correlate(reference, &sound[from..to + n - 1]);
    let energy: f64 = reference.iter().map(|&s| s as f64 * s as f64).sum();
    let mut window: f64 = sound[from..from + n].iter().map(|&s| s as f64 * s as f64).sum();
    let mut best: Option<(usize, f64)> = None;
    for start in from..to {
        if window > energy * 1e-3 {
            let score = products[start - from] / (energy * window).sqrt();
            if best.is_none_or(|(_, top)| score > top) {
                best = Some((start, score));
            }
        }
        window += sound[start + n] as f64 * sound[start + n] as f64 - sound[start] as f64 * sound[start] as f64;
    }
    best
}

/// `products[k]`: the sum of `reference[j] * sound[k + j]`, for each `k` the reference fits at.
fn correlate(reference: &[f32], sound: &[f32]) -> Vec<f64> {
    let size = sound.len().next_power_of_two();
    let mut planner = FftPlanner::<f64>::new();
    let (forward, inverse) = (planner.plan_fft_forward(size), planner.plan_fft_inverse(size));
    let padded = |samples: &[f32]| {
        let mut buffer = vec![Complex64::default(); size];
        for (value, &s) in buffer.iter_mut().zip(samples) {
            value.re = s as f64;
        }
        forward.process(&mut buffer);
        buffer
    };
    let mut product = padded(sound);
    for (a, b) in product.iter_mut().zip(padded(reference)) {
        *a *= b.conj();
    }
    inverse.process(&mut product);
    product[..sound.len() - reference.len() + 1]
        .iter()
        .map(|c| c.re / size as f64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Seconds to frames at the test rate.
    fn f(seconds: f64) -> usize {
        (seconds * RATE as f64).round() as usize
    }

    /// A stereo stand-in for music: a few tones, one drifting and one swelling. The value at a
    /// fractional frame, so a replay can be shifted off the sample grid.
    fn music(frame: f64) -> [f32; 2] {
        let t = frame / RATE as f64;
        let tone = 0.3 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()
            + 0.2 * (2.0 * std::f64::consts::PI * (330.0 + 40.0 * (0.7 * t).sin()) * t).sin()
            + 0.1 * (2.0 * std::f64::consts::PI * 1250.0 * t).sin() * (3.1 * t).cos();
        [tone as f32, (tone * 0.9) as f32]
    }

    fn stretch(from: f64, frames: usize, gain: impl Fn(usize) -> f32) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| music(from + i as f64).map(|s| s * gain(i)))
            .collect()
    }

    /// The fade-out's shape: the measured −24 dB over 230 ms, roughly.
    fn fade_out(i: usize) -> f32 {
        (1.0 - i as f32 / f(0.23) as f32).max(0.0).powi(3)
    }

    fn fade_in(i: usize) -> f32 {
        (i as f32 / f(0.24) as f32).min(1.0).powi(2)
    }

    /// Plays a pause, a seek back asked to go `asked` seconds and landing `landed` seconds back, and
    /// a resume through a stream; returns what the window gets, how the join was made and where the
    /// cut was. `shift` moves the replay off the sample grid.
    fn pause_and_rejoin(asked: f64, landed: f64, shift: f64, quiet: bool) -> (Vec<f32>, Option<Joined>, usize) {
        let mut stream = Stream::new(RATE);
        let cut = f(3.0);
        let gain = if quiet { 0.0 } else { 1.0 };
        // Spotify plays up to the pause command, then fades out; the capture runs a little past it.
        stream.push(&stretch(0.0, cut, |_| gain));
        stream.push(&stretch(cut as f64, f(0.3), |i| {
            gain * fade_out(i.saturating_sub(f(0.07)))
        }));
        stream.cut(f(0.3));
        // Silence while paused, then the resume.
        stream.push(&vec![0.0; f(1.0) * 2]);
        let expected = f(asked);
        stream.replay(expected, f(0.035) + expected);
        stream.push(&vec![0.0; f(0.035) * 2]);
        let start = cut as f64 - landed * RATE as f64 + shift;
        let mut joined = None;
        for chunk in 0..40 {
            let replay = stretch(start + (chunk * f(0.05)) as f64, f(0.05), |i| {
                gain * fade_in(chunk * f(0.05) + i)
            });
            joined = joined.or(stream.push(&replay));
        }
        (stream.take(usize::MAX), joined, cut)
    }

    /// The largest difference between `out` and the original sound, over `frames` frames.
    fn error(out: &[f32], frames: usize) -> f32 {
        (0..frames.min(out.len() / 2))
            .flat_map(|i| {
                let original = music(i as f64);
                [(out[2 * i] - original[0]).abs(), (out[2 * i + 1] - original[1]).abs()]
            })
            .fold(0.0, f32::max)
    }

    #[test]
    fn joins_a_replay_on_the_sound_before_the_cut() {
        let (out, joined, cut) = pause_and_rejoin(1.0, 1.0, 0.0, false);
        assert!(
            matches!(joined, Some(Joined::Matched(score)) if score > 0.999),
            "{joined:?}"
        );
        assert!(out.len() / 2 > cut + f(0.5));
        assert!(error(&out, cut + f(0.5)) < 1e-4, "error {}", error(&out, cut + f(0.5)));
    }

    #[test]
    fn finds_a_seek_that_landed_off_its_mark() {
        // The seek landed 120 ms from where it was asked to, within JOIN_SLACK.
        let (out, joined, cut) = pause_and_rejoin(1.0, 1.12, 0.0, false);
        assert!(matches!(joined, Some(Joined::Matched(_))), "{joined:?}");
        assert!(error(&out, cut + f(0.5)) < 1e-4, "error {}", error(&out, cut + f(0.5)));
    }

    #[test]
    fn finds_a_seek_that_landed_as_far_off_as_spotifys_timing_moved() {
        // Spotify 1.3.14 replays about 0.28 s from where the timing measured before it puts the cut.
        for landed in [0.7, 1.3] {
            let (out, joined, cut) = pause_and_rejoin(1.0, landed, 0.0, false);
            assert!(matches!(joined, Some(Joined::Matched(_))), "{landed}: {joined:?}");
            assert!(
                error(&out, cut + f(0.5)) < 1e-4,
                "{landed}: error {}",
                error(&out, cut + f(0.5))
            );
        }
    }

    #[test]
    fn a_replay_off_the_sample_grid_joins_with_a_small_step() {
        // The measured replays sat 0.3 of a sample off the grid; the crossfade covers the step.
        let (out, joined, cut) = pause_and_rejoin(1.0, 1.0, 0.3, false);
        assert!(
            matches!(joined, Some(Joined::Matched(score)) if score > 0.99),
            "{joined:?}"
        );
        assert!(error(&out, cut + f(0.5)) < 0.05, "error {}", error(&out, cut + f(0.5)));
    }

    #[test]
    fn silence_joins_by_timing() {
        let (out, joined, cut) = pause_and_rejoin(1.0, 1.0, 0.0, true);
        assert_eq!(joined, Some(Joined::Silent));
        assert!(out.len() / 2 >= cut);
        assert!(out.iter().all(|s| s.abs() < 1e-6));
    }

    #[test]
    fn a_different_replay_joins_by_timing() {
        let mut stream = Stream::new(RATE);
        stream.push(&stretch(0.0, f(3.0), |_| 1.0));
        stream.cut(0);
        stream.replay(f(1.0), f(1.035));
        // A replay that is other sound altogether: one tone the original doesn't have.
        for chunk in 0..40 {
            let other: Vec<f32> = (0..f(0.05))
                .flat_map(|i| {
                    let t = (chunk * f(0.05) + i) as f64 / RATE as f64;
                    let s = (0.3 * (2.0 * std::f64::consts::PI * 517.0 * t).sin()) as f32;
                    [s, s]
                })
                .collect();
            if let Some(joined) = stream.push(&other) {
                assert!(
                    matches!(joined, Joined::Timed { best: Some(score) } if score < JOIN_MATCH),
                    "{joined:?}"
                );
                return;
            }
        }
        panic!("never joined");
    }

    #[test]
    fn a_plain_resume_joins_where_the_sound_comes_back() {
        let mut stream = Stream::new(RATE);
        stream.push(&stretch(0.0, f(2.0), |_| 1.0));
        stream.cut(0);
        stream.resume_plain();
        assert_eq!(stream.push(&vec![0.0; f(0.04) * 2]), None);
        assert_eq!(
            stream.push(&stretch(f(2.5) as f64, f(0.1), |_| 1.0)),
            Some(Joined::Plain)
        );
        assert_eq!(stream.take(usize::MAX).len() / 2, f(2.0) + f(0.1));
    }

    #[test]
    fn the_crossfade_frames_stay_held_until_the_join() {
        let mut stream = Stream::new(RATE);
        stream.push(&stretch(0.0, f(1.0), |_| 1.0));
        stream.cut(0);
        assert_eq!(stream.take(usize::MAX).len() / 2, f(1.0) - f(JOIN_FADE));
        assert_eq!(stream.held_frames(), f(JOIN_FADE));
    }

    #[test]
    fn a_pause_during_a_pending_join_settles_it_first() {
        let mut stream = Stream::new(RATE);
        stream.push(&stretch(0.0, f(3.0), |_| 1.0));
        stream.cut(0);
        stream.replay(f(1.0), f(1.035));
        stream.push(&stretch(f(2.0) as f64, f(0.5), |_| 1.0));
        stream.cut(0);
        assert!(!stream.is_flowing());
        assert!(stream.held_frames() >= f(3.0) - f(1.0));
    }

    #[test]
    fn the_fft_search_finds_what_a_direct_search_finds() {
        let sound: Vec<f32> = (0..f(1.2)).map(|i| music(i as f64)[0]).collect();
        let reference = sound[f(0.5)..f(0.5) + f(JOIN_WINDOW)].to_vec();
        let (from, to) = (f(0.1), f(1.0));
        let n = reference.len();
        let energy: f64 = reference.iter().map(|&s| s as f64 * s as f64).sum();
        let direct = (from..to)
            .map(|start| {
                let window = &sound[start..start + n];
                let product: f64 = reference.iter().zip(window).map(|(&a, &b)| a as f64 * b as f64).sum();
                let power: f64 = window.iter().map(|&s| s as f64 * s as f64).sum();
                (start, product / (energy * power).sqrt())
            })
            .fold(
                (0, f64::MIN),
                |top, (start, score)| if score > top.1 { (start, score) } else { top },
            );
        let (start, score) = best_match(&reference, &sound, from, to).unwrap();
        assert_eq!(start, f(0.5));
        assert_eq!(start, direct.0);
        assert!((score - direct.1).abs() < 1e-9, "{score} {}", direct.1);
    }

    #[test]
    fn clear_drops_everything() {
        let mut stream = Stream::new(RATE);
        stream.push(&stretch(0.0, f(1.0), |_| 1.0));
        stream.cut(0);
        stream.clear();
        assert!(stream.is_flowing());
        assert_eq!(stream.held_frames(), 0);
        assert_eq!(stream.clears(), 1);
    }
}
