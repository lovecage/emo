//! Reading a whole song file into memory (docs/sound.md, *File formats*). Symphonia finds the
//! container and decodes every codec but Opus, which goes through opus-rs.

use std::io::Cursor;
use std::sync::Arc;

use opus_rs::multistream::{ChannelMappingTable, MultistreamDecoder};
use opus_rs::OpusDecoder;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardVisualKey};
use symphonia::core::packet::Packet;

use super::{windows_decode, Song};

/// Opus always decodes at this rate.
const OPUS_RATE: u32 = 48_000;
/// The longest Opus packet, in frames at `OPUS_RATE`: 120 ms.
const OPUS_MAX_FRAMES: usize = 5760;

/// What the window shows when a file can't be read.
pub const UNREADABLE: &str =
    "emo can't read this file. mp3, wav, flac, aac, alac, aiff, ogg and opus files work, and the audio of mp4 and webm videos.";

/// Decodes a whole song, and gives the cover's picture file if one is in it. `extension`: the
/// file's extension, a hint for finding its container. Symphonia reads it; a file it can't read
/// goes to Windows' own decoders.
pub fn decode(bytes: Vec<u8>, extension: Option<&str>) -> Result<(Song, Option<Vec<u8>>), String> {
    let bytes: Arc<[u8]> = bytes.into();
    let mut cover = None;
    let (rate, planes) = match read(bytes.clone(), extension, &mut cover) {
        Some((rate, mut planes)) => {
            if let Some(edit) = mp4_edit(&bytes) {
                edit.apply(&mut planes, rate);
            }
            (rate, planes)
        }
        None => windows_decode::decode(&bytes).ok_or(UNREADABLE)?,
    };
    let channels = to_stereo(planes);
    if channels.first().is_none_or(Vec::is_empty) {
        return Err(UNREADABLE.into());
    }
    Ok((Song { rate, channels }, cover))
}

/// The front cover among the pictures in a file's tags, else the first picture.
fn cover_in(format: &mut dyn FormatReader) -> Option<Vec<u8>> {
    let mut metadata = format.metadata();
    let tags = metadata.skip_to_latest()?;
    let pictures = || {
        let of_tracks = tags.per_track.iter().flat_map(|track| &track.metadata.visuals);
        tags.media.visuals.iter().chain(of_tracks)
    };
    pictures()
        .find(|picture| picture.usage == Some(StandardVisualKey::FrontCover))
        .or(pictures().next())
        .map(|picture| picture.data.to_vec())
}

/// Symphonia's decoding: the sample rate and the channels, or `None` when it can't read the file.
/// `cover` gets the picture in it.
fn read(bytes: Arc<[u8]>, extension: Option<&str>, cover: &mut Option<Vec<u8>>) -> Option<(u32, Vec<Vec<f32>>)> {
    let source = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = extension {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, source, FormatOptions::default(), MetadataOptions::default())
        .ok()?;
    *cover = cover_in(&mut *format);
    let track = format.default_track(TrackType::Audio)?;
    let id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio())?.clone();
    if params.codec == CODEC_ID_OPUS {
        let head = OpusHead::read(params.extra_data.as_deref()?)?;
        return decode_opus(&mut *format, id, &head);
    }
    let rate = params.sample_rate?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .ok()?;
    let mut planes: Vec<Vec<f32>> = Vec::new();
    let mut scratch: Vec<Vec<f32>> = Vec::new();
    while let Some(packet) = next(&mut *format, id)? {
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged packet is skipped, as players do.
            Err(Error::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let frames = decoded.frames();
        scratch.resize_with(decoded.num_planes(), Vec::new);
        for plane in &mut scratch {
            plane.resize(frames, 0.0);
        }
        decoded.copy_to_slice_planar::<f32, _>(&mut scratch);
        planes.resize_with(scratch.len().max(planes.len()), Vec::new);
        for (plane, part) in planes.iter_mut().zip(&scratch) {
            plane.extend_from_slice(part);
        }
    }
    planes.first().is_some_and(|p| !p.is_empty()).then_some((rate, planes))
}

/// The track's next packet: `Some(None)` at the end of the file, `None` when it can't be read.
fn next(format: &mut dyn FormatReader, id: u32) -> Option<Option<Packet>> {
    loop {
        match format.next_packet() {
            Ok(Some(packet)) if packet.track_id == id => return Some(Some(packet)),
            Ok(Some(_)) => continue,
            Ok(None) => return Some(None),
            // A file cut short plays up to where it stops.
            Err(Error::IoError(_)) => return Some(None),
            Err(Error::DecodeError(_)) => continue,
            Err(_) => return None,
        }
    }
}

