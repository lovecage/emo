//! The helper programs emo fetches the first time someone pastes a link: yt-dlp, and
//! QuickJS-NG's qjs, the JavaScript runtime yt-dlp needs for YouTube. They live in
//! `%LOCALAPPDATA%\app.emo\bin\`.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, RwLock, RwLockReadGuard};
use std::time::{Duration, SystemTime};

use crate::temp::{self, Job};

const YT_DLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-windows-x86_64.exe";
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

/// yt-dlp with emo's settings. Its temp files (PyInstaller's unpack folder, QuickJS's
/// script files) go to `dir`, which emo deletes after the fetch.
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
        // yt-dlp picks the first runtime it finds, in its own order: Deno, Node, QuickJS.
        .args(["--js-runtimes", "node", "--js-runtimes"])
        .arg(format!("quickjs:{}", bin("qjs.exe").display()))
        .arg("--cache-dir")
        .arg(data().join("cache"));
    command
}

/// Downloads whichever helper is missing.
pub fn ensure(job: &Job, status: &mut dyn FnMut(&str, Option<f64>)) -> Result<(), String> {
    if bin("yt-dlp.exe").exists() && bin("qjs.exe").exists() {
        return Ok(());
    }
    let _installing = LOCK.write().unwrap_or_else(|e| e.into_inner());
    fs::create_dir_all(data().join("bin")).map_err(|e| format!("Couldn't make emo's folder: {e}"))?;
    if !bin("yt-dlp.exe").exists() {
        download(job, YT_DLP_URL, &bin("yt-dlp.exe"), &mut |progress| {
            status("Getting yt-dlp, the downloader (only the first time)…", progress)
        })?;
        mark_checked();
    }
    if !bin("qjs.exe").exists() {
        download(job, QJS_URL, &bin("qjs.exe"), &mut |progress| {
            status(
                "Getting QuickJS, which yt-dlp needs for YouTube (only the first time)…",
                progress,
            )
        })?;
    }
    Ok(())
}

/// Downloads `url` with Windows' curl into `to`, through a `.part` file so a broken
/// download never takes the program's place.
fn download(job: &Job, url: &str, to: &Path, progress: &mut dyn FnMut(Option<f64>)) -> Result<(), String> {
    let part = to.with_extension("part");
    progress(Some(0.0));
    let mut child = job
        .spawn(
            Command::new("curl.exe")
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
        .map_err(|e| format!("Couldn't start curl: {e}"))?;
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
            "Couldn't download {url}. Check your internet connection. {reason}"
        ));
    }
    fs::rename(&part, to).map_err(|e| format!("Couldn't save {}: {e}", to.display()))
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
    if bin("yt-dlp.exe").exists() && !checked_within(UPDATE_EVERY) {
        update();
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
    use super::last_percent;

    #[test]
    fn reads_curls_progress_bar() {
        assert_eq!(last_percent("\r######                  12.5%"), Some(12.5));
        assert_eq!(last_percent("\r##########################  100.0%"), Some(100.0));
        assert_eq!(last_percent("\r#=#=#"), None);
    }
}
