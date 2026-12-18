//! emo updates itself on launch from the repo's latest GitHub release (docs/updates.md). The new
//! `emo_windows_x64.exe` is downloaded next to the running exe, checked against the SHA-256 GitHub
//! lists for it, and swapped in. An idle emo hands its window over to the new one; a busy one
//! leaves it for the next launch. The old file goes at the next launch.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;
use windows::core::HSTRING;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows::Win32::System::Registry::{RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ};

use crate::setup::UNINSTALL_KEY;
use crate::temp::{self, Job};
use crate::tools;

/// The latest release, from GitHub's API.
const LATEST: &str = "https://api.github.com/repos/lovecage/emo/releases/latest";
/// The release file every copy updates from. The installer puts the same program in place.
const ASSET: &str = "emo_windows_x64.exe";
/// How often a launch tries to delete the file the last update replaced, every half second,
/// while that emo may still be closing.
const OLD_FILE_TRIES: u32 = 20;

/// The flag a replaced emo starts the new one with, followed by `Handoff::args`.
pub const HANDOFF_FLAG: &str = "--handoff";

/// What the new emo needs to take the old one's place: the old window, to close once the new one
/// has drawn, and where it sat, in workspace coordinates as `GetWindowPlacement` gives them.
#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
    pub window: isize,
    pub rect: [i32; 4],
    pub maximized: bool,
}

impl Handoff {
    pub fn args(&self) -> Vec<String> {
        let [left, top, right, bottom] = self.rect;
        [
            self.window as i64,
            left as i64,
            top as i64,
            right as i64,
            bottom as i64,
            self.maximized as i64,
        ]
        .map(|n| n.to_string())
        .to_vec()
    }

    /// Reads the arguments after `HANDOFF_FLAG`.
    pub fn parse(args: &[String]) -> Option<Handoff> {
        let numbers: Vec<i64> = args.iter().map(|a| a.parse().ok()).collect::<Option<_>>()?;
        let [window, left, top, right, bottom, maximized] = numbers[..] else {
            return None;
        };
        let pixel = |n: i64| i32::try_from(n).ok();
        Some(Handoff {
            window: window as isize,
            rect: [pixel(left)?, pixel(top)?, pixel(right)?, pixel(bottom)?],
            maximized: maximized != 0,
        })
    }
}

/// The window's status line while emo updates.
#[derive(Clone, Debug)]
pub struct Status {
    pub text: String,
    pub progress: Option<f64>,
    pub error: bool,
}

/// A newer release: its version, and the exe's address and SHA-256.
#[derive(Debug, PartialEq)]
struct Release {
    version: String,
    url: String,
    sha256: String,
}

/// At launch: tidies up after the last update, then swaps in a newer release if one is out.
/// A development build stays as it was built. `status` shows each step in the window; `ready`
/// gets the new version and the exe, now the new release, once it's in place.
pub fn at_launch(status: impl Fn(Status), ready: impl FnOnce(String, PathBuf)) {
    let Ok(exe) = std::env::current_exe() else { return };
    sweep(&exe);
    if cfg!(debug_assertions) {
        return;
    }
    let Some(release) = newer_release() else { return };
    let show = |text: String, progress: Option<f64>, error: bool| status(Status { text, progress, error });
    show(format!("updating emo to {}…", release.version), Some(0.0), false);
    match install(&exe, &release, &mut |progress| {
        show(format!("updating emo to {}…", release.version), progress, false)
    }) {
        Ok(()) => ready(release.version, exe),
        Err(reason) => show(format!("couldn't update emo: {reason}"), None, true),
    }
}

/// Starts the new emo in `exe`, to take over the window `handoff` describes.
pub fn start(exe: &Path, handoff: &Handoff) -> std::io::Result<std::process::Child> {
    Command::new(exe)
        .arg(HANDOFF_FLAG)
        .args(handoff.args())
        .stdin(Stdio::null())
        .spawn()
}

