//! The beats of a song, for the head in the window to nod to (docs/window.md, *The guy*). How much
//! each moment starts something new, then the pace that repeats best, then the evenly paced path
//! through the loudest starts (Ellis, "Beat Tracking by Dynamic Programming", 2007).

use std::collections::VecDeque;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use super::Song;

/// Frames in one look at the sound, and the step from one to the next.
const SIZE: usize = 1024;
const HOP: usize = 512;
/// The paces a head nods at, in beats a minute. A faster or slower song is nodded to at half or
/// double its tempo.
const SLOWEST: f32 = 55.0;
const FASTEST: f32 = 110.0;
/// Paces tried from one step to the next. A beat rarely lasts whole steps: in those alone, the right
/// pace is up to two steps off four beats on, and one and a half beats can fit better.
const FINER: usize = 4;
/// What each start gives the steps around it while the pace is sought.
const SPREAD: [f32; 5] = [0.33, 0.67, 1.0, 0.67, 0.33];
/// How strongly the path holds to the pace.
const TIGHTNESS: f32 = 400.0;
/// How well the pace must repeat, 0 to 1, for a song to have a beat at all.
const CLEAR: f32 = 0.10;
/// The live sound's memory, in seconds, how much of it the first guess needs, and how often it
/// guesses again.
const MEMORY: f32 = 10.0;
const FIRST: f32 = 4.0;
const AGAIN: f32 = 1.0;

/// Measures how much each step of the sound starts something new: how far each pitch rose.
struct Onsets {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buffer: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    last: Vec<f32>,
}

impl Onsets {
    fn new() -> Onsets {
        let fft = FftPlanner::new().plan_fft_forward(SIZE);
        let turn = std::f32::consts::TAU / SIZE as f32;
        Onsets {
            scratch: vec![Complex::default(); fft.get_inplace_scratch_len()],
            fft,
            window: (0..SIZE).map(|i| 0.5 - 0.5 * (turn * i as f32).cos()).collect(),
            buffer: vec![Complex::default(); SIZE],
            last: vec![0.0; SIZE / 2],
        }
    }

    fn next(&mut self, sample: impl Fn(usize) -> f32) -> f32 {
        for (i, (value, window)) in self.buffer.iter_mut().zip(&self.window).enumerate() {
            *value = Complex::new(sample(i) * window, 0.0);
        }
        self.fft.process_with_scratch(&mut self.buffer, &mut self.scratch);
        let mut sum = 0.0;
        for (k, last) in self.last.iter_mut().enumerate().skip(1) {
            let now = (1.0 + self.buffer[k].norm()).ln();
            sum += (now - *last).max(0.0) / (k as f32).sqrt();
            *last = now;
        }
        sum
    }
}

/// Where the sound is between two beats.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Beat {
    /// How far from one beat to the next, 0 to 1.
    At(f32),
    /// Before the first beat, after the last, or not listened to long enough to tell.
    Outside,
    /// No clear beat.
    None,
}

struct Track {
    /// The beats, as steps into the onsets.
    beats: Vec<usize>,
    /// Steps from one beat to the next.
    pace: f32,
}

