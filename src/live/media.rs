//! Spotify's Windows media session: what it plays, where it is, and play, pause and seek. It's the
//! session behind a keyboard's media keys, so it works without Spotify's own API.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as MediaSession,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;

/// Spotify may name a song a moment before it hands over the cover: how often and how many times
/// it's asked.
const COVER_EVERY: Duration = Duration::from_millis(250);
const COVER_TRIES: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Playback {
    Playing,
    Paused,
    /// Stopped, changing, or no answer.
    Other,
}

/// Where Spotify is in its song, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    pub position: f64,
    pub end: f64,
    /// When Spotify last reported its position, in `DateTime` units.
    pub reported: i64,
}

/// Finds Spotify's media session. The manager is kept, since asking Windows for it takes a while,
/// and it gives the same session object each time for as long as the session lasts (measured).
#[derive(Default)]
pub struct Media {
    manager: Option<Manager>,
}

impl Media {
    pub fn find(&mut self) -> Option<MediaSession> {
        if self.manager.is_none() {
            self.manager = Manager::RequestAsync().ok()?.join().ok();
        }
        let sessions = self.manager.as_ref()?.GetSessions().ok()?;
        (0..sessions.Size().ok()?)
            .filter_map(|i| sessions.GetAt(i).ok())
            .find(|s| s.SourceAppUserModelId().is_ok_and(|id| is_spotify_app(&id.to_string())))
    }
}

/// The cover of the song `title` Spotify plays, as a picture file. It waits for Spotify, so it's for
/// a thread of its own.
pub fn cover(title: &str) -> Option<Vec<u8>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let session = Media::default().find()?;
    (0..COVER_TRIES).find_map(|i| {
        if i > 0 {
            std::thread::sleep(COVER_EVERY);
        }
        read_cover(&session, title).ok().flatten()
    })
}

