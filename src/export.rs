//! Saving the rendered song (docs/export.md): an MP3 (LAME, compiled into emo) or a 16-bit WAV,
//! from the channels `sound::render` made.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use mp3lame_encoder::{max_required_buffer_size, Bitrate, Builder, FlushNoGap, InterleavedPcm, Quality};

use crate::sound::render::Rendered;

const CHANNELS: usize = 2;
/// Stereo frames LAME gets per call.
const MP3_CHUNK: usize = 1152 * 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Mp3,
    Wav,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Mp3 => "mp3",
            Format::Wav => "wav",
        }
    }
}

/// Writes `rendered` to `path`. Written beside the target first, so a failed write never leaves
/// half a file there.
pub fn save(path: &Path, format: Format, rendered: &Rendered, title: &str, artist: &str) -> Result<(), String> {
    let part = part_of(path);
    let [left, right] = &rendered.channels;
    let written = File::create(&part).map_err(|e| e.to_string()).and_then(|file| {
        let mut out = BufWriter::new(file);
        match format {
            Format::Wav => wav(&mut out, left, right, rendered.rate)?,
            Format::Mp3 => mp3(&mut out, left, right, rendered.rate, title, artist)?,
        }
        out.flush().map_err(|e| e.to_string())
    });
    written
        .and_then(|()| fs::rename(&part, path).map_err(|e| e.to_string()))
        .map_err(|e| {
            let _ = fs::remove_file(&part);
            format!("couldn't save {}: {e}", path.display())
        })
}

/// The file an export is written to first. It names the whole target and this emo, so two exports at
/// once, a WAV and an MP3 of one song or from two emos, each have their own.
fn part_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.emo-part", std::process::id()));
    name.into()
}

/// Interleaves a stretch of the two channels.
fn interleave(left: &[f32], right: &[f32], out: &mut Vec<f32>) {
    out.clear();
    out.extend(left.iter().zip(right).flat_map(|(l, r)| [*l, *r]));
}

fn mp3(
    out: &mut impl Write,
    left: &[f32],
    right: &[f32],
    sample_rate: u32,
    title: &str,
    artist: &str,
) -> Result<(), String> {
    let failed = |e: &dyn std::fmt::Display| format!("the mp3 encoder failed: {e}");
    // LAME's own Xing/Info tag is off: a constant-bitrate file doesn't need it, and the ID3
    // tag is written by `id3v2` so any language's characters survive.
    let mut encoder = Builder::new()
        .ok_or("couldn't start the mp3 encoder.")?
        .with_num_channels(CHANNELS as u8)
        .and_then(|b| b.with_sample_rate(sample_rate))
        .and_then(|b| b.with_brate(Bitrate::Kbps320))
        .and_then(|b| b.with_quality(Quality::NearBest))
        .and_then(|b| b.with_to_write_vbr_tag(false))
        .and_then(|b| b.build())
        .map_err(|e| failed(&e))?;
    let write = |out: &mut dyn Write, bytes: &[u8]| out.write_all(bytes).map_err(|e| e.to_string());
    write(out, &id3v2(title, artist))?;
    let mut pcm = Vec::with_capacity(MP3_CHUNK * CHANNELS);
    let mut encoded = Vec::new();
    for (l, r) in left.chunks(MP3_CHUNK).zip(right.chunks(MP3_CHUNK)) {
        interleave(l, r, &mut pcm);
        encoded.clear();
        encoded.reserve(max_required_buffer_size(pcm.len() / CHANNELS));
        encoder
            .encode_to_vec(InterleavedPcm(&pcm), &mut encoded)
            .map_err(|e| failed(&e))?;
        write(out, &encoded)?;
    }
    encoded.clear();
    encoded.reserve(max_required_buffer_size(0));
    encoder
        .flush_to_vec::<FlushNoGap>(&mut encoded)
        .map_err(|e| failed(&e))?;
    write(out, &encoded)
}

/// An ID3v2.3 tag with the title and artist as UTF-16, which every player reads.
fn id3v2(title: &str, artist: &str) -> Vec<u8> {
    let mut frames = Vec::new();
    for (id, text) in [(b"TIT2", title), (b"TPE1", artist)] {
        if text.is_empty() {
            continue;
        }
        let mut body = vec![1, 0xFF, 0xFE]; // UTF-16 with a little-endian byte-order mark
        body.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        frames.extend_from_slice(id);
        frames.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frames.extend_from_slice(&[0, 0]);
        frames.extend(body);
    }
    if frames.is_empty() {
        return frames;
    }
    // The tag's size is "syncsafe": 7 bits per byte.
    let size = frames.len() as u32;
    let mut tag = b"ID3\x03\x00\x00".to_vec();
    tag.extend([21, 14, 7, 0].map(|shift| ((size >> shift) & 0x7F) as u8));
    tag.extend(frames);
    tag
}