/// Mixes more than two channels down to stereo by Web Audio's speaker rules, as the window did.
/// Planes come in WAVE order (front left, front right, centre, LFE, the surrounds).
fn to_stereo(mut planes: Vec<Vec<f32>>) -> Vec<Vec<f32>> {
    const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let mix = |planes: &[Vec<f32>], weights: &[(usize, f32)]| -> Vec<f32> {
        (0..planes[0].len())
            .map(|i| weights.iter().map(|&(plane, weight)| planes[plane][i] * weight).sum())
            .collect()
    };
    match planes.len() {
        0..=2 => planes,
        // Quad: front and back at half each.
        4 => vec![mix(&planes, &[(0, 0.5), (2, 0.5)]), mix(&planes, &[(1, 0.5), (3, 0.5)])],
        // 5.1: the centre and the surrounds at half power, the LFE left out.
        6 => vec![
            mix(&planes, &[(0, 1.0), (2, HALF_POWER), (4, HALF_POWER)]),
            mix(&planes, &[(1, 1.0), (2, HALF_POWER), (5, HALF_POWER)]),
        ],
        // Any other layout keeps its first two channels.
        _ => {
            planes.truncate(2);
            planes
        }
    }
}

/// An MP4 audio track's edit: the stretch of the decoded sound the file means to be heard. AAC
/// encoders put priming frames before the sound and padding after it; the edit list leaves them out.
/// Symphonia doesn't read edit lists, so emo does.
#[derive(Debug, PartialEq)]
struct Edit {
    /// In the track's own time units, `scale` a second.
    start: u64,
    length: Option<u64>,
    scale: u32,
}

impl Edit {
    fn apply(&self, planes: &mut [Vec<f32>], rate: u32) {
        let frames = |units: u64| (units as u128 * rate as u128 / self.scale.max(1) as u128) as usize;
        let start = frames(self.start);
        for plane in planes {
            let end = self
                .length
                .map_or(plane.len(), |l| (start + frames(l)).min(plane.len()));
            plane.truncate(end);
            plane.drain(..start.min(plane.len()));
        }
    }
}

/// The edit of the first sound track in an MP4 file, if it has one.
fn mp4_edit(bytes: &[u8]) -> Option<Edit> {
    if bytes.get(4..8) != Some(b"ftyp") {
        return None;
    }
    let moov = boxes(bytes).find(|(kind, _)| kind == b"moov")?.1;
    // The movie's time units, which the edit's length is counted in.
    let movie_scale = boxes(moov)
        .find(|(kind, _)| kind == b"mvhd")
        .and_then(|(_, body)| full_box_u32(body, 12, 20))?;
    for (kind, trak) in boxes(moov) {
        if &kind != b"trak" {
            continue;
        }
        let mdia = boxes(trak).find(|(kind, _)| kind == b"mdia")?.1;
        let sound = boxes(mdia).any(|(kind, body)| &kind == b"hdlr" && body.get(8..12) == Some(b"soun"));
        if !sound {
            continue;
        }
        let scale = boxes(mdia)
            .find(|(kind, _)| kind == b"mdhd")
            .and_then(|(_, body)| full_box_u32(body, 12, 20))?;
        let elst = boxes(trak)
            .find(|(kind, _)| kind == b"edts")
            .and_then(|(_, edts)| boxes(edts).find(|(kind, _)| kind == b"elst"))?
            .1;
        let version = *elst.first()?;
        let count = u32::from_be_bytes(elst.get(4..8)?.try_into().ok()?) as usize;
        let size = if version == 1 { 20 } else { 12 };
        for i in 0..count {
            let entry = elst.get(8 + i * size..8 + (i + 1) * size)?;
            let (duration, time) = if version == 1 {
                (
                    u64::from_be_bytes(entry[..8].try_into().ok()?),
                    i64::from_be_bytes(entry[8..16].try_into().ok()?),
                )
            } else {
                (
                    u32::from_be_bytes(entry[..4].try_into().ok()?) as u64,
                    i32::from_be_bytes(entry[4..8].try_into().ok()?) as i64,
                )
            };
            // -1 is an empty edit: a pause before the track, which emo doesn't add.
            if time < 0 {
                continue;
            }
            let length = (duration > 0).then(|| (duration as u128 * scale as u128 / movie_scale.max(1) as u128) as u64);
            return Some(Edit {
                start: time as u64,
                length,
                scale,
            });
        }
        return None;
    }
    None
}

/// A full box's time scale: at `v0` in a version 0 box, at `v1` in a version 1 box.
fn full_box_u32(body: &[u8], v0: usize, v1: usize) -> Option<u32> {
    let at = if *body.first()? == 1 { v1 } else { v0 };
    Some(u32::from_be_bytes(body.get(at..at + 4)?.try_into().ok()?))
}

