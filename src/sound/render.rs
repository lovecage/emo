//! Export's render (docs/export.md): the whole song through the same resampler and reverb as
//! playback, at the playback rate, plus the reverb's tail. Turned down only if it would clip; the
//! silent end of the tail is cut.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::resample::{Resampler, Slices};
use super::reverb::{convolve, REVERB_LENGTH};
use super::{mix_gains, Song};

/// An export louder than this is turned down to it, so it never clips.
const EXPORT_PEAK: f32 = 0.95;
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

/// Renders `song` at `speed` with `reverb` (0 to 1) at `rate`. `progress` gets the fraction done.
pub fn render(song: &Song, speed: f64, reverb: f64, rate: u32, progress: &(dyn Fn(f64) + Sync)) -> Rendered {
    let song_frames = (song.duration() / speed * rate as f64).ceil() as usize;
    let tail_frames = if reverb > 0.0 {
        (REVERB_LENGTH * rate as f64).ceil() as usize
    } else {
        0
    };
    let step = speed * song.rate as f64 / rate as f64;
    let share = if reverb > 0.0 { RESAMPLE_SHARE } else { 1.0 };
    let dry = resample(song, step, song_frames, &|done| progress(done * share));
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
    // The loudest sample, and where the tail falls silent.
    let mut peak = 0.0f32;
    let mut frames = song_frames;
    for data in &channels {
        for (i, value) in data.iter().enumerate() {
            let level = value.abs();
            peak = peak.max(level);
            if level > EXPORT_SILENCE && i >= frames {
                frames = i + 1;
            }
        }
    }
    for data in &mut channels {
        data.truncate(frames);
        if peak > EXPORT_PEAK {
            let gain = EXPORT_PEAK / peak;
            for value in data.iter_mut() {
                *value *= gain;
            }
        }
    }
    progress(1.0);
    Rendered { channels, rate }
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
        let rendered = render(&song, 0.8, 0.35, 48000, &|_| {});
        println!(
            "{:.1} s of output rendered in {:?}",
            rendered.channels[0].len() as f64 / 48000.0,
            started.elapsed()
        );
    }

    #[test]
    fn renders_the_song_at_its_speed() {
        let rendered = render(&song(), 0.8, 0.0, 48000, &|_| {});
        // One second of song at 0.8× is 1.25 s heard.
        assert_eq!(rendered.channels[0].len(), 60000);
        let peak = rendered.channels[0].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak <= EXPORT_PEAK + 1e-6 && peak > 0.8, "{peak}");
    }

    #[test]
    fn adds_the_tail_and_never_clips() {
        let reported = std::sync::Mutex::new(Vec::new());
        let rendered = render(&song(), 1.0, 0.5, 48000, &|p| reported.lock().unwrap().push(p));
        let frames = rendered.channels[0].len();
        assert!(frames > 48000 && frames <= 48000 + 192000, "{frames}");
        let peak = rendered.channels.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak <= EXPORT_PEAK + 1e-6, "{peak}");
        let reported = reported.into_inner().unwrap();
        assert_eq!(reported.last(), Some(&1.0));
        assert!(reported.iter().all(|p| (0.0..=1.0).contains(p)));
    }
}