/// 16-bit PCM WAV with triangular dither.
fn wav(out: &mut impl Write, left: &[f32], right: &[f32], sample_rate: u32) -> Result<(), String> {
    let data =
        u32::try_from(left.len() * CHANNELS * 2).map_err(|_| "the song is too long for a wav file; export an mp3.")?;
    let channels = CHANNELS as u16;
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(36 + data).to_le_bytes());
    header.extend_from_slice(b"WAVEfmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes()); // PCM
    header.extend_from_slice(&channels.to_le_bytes());
    header.extend_from_slice(&sample_rate.to_le_bytes());
    header.extend_from_slice(&(sample_rate * u32::from(channels) * 2).to_le_bytes());
    header.extend_from_slice(&(channels * 2).to_le_bytes());
    header.extend_from_slice(&16u16.to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&data.to_le_bytes());
    let mut state = 0x2545_F491_u32;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f32 / u32::MAX as f32
    };
    let mut write = || -> io::Result<()> {
        out.write_all(&header)?;
        for sample in left.iter().zip(right).flat_map(|(l, r)| [*l, *r]) {
            let dither = random() - random();
            let value = (sample * 32767.0 + dither).round().clamp(-32768.0, 32767.0) as i16;
            out.write_all(&value.to_le_bytes())?;
        }
        Ok(())
    };
    write().map_err(|e| e.to_string())
}

/// A song title as a Windows file name: no `<>:"/\|?*` or control characters, no trailing
/// dots or spaces, and not too long.
pub fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let short: String = clean.chars().take(150).collect();
    let short = short.trim_end_matches(['.', ' ']);
    if short.is_empty() {
        "emo".into()
    } else {
        short.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 440 Hz tone at half scale.
    fn tone(seconds: f32, rate: u32) -> Vec<f32> {
        let frames = (seconds * rate as f32) as usize;
        (0..frames)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5)
            .collect()
    }

    #[test]
    fn writes_a_wav_header() {
        let mut file = Vec::new();
        let tone = tone(1.0, 48000);
        wav(&mut file, &tone, &tone, 48000).unwrap();
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(&file[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(file[24..28].try_into().unwrap()), 48000);
        assert_eq!(u32::from_le_bytes(file[40..44].try_into().unwrap()), 48000 * 2 * 2);
        assert_eq!(file.len(), 44 + 48000 * 2 * 2);
        // A sample at 0.5 lands within one step of 16384.
        let first_peak = (0..1000)
            .map(|i| i16::from_le_bytes(file[44 + i * 2..46 + i * 2].try_into().unwrap()))
            .max()
            .unwrap();
        assert!((16382..=16385).contains(&first_peak), "{first_peak}");
    }

    #[test]
    fn encodes_an_mp3_with_tags() {
        let mut file = Vec::new();
        let tone = tone(2.0, 48000);
        mp3(&mut file, &tone, &tone, 48000, "Café ☾", "Ben").unwrap();
        assert_eq!(&file[..4], b"ID3\x03");
        let tag_size = file[6..10].iter().fold(0usize, |size, &b| (size << 7) | b as usize);
        // The first MPEG frame follows the tag: sync bits, then MPEG-1 Layer III.
        assert_eq!(file[10 + tag_size], 0xFF);
        assert_eq!(file[11 + tag_size] & 0xFE, 0xFA);
        // 320 kbps for 2 s is 80 000 bytes, give or take the encoder's start and end.
        let audio = file.len() - 10 - tag_size;
        assert!((78_000..=84_000).contains(&audio), "{audio}");
        let title: Vec<u8> = "Café ☾".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(file.windows(title.len()).any(|w| w == title));
    }

    #[test]
    fn leaves_out_empty_tags() {
        assert!(id3v2("", "").is_empty());
        let tag = id3v2("Song", "");
        assert_eq!(&tag[10..14], b"TIT2");
        assert!(!tag.windows(4).any(|w| w == b"TPE1"));
    }

    #[test]
    fn saves_beside_the_target_first() {
        let dir = std::env::temp_dir().join(format!("emo-export-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.wav");
        let tone = tone(0.1, 48000);
        let rendered = Rendered {
            channels: [tone.clone(), tone],
            rate: 48000,
        };
        save(&path, Format::Wav, &rendered, "Song", "").unwrap();
        assert!(path.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        // A WAV and an MP3 of one song at once don't share the file they're written to.
        assert_ne!(part_of(&path), part_of(&path.with_extension("mp3")));
        // A folder that isn't there: an error, and no part file left.
        let missing = dir.join("missing").join("song.mp3");
        assert!(save(&missing, Format::Mp3, &rendered, "Song", "").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn makes_file_names() {
        assert_eq!(file_name("AC/DC: Back in Black?"), "AC DC Back in Black");
        assert_eq!(file_name("song. . ."), "song");
        assert_eq!(file_name("***"), "emo");
        assert_eq!(file_name(&"a".repeat(300)).len(), 150);
    }
}