/// The latest release, when it's newer than this emo. Quietly nothing when offline.
fn newer_release() -> Option<Release> {
    let job = Job::new().ok()?;
    let output = job
        .spawn(
            Command::new(tools::system32("curl.exe"))
                .args(["--silent", "--location", "--fail", "--max-time", "15"])
                .args(["--header", "Accept: application/vnd.github+json", "--user-agent", "emo"])
                .arg(LATEST)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )
        .ok()?
        .wait_with_output()
        .ok()?;
    let release = release(&String::from_utf8_lossy(&output.stdout))?;
    newer(&release.version, env!("CARGO_PKG_VERSION")).then_some(release)
}

/// Reads GitHub's answer: the tag, and the exe's address and SHA-256.
fn release(json: &str) -> Option<Release> {
    let data: Value = serde_json::from_str(json).ok()?;
    let asset = data["assets"].as_array()?.iter().find(|a| a["name"] == ASSET)?;
    Some(Release {
        version: data["tag_name"].as_str()?.trim_start_matches('v').to_string(),
        url: asset["browser_download_url"].as_str()?.to_string(),
        sha256: asset["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase(),
    })
}

/// Whether version `a` ("0.3.0") is newer than `b`.
fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u64>> {
        v.trim_start_matches('v')
            .split('.')
            .map(|part| part.parse().ok())
            .collect()
    };
    matches!((parse(a), parse(b)), (Some(a), Some(b)) if a > b)
}

/// Downloads the release next to `exe`, checks it, and swaps it in.
fn install(exe: &Path, release: &Release, progress: &mut dyn FnMut(Option<f64>)) -> Result<(), String> {
    let job = Job::new().map_err(|e| e.to_string())?;
    let new = beside(exe, "new");
    tools::download(&job, &release.url, &new, progress)?;
    let bytes = fs::read(&new).map_err(|e| e.to_string())?;
    if sha256(&bytes) != release.sha256 {
        let _ = fs::remove_file(&new);
        return Err("the download doesn't match the release".into());
    }
    // A running exe can be renamed, not replaced: this one moves aside, the new one takes its name.
    let old = beside(exe, "old");
    fs::rename(exe, &old).map_err(|e| e.to_string())?;
    if let Err(e) = fs::rename(&new, exe) {
        let _ = fs::rename(&old, exe);
        let _ = fs::remove_file(&new);
        return Err(e.to_string());
    }
    if installed_at(exe.parent()) {
        set_installed_version(&release.version);
    }
    Ok(())
}

/// `<exe name>.<pid>.<kind>`, next to the exe.
pub(crate) fn beside(exe: &Path, kind: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{kind}", std::process::id()));
    exe.with_file_name(name)
}

/// The pid and kind of an update file beside `exe`: "emo.exe.1234.old", "emo.exe.1234.new", or the
/// download in progress, "emo.exe.1234.new.1234.part". Nothing for any other file there: the exe
/// may sit in a folder with other downloads.
fn update_file(exe_name: &str, name: &str) -> Option<(u32, &'static str)> {
    let rest = name.strip_prefix(exe_name)?.strip_prefix('.')?;
    let (pid, kind) = rest.split_once('.')?;
    let kind = match kind {
        "old" => "old",
        "new" => "new",
        _ if kind.starts_with("new.") && kind.ends_with(".part") => "new",
        _ => return None,
    };
    Some((pid.parse().ok()?, kind))
}