fn read_cover(session: &MediaSession, title: &str) -> windows::core::Result<Option<Vec<u8>>> {
    let properties = session.TryGetMediaPropertiesAsync()?.join()?;
    if properties.Title()?.to_string() != title {
        return Ok(None);
    }
    let picture = properties.Thumbnail()?.OpenReadAsync()?.join()?;
    let size = picture.Size()?;
    if size == 0 || size > crate::cover::MAX_BYTES as u64 {
        return Ok(None);
    }
    let reader = DataReader::CreateDataReader(&picture.GetInputStreamAt(0)?)?;
    let mut bytes = vec![0; reader.LoadAsync(size as u32)?.join()? as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(Some(bytes))
}

/// What Spotify has announced since the worker last looked. Windows' events set these from its own
/// threads, within a few hundredths of a second of a skip (docs/research/spotify-capture).
#[derive(Default)]
pub struct Announced {
    song: AtomicBool,
    timeline: AtomicBool,
}

impl Announced {
    /// Whether Spotify announced a new song, title or artist; clears it.
    pub fn take_song(&self) -> bool {
        self.song.swap(false, Ordering::SeqCst)
    }

    /// Whether Spotify reported its position afresh (a seek, a skip, or its regular report); clears it.
    pub fn take_timeline(&self) -> bool {
        self.timeline.swap(false, Ordering::SeqCst)
    }
}

/// Spotify's media session, with its song and position announcements going to an `Announced`.
pub struct Spotify {
    session: MediaSession,
    song_token: Option<i64>,
    timeline_token: Option<i64>,
}

impl Spotify {
    /// Listens to `session`. Both announcements start as made, so the worker reads Spotify afresh.
    pub fn watch(session: MediaSession, announced: &Arc<Announced>) -> Spotify {
        let raise = |flag: fn(&Announced) -> &AtomicBool| {
            let announced = announced.clone();
            move || flag(&announced).store(true, Ordering::SeqCst)
        };
        let (song, timeline) = (raise(|a| &a.song), raise(|a| &a.timeline));
        let song_token = session
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| Ok(song())))
            .ok();
        let timeline_token = session
            .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| Ok(timeline())))
            .ok();
        announced.song.store(true, Ordering::SeqCst);
        announced.timeline.store(true, Ordering::SeqCst);
        Spotify {
            session,
            song_token,
            timeline_token,
        }
    }

    pub fn session(&self) -> &MediaSession {
        &self.session
    }

    pub fn playback(&self) -> Playback {
        match self.session.GetPlaybackInfo().and_then(|info| info.PlaybackStatus()) {
            Ok(Status::Playing) => Playback::Playing,
            Ok(Status::Paused) => Playback::Paused,
            _ => Playback::Other,
        }
    }

    /// The song's title and artist.
    pub fn song(&self) -> Option<(String, String)> {
        let properties = self.session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        Some((
            properties.Title().map(|t| t.to_string()).unwrap_or_default(),
            properties.Artist().map(|a| a.to_string()).unwrap_or_default(),
        ))
    }

    /// Whether Spotify takes a seek now (not during an ad).
    pub fn can_seek(&self) -> bool {
        self.session
            .GetPlaybackInfo()
            .and_then(|info| info.Controls())
            .and_then(|controls| controls.IsPlaybackPositionEnabled())
            .unwrap_or(false)
    }

    /// Where Spotify is now: its last report, carried forward by the time it has played since
    /// (`playing`), counted from `resumed` (`DateTime` units) if Spotify last resumed after that report.
    pub fn timeline(&self, playing: bool, resumed: i64) -> Option<Timeline> {
        let timeline = self.session.GetTimelineProperties().ok()?;
        let reported = timeline.LastUpdatedTime().ok()?.UniversalTime;
        let mut position = seconds(timeline.Position().ok()?.Duration);
        if playing {
            position = carried_forward(position, reported, resumed, now_utc());
        }
        Some(Timeline {
            position,
            end: seconds(timeline.EndTime().ok()?.Duration),
            reported,
        })
    }

    /// Presses play (`true`) or pause. Returns whether Spotify took it.
    pub fn press(&self, play: bool) -> bool {
        let pressed = if play {
            self.session.TryPlayAsync()
        } else {
            self.session.TryPauseAsync()
        };
        pressed.and_then(|op| op.join()).unwrap_or(false)
    }

    /// Moves Spotify to `position` seconds into its song. Returns whether Spotify took it.
    pub fn seek(&self, position: f64) -> bool {
        let ticks = (position.max(0.0) * 1e7) as i64;
        self.session
            .TryChangePlaybackPositionAsync(ticks)
            .and_then(|op| op.join())
            .unwrap_or(false)
    }
}

impl Drop for Spotify {
    fn drop(&mut self) {
        if let Some(token) = self.song_token {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.timeline_token {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }
}

fn seconds(ticks: i64) -> f64 {
    ticks as f64 / 1e7
}

/// A position Spotify reported at `reported`, carried forward to `now`. A report made before the
/// last resume was made while paused, so the time counts only from the resume.
pub(super) fn carried_forward(position: f64, reported: i64, resumed: i64, now: i64) -> f64 {
    position + seconds(now - reported.max(resumed)).max(0.0)
}

/// Now, in `DateTime` units: 100 ns since 1601, UTC.
pub fn now_utc() -> i64 {
    let time = unsafe { GetSystemTimePreciseAsFileTime() };
    ((time.dwHighDateTime as i64) << 32) | time.dwLowDateTime as i64
}

fn is_spotify_app(id: &str) -> bool {
    id.to_ascii_lowercase().contains("spotify")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_position_counts_on_from_the_later_of_its_report_and_the_resume() {
        let second = 10_000_000;
        // Reported while playing: 4 s on.
        assert_eq!(
            super::carried_forward(30.0, 100 * second, 90 * second, 104 * second),
            34.0
        );
        // Reported while paused at 100 s, resumed at 106 s: only 2 s played by 108 s.
        assert_eq!(
            super::carried_forward(30.0, 100 * second, 106 * second, 108 * second),
            32.0
        );
    }

    #[test]
    fn spotify_app_ids() {
        assert!(super::is_spotify_app("Spotify.exe"));
        assert!(super::is_spotify_app("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"));
        assert!(!super::is_spotify_app(
            "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"
        ));
    }
}
