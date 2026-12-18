//! Export's render (docs/export.md): the whole song through the same resampler, bass boost, reverb
//! and limiter as playback, at the playback rate, plus the reverb's tail. The silent end of the tail
//! is cut.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::bass::{Shelf, BASS_MAX_DB};
use super::limiter::Limiter;
use super::resample::{Resampler, Slices};
use super::reverb::{convolve, REVERB_LENGTH};
use super::{mix_gains, Song};

/// The reverb tail is cut where it falls below this (-80 dB).
const EXPORT_SILENCE: f32 = 1e-4;
/// Frames each thread resamples at a time, between progress reports.
const RESAMPLE_CHUNK: usize = 1 << 16;
/// The share of the progress bar the resampling takes; the reverb takes the rest.
const RESAMPLE_SHARE: f64 = 0.4;

pub struct Rendered {
    pub channels: [Vec<f32>; 2],
    pub rate: u32,
}

/// The sliders an export is rendered with.
pub struct Effects {
    pub speed: f64,
    /// 0 to 1.
    pub reverb: f64,
    /// 0 to 1.
    pub bass: f64,
}

/// Renders `song` with `effects` at `rate`. `progress` gets the fraction done.
pub fn render(song: &Song, effects: &Effects, rate: u32, progress: &(dyn Fn(f64) + Sync)) -> Rendered {
    let Effects { speed, reverb, bass } = *effects;
    let song_frames = (song.duration() / speed * rate as f64).ceil() as usize;
    let tail_frames = if reverb > 0.0 {
        (REVERB_LENGTH * rate as f64).ceil() as usize
    } else {
        0
    };
    let step = speed * song.rate as f64 / rate as f64;
    let share = if reverb > 0.0 { RESAMPLE_SHARE } else { 1.0 };
    let mut dry = resample(song, step, song_frames, &|done| progress(done * share));
    if bass > 0.0 {
        let mut shelf = Shelf::new(bass * BASS_MAX_DB, rate);
        let [left, right] = &mut dry;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            [*l, *r] = shelf.frame([*l, *r]);
        }
    }
    let mut channels = if reverb > 0.0 {
        let total = song_frames + tail_frames;
        let wet = convolve([&dry[0], &dry[1]], rate, total, &|done| {
            progress(share + done * (1.0 - share))
        });
        let (dry_gain, wet_gain) = mix_gains(reverb);
        let (dry_gain, wet_gain) = (dry_gain as f32, wet_gain as f32);
        let [mut left, mut right] = wet;
        for (out, input) in [(&mut left, &dry[0]), (&mut right, &dry[1])] {
            for (i, value) in out.iter_mut().enumerate() {
                *value = *value * wet_gain + input.get(i).copied().unwrap_or(0.0) * dry_gain;
            }
        }
        [left, right]
    } else {
        dry
    };
    limit(&mut channels, rate);
    // Where the tail falls silent.
    let mut frames = song_frames;
    for data in &channels {
        for (i, value) in data.iter().enumerate() {
            if value.abs() > EXPORT_SILENCE && i >= frames {
                frames = i + 1;
            }
        }
    }
    for data in &mut channels {
        data.truncate(frames);
    }
    progress(1.0);
    Rendered { channels, rate }
}

/// Both channels through the limiter, in place; its latency is taken back out.
fn limit(channels: &mut [Vec<f32>; 2], rate: u32) {
    let mut limiter = Limiter::new(rate);
    let latency = limiter.latency();
    let [left, right] = channels;
    let frames = left.len();
    for i in 0..frames + latency {
        let input = if i < frames { [left[i], right[i]] } else { [0.0; 2] };
        let [l, r] = limiter.frame(input);
        if i >= latency {
            left[i - latency] = l;
            right[i - latency] = r;
        }
    }
}

/// The song read at `step` source frames per output frame, `frames` long, across threads.
fn resample(song: &Song, step: f64, frames: usize, progress: &(dyn Fn(f64) + Sync)) -> [Vec<f32>; 2] {
    let mut left = vec![0.0f32; frames];
    let mut right = vec![0.0f32; frames];
    let source = Slices(song.channel(0), song.channel(1));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    // Each thread takes one stretch of the output.
    let per_thread = frames.div_ceil(threads).max(1);
    let done = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for (t, (l, r)) in left
            .chunks_mut(per_thread)
            .zip(right.chunks_mut(per_thread))
            .enumerate()
        {
            let (source, done) = (&source, &done);
            scope.spawn(move || {
                let mut resampler = Resampler::default();
                let start = t * per_thread;
                for (c, (l, r)) in l
                    .chunks_mut(RESAMPLE_CHUNK)
                    .zip(r.chunks_mut(RESAMPLE_CHUNK))
                    .enumerate()
                {
                    let first = start + c * RESAMPLE_CHUNK;
                    for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                        [*a, *b] = resampler.frame(source, (first + i) as f64 * step, step);
                    }
                    let finished = done.fetch_add(l.len(), Ordering::Relaxed) + l.len();
                    progress(finished as f64 / frames as f64);
                }
            });
        }
    });
    [left, right]
}

#[cfg(test)]
mod tests {
    use super::super::limiter::LIMIT_CEILING;
    use super::*;

    fn song() -> Song {
        let frames = 44100;
        let tone: Vec<f32> = (0..frames).map(|i| (i as f32 * 0.03).sin() * 0.9).collect();
        Song {
            rate: 44100,
            channels: vec![tone.clone(), tone],
        }
    }

    /// The time a long export's render takes, as docs/export.md measured the window's:
    /// `cargo test --release times_a_long_render -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn times_a_long_render() {
        let frames = 6 * 60 * 44100;
        let tone = |f: f32| (0..frames).map(|i| (i as f32 * f).sin() * 0.5).collect::<Vec<_>>();
        let song = Song {
            rate: 44100,
            channels: vec![tone(0.03), tone(0.05)],
        };
        let started = std::time::Instant::now();
        let rendered = render(
            &song,
            &Effects {
                speed: 0.8,
                reverb: 0.35,
                bass: 0.5,
            },
            48000,
            &|_| {},
        );
        println!(
            "{:.1} s of output rendered in {:?}",
            rendered.channels[0].len() as f64 / 48000.0,
            started.elapsed()
        );
    }

    #[test]
    fn renders_the_song_at_its_speed() {
        let rendered = render(
            &song(),
            &Effects {
                speed: 0.8,
                reverb: 0.0,
                bass: 0.0,
            },
            48000,
            &|_| {},
        );
        // One second of song at 0.8× is 1.25 s heard.
        assert_eq!(rendered.channels[0].len(), 60000);
        let peak = rendered.channels[0].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak <= LIMIT_CEILING + 1e-6 && peak > 0.8, "{peak}");
    }

    #[test]
    fn adds_the_tail_and_never_clips() {
        let reported = std::sync::Mutex::new(Vec::new());
        let rendered = render(
            &song(),
            &Effects {
                speed: 1.0,
                reverb: 0.5,
                bass: 1.0,
            },
            48000,
            &|p| reported.lock().unwrap().push(p),
        );
        let frames = rendered.channels[0].len();
        assert!(frames > 48000 && frames <= 48000 + 192000, "{frames}");
        let peak = rendered.channels.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak <= LIMIT_CEILING + 1e-6, "{peak}");
        let reported = reported.into_inner().unwrap();
        assert_eq!(reported.last(), Some(&1.0));
        assert!(reported.iter().all(|p| (0.0..=1.0).contains(p)));
    }
}