/// The boxes in `data`, as (type, body).
fn boxes(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        let header = data.get(at..at + 8)?;
        let mut size = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
        let kind: [u8; 4] = header[4..8].try_into().ok()?;
        let mut body_start = at + 8;
        if size == 1 {
            size = u64::from_be_bytes(data.get(at + 8..at + 16)?.try_into().ok()?) as usize;
            body_start = at + 16;
        } else if size == 0 {
            size = data.len() - at;
        }
        let end = at
            .checked_add(size)
            .filter(|&e| e <= data.len() && size >= body_start - at)?;
        let body = &data[body_start..end];
        at = end;
        Some((kind, body))
    })
}

/// The Opus identification header (RFC 7845 section 5.1).
struct OpusHead {
    channels: u8,
    pre_skip: usize,
    /// Output gain as a factor.
    gain: f32,
    family: u8,
    /// The bytes after the gain: the channel mapping for families other than 0.
    tail: Vec<u8>,
}

impl OpusHead {
    fn read(data: &[u8]) -> Option<OpusHead> {
        if data.len() < 19 || &data[..8] != b"OpusHead" {
            return None;
        }
        let gain_db = i16::from_le_bytes([data[16], data[17]]) as f32 / 256.0;
        Some(OpusHead {
            channels: data[9],
            pre_skip: u16::from_le_bytes([data[10], data[11]]) as usize,
            gain: 10f32.powf(gain_db / 20.0),
            family: data[18],
            tail: data[19..].to_vec(),
        })
    }
}

enum Opus {
    Plain(Box<OpusDecoder>),
    Multi(Box<MultistreamDecoder>),
}

