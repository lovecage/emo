//! The helper programs emo fetches the first time someone pastes a link: yt-dlp, and
//! Deno, the JavaScript runtime yt-dlp needs for YouTube, when the PC has no Node or Deno
//! of its own. They live in `%LOCALAPPDATA%\app.emo\bin\`.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, RwLock, RwLockReadGuard};
use std::time::{Duration, SystemTime};

use crate::temp::{self, Job};

const YT_DLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const DENO_URL: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip";
/// The oldest Node and Deno yt-dlp supports (its EJS wiki page, read 2026-12-14).
const NODE_MIN: (u32, u32) = (22, 0);
const DENO_MIN: (u32, u32) = (2, 3);
/// How old yt-dlp's last update check may get before startup checks again. YouTube
/// changes break old yt-dlp versions every few weeks.
const UPDATE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// A failed download updates yt-dlp and retries once, unless it was checked this recently.
const RETRY_UPDATE_AFTER: Duration = Duration::from_secs(60 * 60);

static DATA: OnceLock<PathBuf> = OnceLock::new();
/// Fetches hold this for reading while they run yt-dlp; installing or updating it holds
/// it for writing, so yt-dlp.exe is never replaced while it runs.
static LOCK: RwLock<()> = RwLock::new(());

pub fn init(data: PathBuf) {
    let _ = DATA.set(data);
}

fn data() -> &'static Path {
    DATA.get().expect("tools::init runs at startup")
}

fn bin(name: &str) -> PathBuf {
    data().join("bin").join(name)
}

pub fn in_use() -> RwLockReadGuard<'static, ()> {
    LOCK.read().unwrap_or_else(|e| e.into_inner())
}

/// A program in Windows' own System32 folder, so a different curl or tar earlier on the
/// PATH is never picked up.
pub fn system32(name: &str) -> PathBuf {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&windows).join("System32").join(name)
}

/// yt-dlp with emo's settings. Its temp files (PyInstaller's unpack folder, the JavaScript
/// runtime's scripts) go to `dir`, which emo deletes after the fetch.
pub fn yt_dlp(dir: &Path) -> Command {
    let mut command = Command::new(bin("yt-dlp.exe"));
    command
        .current_dir(dir)
        .env("TEMP", dir)
        .env("TMP", dir)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .args(["--ignore-config", "--no-warnings"])
        // yt-dlp uses the first runtime it finds, in its own order: Deno (a Deno on the
        // PATH, or emo's), then Node.
        .args(["--js-runtimes", "node"])
        .arg("--cache-dir")
        .arg(data().join("cache"));
    if bin("deno.exe").exists() {
        command
            .arg("--js-runtimes")
            .arg(format!("deno:{}", bin("deno.exe").display()));
    }
    command
}

/// Downloads whichever helper is missing. Deno is fetched only for links that need
/// YouTube, and only when the PC has no Node or Deno that yt-dlp supports.
pub fn ensure(job: &Job, dir: &Path, youtube: bool, status: &mut dyn FnMut(&str, Option<f64>)) -> Result<(), String> {
    let deno_needed = || youtube && !bin("deno.exe").exists() && !runtime_on_path(job);
    if bin("yt-dlp.exe").exists() && !deno_needed() {
        return Ok(());
    }
    let _installing = LOCK.write().unwrap_or_else(|e| e.into_inner());
    fs::create_dir_all(data().join("bin")).map_err(|e| format!("couldn't make emo's folder: {e}"))?;
    if !bin("yt-dlp.exe").exists() {
        download(job, YT_DLP_URL, &bin("yt-dlp.exe"), &mut |progress| {
            status("getting yt-dlp, the downloader (only the first time)…", progress)
        })?;
        mark_checked();
    }
    if deno_needed() {
        let zip = dir.join("deno.zip");
        download(job, DENO_URL, &zip, &mut |progress| {
            status(
                "getting deno, which yt-dlp needs for youtube (only the first time)…",
                progress,
            )
        })?;
        unzip_deno(job, &zip)?;
    }
    Ok(())
}

static RUNTIME_ON_PATH: OnceLock<bool> = OnceLock::new();

/// Whether the PATH has a Node or Deno new enough for yt-dlp. Checked once per run.
fn runtime_on_path(job: &Job) -> bool {
    *RUNTIME_ON_PATH.get_or_init(|| {
        let version = |program: &str| {
            let child = job
                .spawn(
                    Command::new(program)
                        .arg("--version")
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null()),
                )
                .ok()?;
            let output = child.wait_with_output().ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        let node = version("node").and_then(|text| major_minor(text.trim().trim_start_matches('v')));
        let deno = version("deno").and_then(|text| text.split_whitespace().nth(1).and_then(major_minor));
        node.is_some_and(|v| v >= NODE_MIN) || deno.is_some_and(|v| v >= DENO_MIN)
    })
}

