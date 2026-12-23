//! Spotify's level in the Windows volume mixer. While emo plays Spotify, Spotify's sessions sit at
//! `LIVE_MIXER_LEVEL` so only emo's version is heard. The level emo found is written to a file
//! before it changes, and put back when Spotify mode ends, when emo exits (a Windows shutdown
//! included), by the guard process when emo dies, or at emo's next start after a power cut.

use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::{Interface, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateActive, IAudioSessionControl, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, INFINITE, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

/// Spotify's mixer level while emo plays it: low enough that Spotify's own sound isn't heard under
/// emo's, and float capture keeps the detail at it (docs/research/spotify-capture).
pub const LIVE_MIXER_LEVEL: f32 = 0.001;
/// A level this close to `LIVE_MIXER_LEVEL` is emo's own.
const LEVEL_TOLERANCE: f32 = 0.00001;
/// The saved levels, in emo's app-data folder.
pub const LEVEL_FILE: &str = "spotify-level.json";
/// The guard's flag: `emo.exe --guard <emo's pid> <level file>`.
pub const GUARD_FLAG: &str = "--guard";
/// How long the guard keeps trying to find Spotify's sessions after emo ends.
const GUARD_TRIES: u32 = 10;
/// How often a level left by a power cut is retried at start, until Spotify's session appears.
const RESTORE_RETRY: Duration = Duration::from_secs(2);

/// Whether Spotify mode runs in this emo, so the start-up restore leaves the levels to it.
pub static LIVE_RUNNING: AtomicBool = AtomicBool::new(false);

/// One of Spotify's volume-mixer sessions.
pub struct Session {
    pub device: String,
    pub pid: u32,
    control: IAudioSessionControl,
    pub volume: ISimpleAudioVolume,
}

impl Session {
    /// Whether Spotify has sound going to this PC through it now.
    pub fn active(&self) -> bool {
        unsafe { self.control.GetState() }.is_ok_and(|state| state == AudioSessionStateActive)
    }

    pub fn level(&self) -> Option<f32> {
        unsafe { self.volume.GetMasterVolume() }.ok()
    }

    fn set_level(&self, level: f32) -> bool {
        unsafe { self.volume.SetMasterVolume(level, std::ptr::null()) }.is_ok()
    }
}

/// Starts COM for the calling thread, in the multithreaded apartment every Spotify-mode thread uses.
pub fn com() {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
}

/// Spotify's sessions on every active output device, the one playing first.
pub fn spotify_sessions() -> Vec<Session> {
    let mut found = sessions().unwrap_or_default();
    found.sort_by_cached_key(|s| !s.active());
    found
}

fn sessions() -> windows::core::Result<Vec<Session>> {
    let mut found = Vec::new();
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..devices.GetCount()? {
            let device = devices.Item(d)?;
            let id = device.GetId()?;
            let name = id.to_string().unwrap_or_default();
            CoTaskMemFree(Some(id.0 as *const _));
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
            let list = manager.GetSessionEnumerator()?;
            for s in 0..list.GetCount()? {
                let control = list.GetSession(s)?;
                let Ok(pid) = control.cast::<IAudioSessionControl2>().and_then(|c| c.GetProcessId()) else {
                    continue;
                };
                if !is_spotify(pid) {
                    continue;
                }
                found.push(Session {
                    device: name.clone(),
                    pid,
                    volume: control.cast()?,
                    control,
                });
            }
        }
    }
    Ok(found)
}

pub fn is_spotify(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        let named = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length);
        let _ = CloseHandle(process);
        named.is_ok() && file_name_is_spotify(&String::from_utf16_lossy(&path[..length as usize]))
    }
}

fn file_name_is_spotify(path: &str) -> bool {
    path.rsplit('\\')
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("Spotify.exe"))
}

/// The levels emo found, by output device, kept in `LEVEL_FILE` while Spotify is turned down.
pub struct Saved {
    file: PathBuf,
    levels: HashMap<String, f32>,
}

impl Saved {
    pub fn load(file: PathBuf) -> Saved {
        let levels = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Saved { file, levels }
    }