/// Deletes what an update left: the replaced exe, and downloads an emo that's gone left behind.
fn sweep(exe: &Path) {
    let (Some(dir), Some(exe_name)) = (exe.parent(), exe.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        match update_file(exe_name, &name) {
            Some((_, "old")) => {
                let path = entry.path();
                // The emo that was replaced may still be closing.
                std::thread::spawn(move || {
                    for _ in 0..OLD_FILE_TRIES {
                        if fs::remove_file(&path).is_ok() || !path.exists() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                });
            }
            Some((pid, _)) if !temp::is_running(pid) => {
                let _ = fs::remove_file(entry.path());
            }
            _ => {}
        }
    }
}

fn sha256(bytes: &[u8]) -> String {
    let mut hash = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut hash) };
    if status.is_err() {
        return String::new();
    }
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether the installer put emo in `dir`: its uninstall entry's install folder.
fn installed_at(dir: Option<&Path>) -> bool {
    let Some(dir) = dir else { return false };
    let mut buffer = [0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(UNINSTALL_KEY),
            &HSTRING::from("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if read.is_err() {
        return false;
    }
    let length = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    same_folder(&String::from_utf16_lossy(&buffer[..length]), dir)
}

/// The installer writes its folder in quotes.
fn same_folder(recorded: &str, dir: &Path) -> bool {
    let recorded = recorded.trim().trim_matches('"').trim_end_matches('\\');
    let dir = dir.to_string_lossy();
    !recorded.is_empty() && recorded.eq_ignore_ascii_case(dir.trim_end_matches('\\'))
}

/// The version Windows' installed apps show for emo.
fn set_installed_version(version: &str) {
    let value: Vec<u16> = version.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(UNINSTALL_KEY),
            &HSTRING::from("DisplayVersion"),
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            (value.len() * 2) as u32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_latest_release() {
        // GitHub's answer for lovecage/emo's latest release on 2026-12-14, trimmed.
        let found = release(include_str!("fixtures/github-release.json")).unwrap();
        assert_eq!(found.version, "0.2.1");
        assert_eq!(
            found.url,
            "https://github.com/lovecage/emo/releases/download/v0.2.1/emo_windows_x64.exe"
        );
        assert_eq!(
            found.sha256,
            "35b8aea7632edd952c134b192c398322b002711548eda26835ab892ff0716064"
        );
        assert_eq!(release(r#"{"tag_name":"v0.2.1","assets":[]}"#), None);
        assert_eq!(release("rate limited"), None);
    }

    #[test]
    fn compares_versions_as_numbers() {
        assert!(newer("0.3.0", "0.2.1"));
        assert!(newer("v0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.2.1", "0.2.1"));
        assert!(!newer("0.2.0", "0.2.1"));
        assert!(!newer("garbage", "0.2.1"));
    }

    #[test]
    fn hashes_with_windows() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn knows_only_its_own_files_beside_the_exe() {
        assert_eq!(update_file("emo.exe", "emo.exe.1234.old"), Some((1234, "old")));
        assert_eq!(update_file("emo.exe", "emo.exe.1234.new"), Some((1234, "new")));
        assert_eq!(
            update_file("emo.exe", "emo.exe.1234.new.1234.part"),
            Some((1234, "new"))
        );
        assert_eq!(update_file("emo.exe", "emo.exe"), None);
        // A browser's partial download in the same Downloads folder stays.
        assert_eq!(update_file("emo.exe", "emo.exe.part"), None);
        assert_eq!(update_file("emo_windows_x64.exe", "other.zip.1234.part"), None);
    }

    #[test]
    fn hands_the_window_over_by_its_arguments() {
        let handoff = Handoff {
            window: 0x1a2b3c,
            rect: [-1910, 40, -1000, 900],
            maximized: true,
        };
        assert_eq!(Handoff::parse(&handoff.args()), Some(handoff));
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(Handoff::parse(&args(&["1", "2", "3", "4", "5"])), None);
        assert_eq!(Handoff::parse(&args(&["1", "2", "3", "4", "5", "x"])), None);
        assert_eq!(Handoff::parse(&args(&["1", "2", "3", "4", "9999999999", "0"])), None);
    }

    #[test]
    fn reads_the_installers_folder() {
        let dir = Path::new(r"C:\Users\someone\AppData\Local\emo");
        assert!(same_folder(r#""C:\Users\someone\AppData\Local\emo""#, dir));
        assert!(same_folder(r"c:\users\someone\appdata\local\emo\", dir));
        assert!(!same_folder(r#""C:\Users\someone\Downloads""#, dir));
        assert!(!same_folder("", dir));
    }
}