/// Decodes an Opus track. The header's pre-skip is dropped from the start; Ogg also marks how much
/// of the last packet is padding, from its granule positions.
fn decode_opus(format: &mut dyn FormatReader, id: u32, head: &OpusHead) -> Option<(u32, Vec<Vec<f32>>)> {
    let channels = head.channels.max(1) as usize;
    let mut decoder = if head.family == 0 && channels <= 2 {
        Opus::Plain(Box::new(OpusDecoder::new(OPUS_RATE as i32, channels).ok()?))
    } else {
        let table = ChannelMappingTable::parse(head.family, head.channels, &head.tail)?;
        Opus::Multi(Box::new(MultistreamDecoder::new(OPUS_RATE as i32, table).ok()?))
    };
    let mut planes = vec![Vec::new(); channels];
    let mut out = vec![0.0f32; OPUS_MAX_FRAMES * channels];
    let mut skip = head.pre_skip;
    while let Some(packet) = next(format, id)? {
        let decoded = match &mut decoder {
            Opus::Plain(d) => d.decode(&packet.data, OPUS_MAX_FRAMES, &mut out),
            Opus::Multi(d) => d.decode(&packet.data, OPUS_MAX_FRAMES, &mut out),
        };
        let Ok(frames) = decoded else {
            continue;
        };
        let start = skip.min(frames);
        skip -= start;
        let end = frames.saturating_sub(packet.trim_end.get() as usize).max(start);
        for frame in start..end {
            for (channel, plane) in planes.iter_mut().enumerate() {
                plane.push(out[frame * channels + channel] * head.gain);
            }
        }
    }
    // Families other than 0 use Vorbis order; put the channels emo mixes into WAVE order.
    if head.family != 0 {
        planes = match channels {
            // front left, centre, front right, rear left, rear right, LFE
            6 => [0, 2, 1, 5, 3, 4]
                .iter()
                .map(|&i| std::mem::take(&mut planes[i]))
                .collect(),
            3 | 5 | 7 | 8 => vec![std::mem::take(&mut planes[0]), std::mem::take(&mut planes[2])],
            _ => planes,
        };
    }
    Some((OPUS_RATE, planes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16-bit stereo WAV of a 440 Hz tone at `rate`.
    fn wav(seconds: f32, rate: u32) -> Vec<u8> {
        let frames = (seconds * rate as f32) as usize;
        let mut data = Vec::new();
        for i in 0..frames {
            let v = ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 16384.0) as i16;
            data.extend(v.to_le_bytes());
            data.extend((-v).to_le_bytes());
        }
        let mut file = b"RIFF".to_vec();
        file.extend((36 + data.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(2u16.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * 4).to_le_bytes());
        file.extend(4u16.to_le_bytes());
        file.extend(16u16.to_le_bytes());
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        file
    }

    #[test]
    fn decodes_a_wav() {
        let (song, cover) = decode(wav(0.5, 44100), Some("wav")).unwrap();
        assert!(cover.is_none());
        assert_eq!(song.rate, 44100);
        assert_eq!(song.channels.len(), 2);
        assert_eq!(song.frames(), 22050);
        let peak = song.channels[0].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.01, "{peak}");
        // The right channel is the left one turned over.
        assert!((song.channels[0][100] + song.channels[1][100]).abs() < 1e-4);
    }

    #[test]
    fn refuses_what_isnt_sound() {
        assert_eq!(decode(b"not a song at all".to_vec(), None).err().unwrap(), UNREADABLE);
        assert!(decode(Vec::new(), Some("mp3")).is_err());
    }

    #[test]
    fn mixes_down_to_stereo() {
        let planes = |n: usize| (0..n).map(|c| vec![c as f32 + 1.0; 3]).collect::<Vec<_>>();
        assert_eq!(to_stereo(planes(1)).len(), 1);
        let quad = to_stereo(planes(4));
        assert_eq!(quad[0][0], 0.5 * 1.0 + 0.5 * 3.0);
        let surround = to_stereo(planes(6));
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((surround[1][0] - (2.0 + h * 3.0 + h * 6.0)).abs() < 1e-5);
        assert_eq!(to_stereo(planes(3)), vec![vec![1.0; 3], vec![2.0; 3]]);
    }

    /// A check against ffmpeg's decoding, for the files in `EMO_DECODE_FILES` (separated by `;`),
    /// which needs ffmpeg on the PATH: `cargo test decodes_like_ffmpeg -- --ignored --nocapture`.
    /// With `EMO_DECODE_WINDOWS` set, it checks Windows' decoders instead of Symphonia.
    /// For each file it prints how far emo's decoding is shifted from ffmpeg's, the lengths, and
    /// the difference's level below the signal.
    #[test]
    #[ignore]
    fn decodes_like_ffmpeg() {
        let files = std::env::var("EMO_DECODE_FILES").expect("EMO_DECODE_FILES");
        for file in files.split(';').filter(|f| !f.is_empty()) {
            let path = std::path::Path::new(file);
            let extension = path.extension().and_then(|e| e.to_str());
            let started = std::time::Instant::now();
            let bytes = std::fs::read(path).unwrap();
            // EMO_DECODE_WINDOWS: through Windows' decoders only.
            let song = if std::env::var("EMO_DECODE_WINDOWS").is_ok() {
                let (rate, planes) = windows_decode::decode(&bytes).unwrap();
                Song {
                    rate,
                    channels: to_stereo(planes),
                }
            } else {
                decode(bytes, extension).unwrap().0
            };
            let took = started.elapsed();
            let output = std::process::Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-i",
                    file,
                    "-f",
                    "f32le",
                    "-acodec",
                    "pcm_f32le",
                    "-ac",
                    "2",
                    "-",
                ])
                .output()
                .unwrap();
            let theirs: Vec<f32> = output
                .stdout
                .chunks_exact(4)
                .step_by(2)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            let ours = song.channel(0);
            // The shift that lines the two up best, by correlation over a stretch in the middle.
            let middle = theirs.len() / 2;
            let span = 8192;
            let best = (-3000i64..=3000)
                .max_by(|a, b| {
                    let score = |shift: i64| -> f64 {
                        (0..span)
                            .map(|i| {
                                let t = theirs[middle + i] as f64;
                                let o = ours
                                    .get((middle as i64 + i as i64 + shift) as usize)
                                    .copied()
                                    .unwrap_or(0.0);
                                t * o as f64
                            })
                            .sum()
                    };
                    score(*a).total_cmp(&score(*b))
                })
                .unwrap();
            let (mut signal, mut error) = (0.0f64, 0.0f64);
            for i in 4096..theirs.len().saturating_sub(4096) {
                let t = theirs[i] as f64;
                let o = ours.get((i as i64 + best) as usize).copied().unwrap_or(0.0) as f64;
                signal += t * t;
                error += (t - o) * (t - o);
            }
            println!(
                "{file}: rate {}, {} channels, shift {best}, frames {} vs ffmpeg {}, difference {:.1} dB, decoded in {took:?}",
                song.rate,
                song.channels.len(),
                ours.len(),
                theirs.len(),
                10.0 * (error / signal).log10()
            );
        }
    }

    #[test]
    fn reads_an_opus_head() {
        let mut head = b"OpusHead".to_vec();
        head.extend([1, 2]);
        head.extend(312u16.to_le_bytes());
        head.extend(48000u32.to_le_bytes());
        head.extend((-256i16).to_le_bytes());
        head.push(0);
        let head = OpusHead::read(&head).unwrap();
        assert_eq!((head.channels, head.pre_skip, head.family), (2, 312, 0));
        assert!((head.gain - 10f32.powf(-1.0 / 20.0)).abs() < 1e-6);
        assert!(OpusHead::read(b"OpusHead").is_none());
    }
}