/// The beats in `onsets`, `rate` of them a second. `None` when nothing repeats clearly.
fn track(onsets: &[f32], rate: f32) -> Option<Track> {
    // Only what stands out from the half second around it.
    let near = (rate / 4.0) as usize;
    let mut sums = vec![0f32];
    for value in onsets {
        sums.push(sums.last().unwrap() + value);
    }
    let mut on: Vec<f32> = (0..onsets.len())
        .map(|i| {
            let (from, to) = (i.saturating_sub(near), (i + near).min(onsets.len()));
            (onsets[i] - (sums[to] - sums[from]) / (to - from) as f32).max(0.0)
        })
        .collect();
    let power = on.iter().map(|v| v * v).sum::<f32>() / on.len().max(1) as f32;
    if power < 1e-9 {
        return None;
    }
    on.iter_mut().for_each(|v| *v /= power.sqrt());

    // The pace: how alike the song is to itself one, two, three and four beats on. Each start is
    // spread over the steps around it, as a beat falls between two.
    let mut soft = vec![0f32; on.len()];
    for (i, start) in on.iter().enumerate() {
        for (near, share) in soft[i.saturating_sub(2)..]
            .iter_mut()
            .zip(&SPREAD[2usize.saturating_sub(i)..])
        {
            *near += start * share;
        }
    }
    let power = soft.iter().map(|v| v * v).sum::<f32>() / soft.len() as f32;
    soft.iter_mut().for_each(|v| *v /= power.sqrt());
    let alike = |lag: usize| -> f32 {
        let pairs = soft.iter().zip(&soft[lag..]);
        pairs.map(|(a, b)| a * b).sum::<f32>() / (soft.len() - lag) as f32
    };
    let (shortest, longest) = ((rate * 60.0 / FASTEST) as usize, (rate * 60.0 / SLOWEST) as usize);
    let (pace, strength) = (shortest.max(2) * FINER..=longest * FINER)
        .map(|quarters| {
            let pace = quarters as f32 / FINER as f32;
            let lags = (1..=4).map(|beats| (pace * beats as f32).round() as usize);
            let (sum, count) = lags
                .filter(|lag| *lag < soft.len())
                .fold((0.0, 0), |(sum, count), lag| (sum + alike(lag), count + 1));
            (pace, sum / count.max(1) as f32)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    // Even noise is a little like itself: the mean of the onsets, squared.
    let mean = soft.iter().sum::<f32>() / soft.len() as f32;
    if strength - mean * mean < CLEAR * (1.0 - mean * mean) {
        return None;
    }

    let mut best = on.clone();
    let mut from = vec![usize::MAX; on.len()];
    let (nearest, furthest) = ((pace / 2.0) as usize, (pace * 2.0) as usize);
    let costs: Vec<f32> = (0..=furthest)
        .map(|back| TIGHTNESS * (back.max(1) as f32 / pace).ln().powi(2))
        .collect();
    for i in nearest..on.len() {
        let mut top = 0.0;
        for back in nearest.max(1)..=furthest.min(i) {
            let score = best[i - back] - costs[back];
            if score > top {
                top = score;
                from[i] = i - back;
            }
        }
        best[i] += top;
    }
    let end = (on.len().saturating_sub(pace.ceil() as usize)..on.len()).max_by(|a, b| best[*a].total_cmp(&best[*b]))?;
    let mut beats = vec![end];
    while from[*beats.last().unwrap()] != usize::MAX {
        beats.push(from[*beats.last().unwrap()]);
    }
    beats.reverse();
    (beats.len() > 1).then_some(Track { beats, pace })
}

/// A song's beats, in song seconds; none when it has no clear beat.
pub fn of_song(song: &Song) -> Vec<f64> {
    let (left, right) = (song.channel(0), song.channel(1));
    let mut onsets = Onsets::new();
    let values: Vec<f32> = (0..song.frames().saturating_sub(SIZE) / HOP)
        .map(|k| onsets.next(|i| left[k * HOP + i] + right[k * HOP + i]))
        .collect();
    let seconds = |step: usize| (step * HOP + SIZE / 2) as f64 / song.rate as f64;
    track(&values, song.rate as f32 / HOP as f32)
        .map(|found| found.beats.into_iter().map(seconds).collect())
        .unwrap_or_default()
}

/// Where `at` is among a song's `beats`.
pub fn at(beats: &[f64], at: f64) -> Beat {
    if beats.is_empty() {
        return Beat::None;
    }
    let next = beats.partition_point(|b| *b <= at);
    match (next.checked_sub(1).map(|last| beats[last]), beats.get(next)) {
        (Some(last), Some(next)) => Beat::At(((at - last) / (next - last)) as f32),
        _ => Beat::Outside,
    }
}

/// The beats of sound that arrives as it plays (the spotify tab). It listens to what has played and
/// carries its last beat forward.
pub struct Listener {
    onsets: Onsets,
    values: VecDeque<f32>,
    /// The next frame to listen to.
    at: i64,
    guessed_at: i64,
    guessed: bool,
    /// A beat, and the time from one to the next, in frames.
    beat: Option<(f64, f64)>,
    /// What a new guess moved the nod by, worn off over the next second.
    slip: f64,
}

impl Default for Listener {
    fn default() -> Listener {
        Listener {
            onsets: Onsets::new(),
            values: VecDeque::new(),
            at: 0,
            guessed_at: 0,
            guessed: false,
            beat: None,
            slip: 0.0,
        }
    }
}

impl Listener {
    /// Listens up to frame `to`, then tells where that is between two beats.
    pub fn listen(&mut self, frame: impl Fn(i64) -> [f32; 2], to: f64, rate: f32, dt: f32) -> Beat {
        let end = to as i64;
        // Behind, or far ahead: another song or place. What was heard before says nothing here.
        if end < self.at || end - self.at > rate as i64 {
            *self = Listener {
                at: end,
                guessed_at: end,
                ..Default::default()
            };
        }
        let steps = rate / HOP as f32;
        while self.at + SIZE as i64 <= end {
            let at = self.at;
            let value = self.onsets.next(|i| {
                let [left, right] = frame(at + i as i64);
                left + right
            });
            self.values.push_back(value);
            if self.values.len() > (MEMORY * steps) as usize {
                self.values.pop_front();
            }
            self.at += HOP as i64;
        }
        let since = (self.at - self.guessed_at) as f32 / rate;
        if self.values.len() as f32 >= FIRST * steps && since >= AGAIN {
            self.guessed_at = self.at;
            self.guessed = true;
            let before = self.beat.map(|_| self.raw_phase(to) + self.slip);
            let first = self.at - (self.values.len() * HOP) as i64;
            self.beat = track(self.values.make_contiguous(), steps).map(|found| {
                let last = first + (found.beats[found.beats.len() - 1] * HOP + SIZE / 2) as i64;
                (last as f64, found.pace as f64 * HOP as f64)
            });
            // The nod glides from where it was to the new guess.
            self.slip = before.map_or(0.0, |before| {
                let moved = before - self.raw_phase(to);
                moved - moved.round()
            });
        }
        self.slip *= (-3.0 * dt as f64).exp();
        match self.beat {
            Some(_) => Beat::At((self.raw_phase(to) + self.slip).rem_euclid(1.0) as f32),
            None if self.guessed => Beat::None,
            None => Beat::Outside,
        }
    }

    fn raw_phase(&self, at: f64) -> f64 {
        self.beat
            .map_or(0.0, |(beat, pace)| ((at - beat) / pace).rem_euclid(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    fn noise(seed: &mut u32) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    /// A drum every `60 / bpm` seconds from `start`, over quiet noise.
    fn drums(bpm: f64, start: f64, seconds: usize) -> Song {
        let mut seed = 7;
        let sound = (0..seconds * RATE as usize)
            .map(|i| {
                let beat = (i as f64 / RATE as f64 - start) * bpm / 60.0;
                let since = (beat.rem_euclid(1.0) * 60.0 / bpm) as f32;
                let hit = if beat < 0.0 { 0.0 } else { (-since * 18.0).exp() };
                let drum = hit * (std::f32::consts::TAU * 70.0 * since).sin();
                0.7 * drum + (0.02 + 0.25 * hit) * noise(&mut seed)
            })
            .collect();
        Song {
            rate: RATE,
            channels: vec![sound],
        }
    }

    /// The furthest any of `beats` is from a true one, in seconds.
    fn worst(beats: &[f64], bpm: f64, start: f64) -> f64 {
        let off = |b: &f64| {
            let turns = (b - start) * bpm / 60.0;
            ((turns - turns.round()) * 60.0 / bpm).abs()
        };
        beats.iter().map(off).fold(0.0, f64::max)
    }

    #[test]
    fn finds_a_drums_beats() {
        // At 90 and 109 a beat lasts about half a step more than whole ones.
        for (bpm, start) in [(76.0, 0.3), (90.0, 0.5), (97.0, 0.1), (109.0, 0.5)] {
            let beats = of_song(&drums(bpm, start, 20));
            let expected = 20.0 * bpm / 60.0;
            assert!((beats.len() as f64 - expected).abs() <= 2.0, "{bpm}: {}", beats.len());
            assert!(worst(&beats, bpm, start) < 0.05, "{bpm}: {}", worst(&beats, bpm, start));
        }
        // 150 a minute is nodded to at half, 75.
        let beats = of_song(&drums(150.0, 0.2, 20));
        assert!((beats.len() as f64 - 25.0).abs() <= 2.0, "{}", beats.len());
    }

    #[test]
    fn finds_no_beat_in_noise_or_silence() {
        let mut seed = 99;
        let song = |sound| Song {
            rate: RATE,
            channels: vec![sound],
        };
        assert!(of_song(&song((0..20 * RATE).map(|_| 0.3 * noise(&mut seed)).collect())).is_empty());
        assert!(of_song(&song(vec![0.0; 10 * RATE as usize])).is_empty());
        assert!(of_song(&song(vec![0.5; 100])).is_empty());
    }

    #[test]
    fn tells_how_far_the_next_beat_is() {
        let beats = [1.0, 2.0, 4.0];
        assert_eq!(super::at(&beats, 0.5), Beat::Outside);
        assert_eq!(super::at(&beats, 1.25), Beat::At(0.25));
        assert_eq!(super::at(&beats, 3.0), Beat::At(0.5));
        assert_eq!(super::at(&beats, 4.0), Beat::Outside);
        assert_eq!(super::at(&[], 1.0), Beat::None);
    }

    #[test]
    fn follows_a_beat_as_it_plays() {
        for (bpm, start) in [(84.0, 0.25), (90.0, 0.5), (109.0, 0.5)] {
            let song = drums(bpm, start, 16);
            let sound = song.channel(0);
            let frame = |i: i64| [*sound.get(i as usize).unwrap_or(&0.0); 2];
            let mut listener = Listener::default();
            let mut heard = 0;
            for i in 0..15 * 60 {
                let at = i as f64 / 60.0;
                let beat = listener.listen(frame, at * RATE as f64, RATE as f32, 1.0 / 60.0);
                if at < 2.0 {
                    assert_eq!(beat, Beat::Outside);
                }
                // Settled: within 60 ms of the drum.
                if at > 8.0 {
                    let truth = ((at - start) * bpm / 60.0).rem_euclid(1.0);
                    let Beat::At(phase) = beat else {
                        panic!("no beat at {at}")
                    };
                    let off = phase as f64 - truth;
                    assert!((off - off.round()).abs() * 60.0 / bpm < 0.06, "at {at}: {off}");
                    heard += 1;
                }
            }
            assert!(heard > 400);
            // A jump back starts it over.
            assert_eq!(listener.listen(frame, 100.0, RATE as f32, 1.0 / 60.0), Beat::Outside);
        }
    }
}