/// "24.18.0" → (24, 18).
fn major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// Unpacks deno.exe with Windows' tar into a side folder first, so a broken unpack never
/// takes deno.exe's place.
fn unzip_deno(job: &Job, zip: &Path) -> Result<(), String> {
    let unpacked = part_of(&bin("deno"));
    let _ = fs::remove_dir_all(&unpacked);
    fs::create_dir_all(&unpacked).map_err(|e| format!("couldn't unpack deno: {e}"))?;
    let ok = job
        .spawn(
            Command::new(system32("tar.exe"))
                .arg("-xf")
                .arg(zip)
                .arg("-C")
                .arg(&unpacked)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .and_then(|mut child| child.wait())
        .is_ok_and(|status| status.success());
    let moved = if ok {
        fs::rename(unpacked.join("deno.exe"), bin("deno.exe")).map_err(|e| format!("couldn't unpack deno: {e}"))
    } else {
        Err("couldn't unpack deno.".into())
    };
    let _ = fs::remove_dir_all(&unpacked);
    moved
}

/// Downloads `url` with Windows' curl into `to`, through a `.part` file so a broken
/// download never takes the program's place.
pub fn download(job: &Job, url: &str, to: &Path, progress: &mut dyn FnMut(Option<f64>)) -> Result<(), String> {
    let part = part_of(to);
    progress(Some(0.0));
    let mut child = job
        .spawn(
            Command::new(system32("curl.exe"))
                .args([
                    "--location",
                    "--fail",
                    "--progress-bar",
                    "--max-time",
                    "900",
                    "--output",
                ])
                .arg(&part)
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped()),
        )
        .map_err(|e| format!("couldn't start curl: {e}"))?;
    // curl redraws its progress bar on stderr: "#####          42.5%".
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let mut chunk = [0u8; 512];
    let mut text = String::new();
    while let Ok(read) = stderr.read(&mut chunk) {
        if read == 0 {
            break;
        }
        text.push_str(&String::from_utf8_lossy(&chunk[..read]));
        if let Some(percent) = last_percent(&text) {
            progress(Some(percent / 100.0));
        }
        if let Some(cut) = text.rfind(['\r', '\n']) {
            text.drain(..cut);
        }
    }
    let ok = child.wait().is_ok_and(|status| status.success());
    if !ok {
        let _ = fs::remove_file(&part);
        let reason = text
            .lines()
            .rev()
            .find(|line| line.starts_with("curl:"))
            .unwrap_or("")
            .trim();
        return Err(format!(
            "couldn't download {url}. check your internet connection. {reason}"
        ));
    }
    fs::rename(&part, to).map_err(|e| format!("couldn't save {}: {e}", to.display()))
}

fn last_percent(text: &str) -> Option<f64> {
    let end = text.rfind('%')?;
    let start = text[..end]
        .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map_or(0, |i| i + 1);
    text[start..end].parse().ok()
}

fn checked_within(age: Duration) -> bool {
    fs::metadata(bin("yt-dlp.checked"))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| SystemTime::now().duration_since(time).ok())
        .is_some_and(|since| since < age)
}

/// Runs `yt-dlp -U`. Returns whether it finished.
fn update() -> bool {
    let _updating = LOCK.write().unwrap_or_else(|e| e.into_inner());
    let (Ok(job), Ok(dir)) = (Job::new(), temp::new_dir()) else {
        return false;
    };
    let ok = job
        .spawn(yt_dlp(&dir).arg("-U").stdout(Stdio::null()).stderr(Stdio::null()))
        .and_then(|mut child| child.wait())
        .is_ok_and(|status| status.success());
    drop(job);
    temp::remove(&dir);
    if ok {
        mark_checked();
    }
    ok
}

/// Sets the stamp's modified time to now. Rewriting an empty file leaves its time
/// unchanged on Windows, so the time is set directly.
fn mark_checked() {
    let stamp = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(bin("yt-dlp.checked"));
    let _ = stamp.and_then(|file| file.set_modified(SystemTime::now()));
}

/// At startup, in the background: updates yt-dlp if it's installed and wasn't checked
/// in the last `UPDATE_EVERY`.
pub fn update_at_startup() {
    sweep_parts();
    if bin("yt-dlp.exe").exists() && !checked_within(UPDATE_EVERY) {
        update();
    }
}

/// `<path>.<pid>.part`: where this process writes a helper before it takes its place. The
/// process id keeps two emo windows fetching at once from writing the same file.
fn part_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.part", std::process::id()));
    path.with_file_name(name)
}

/// Deletes the `.part` files and folders in `bin` whose emo process is gone (a crash in
/// the middle of fetching a helper).
fn sweep_parts() {
    let Ok(entries) = fs::read_dir(data().join("bin")) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".part") else {
            continue;
        };
        let pid = stem.rsplit('.').next().and_then(|pid| pid.parse().ok());
        if !pid.is_some_and(temp::is_running) {
            let _ = fs::remove_dir_all(entry.path()).or_else(|_| fs::remove_file(entry.path()));
        }
    }
}

/// After a failed fetch: whether an update is worth trying before one retry.
pub fn update_due_after_failure() -> bool {
    bin("yt-dlp.exe").exists() && !checked_within(RETRY_UPDATE_AFTER)
}

pub fn update_now() -> bool {
    update()
}

#[cfg(test)]
mod tests {
    use super::{last_percent, major_minor, part_of, system32, DENO_MIN, NODE_MIN};

    #[test]
    fn names_part_files_per_process() {
        let part = part_of(std::path::Path::new("C:\\bin\\yt-dlp.exe"));
        assert_eq!(
            part.to_str().unwrap(),
            format!("C:\\bin\\yt-dlp.exe.{}.part", std::process::id())
        );
    }

    #[test]
    fn reads_runtime_versions() {
        assert_eq!(major_minor("24.18.0"), Some((24, 18)));
        assert_eq!(major_minor("2.9.9"), Some((2, 9)));
        assert_eq!(major_minor("garbage"), None);
        assert!((24, 18) >= NODE_MIN && (18, 20) < NODE_MIN);
        assert!((2, 9) >= DENO_MIN && (2, 2) < DENO_MIN && (1, 46) < DENO_MIN);
    }

    #[test]
    fn finds_windows_own_programs() {
        assert!(system32("curl.exe").exists());
        assert!(system32("tar.exe").exists());
    }

    #[test]
    fn reads_curls_progress_bar() {
        assert_eq!(last_percent("\r######                  12.5%"), Some(12.5));
        assert_eq!(last_percent("\r##########################  100.0%"), Some(100.0));
        assert_eq!(last_percent("\r#=#=#"), None);
    }
}