    fn write(&self) {
        if let Some(dir) = self.file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&self.file, serde_json::to_vec(&self.levels).unwrap_or_default());
    }

    /// The level Spotify had on `device` before emo turned it down.
    pub fn level(&self, device: &str) -> f32 {
        self.levels.get(device).copied().unwrap_or(1.0)
    }

    /// Turns every session that isn't at `LIVE_MIXER_LEVEL` down to it, saving its level first: one
    /// Spotify just opened, or one the user raised in the Volume Mixer. Returns whether it turned one down.
    pub fn hold_down(&mut self, sessions: &[Session]) -> bool {
        let mut changed = false;
        for session in sessions {
            let Some(level) = session.level() else { continue };
            if (level - LIVE_MIXER_LEVEL).abs() <= LEVEL_TOLERANCE {
                continue;
            }
            self.levels.insert(session.device.clone(), level);
            self.write();
            changed |= session.set_level(LIVE_MIXER_LEVEL);
        }
        changed
    }

    /// Puts each saved level back on the sessions it finds, unless the user moved that session's level
    /// since. Returns whether nothing is left to restore; the file goes once nothing is.
    pub fn restore(&mut self, sessions: &[Session]) -> bool {
        let mut done = Vec::new();
        for session in sessions {
            let Some(&saved) = self.levels.get(&session.device) else {
                continue;
            };
            let still_emos = session
                .level()
                .is_some_and(|level| (level - LIVE_MIXER_LEVEL).abs() <= LEVEL_TOLERANCE);
            if !still_emos || session.set_level(saved) {
                done.push(session.device.clone());
            }
        }
        for device in done {
            self.levels.remove(&device);
        }
        if self.levels.is_empty() {
            let _ = std::fs::remove_file(&self.file);
            true
        } else {
            self.write();
            false
        }
    }
}

/// Starts the guard once per run: emo itself, waiting for this emo to end.
pub fn start_guard(file: &Path) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let Ok(exe) = std::env::current_exe() else { return };
    let spawn = |flags: u32| {
        Command::new(&exe)
            .arg(GUARD_FLAG)
            .arg(std::process::id().to_string())
            .arg(file)
            .creation_flags(flags)
            .spawn()
    };
    // Outside any job emo runs in, so a job that ends with emo doesn't end the guard too.
    if spawn(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).is_err() {
        let _ = spawn(CREATE_NO_WINDOW);
    }
}

/// The guard process: waits for emo `pid` to end, then restores the levels it left in `file`.
pub fn guard(pid: u32, file: PathBuf) {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return;
        };
        WaitForSingleObject(process, INFINITE);
        let _ = CloseHandle(process);
    }
    if !file.exists() {
        return;
    }
    com();
    let mut saved = Saved::load(file);
    for _ in 0..GUARD_TRIES {
        if saved.restore(&spotify_sessions()) {
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Restores the levels in `file` as soon as Spotify's session appears: at start after a power cut,
/// or after Spotify mode ended while Spotify was closed. Stops if Spotify mode starts and takes them over.
pub fn restore_left_over(file: PathBuf) {
    if !file.exists() {
        return;
    }
    std::thread::spawn(move || {
        com();
        loop {
            if LIVE_RUNNING.load(Ordering::SeqCst) || Saved::load(file.clone()).restore(&spotify_sessions()) {
                return;
            }
            std::thread::sleep(RESTORE_RETRY);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotify_by_file_name() {
        assert!(file_name_is_spotify(
            r"C:\Users\someone\AppData\Roaming\Spotify\Spotify.exe"
        ));
        assert!(file_name_is_spotify(
            r"C:\Program Files\WindowsApps\SpotifyAB\spotify.exe"
        ));
        assert!(!file_name_is_spotify(r"C:\Program Files\NotSpotify.exe"));
        assert!(!file_name_is_spotify(r"C:\Spotify.exe\other.exe"));
    }

    #[test]
    fn saved_levels_round_trip_and_default() {
        let dir = std::env::temp_dir().join(format!("emo-test-levels-{}", std::process::id()));
        let file = dir.join(LEVEL_FILE);
        let mut saved = Saved::load(file.clone());
        assert_eq!(saved.level("device"), 1.0);
        saved.levels.insert("device".into(), 0.42);
        saved.write();
        assert_eq!(Saved::load(file.clone()).level("device"), 0.42);
        assert!(
            Saved::load(file.clone()).restore(&[]) == false,
            "kept while no session is found"
        );
        assert!(file.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
