//! Where downloads live while emo reads them, and the job objects that tie helper
//! programs (yt-dlp, curl) to emo so none of them outlives it.
//!
//! Each fetch gets `%TEMP%\emo\<emo's pid>\<n>\`, deleted as soon as the file has been
//! read. A folder whose emo process is gone (a crash, a power cut) is deleted by the
//! next emo's startup sweep.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use std::{fs, mem, ptr, thread};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, HANDLE, STILL_ACTIVE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, CREATE_NO_WINDOW, PROCESS_QUERY_LIMITED_INFORMATION,
};

pub fn root() -> PathBuf {
    std::env::temp_dir().join("emo")
}

fn own() -> PathBuf {
    root().join(std::process::id().to_string())
}

static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

/// A new empty folder for one fetch. Delete it with `remove`.
pub fn new_dir() -> io::Result<PathBuf> {
    let dir = own().join(NEXT_DIR.fetch_add(1, Ordering::Relaxed).to_string());
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Deletes a folder, retrying while a file in it is still held (a helper that was just
/// killed, an antivirus scan). Whatever stays is deleted by a later sweep.
pub fn remove(dir: &Path) {
    for _ in 0..10 {
        match fs::remove_dir_all(dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => thread::sleep(Duration::from_millis(200)),
            _ => return,
        }
    }
}

/// Deletes this emo's folder at exit, and `%TEMP%\emo` itself when nothing else is in it.
pub fn remove_own() {
    remove(&own());
    let _ = fs::remove_dir(root());
}

/// Deletes the folders of emo processes that are no longer running.
pub fn sweep() {
    sweep_in(&root());
}

fn sweep_in(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let me = std::process::id();
    for entry in entries.flatten() {
        let pid = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok());
        let owner_running = pid.is_some_and(|pid| pid == me || is_running(pid));
        if !owner_running {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let _ = fs::remove_dir(root);
}

pub fn is_running(pid: u32) -> bool {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            // Access denied means the process exists; anything else means it's gone.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        ok && code == STILL_ACTIVE as u32
    }
}

/// Every job that is still open, so `kill_all` can end them at exit.
static LIVE_JOBS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// A Windows job object with kill-on-close: every process started through `spawn`, and
/// every process those start, is killed when the job is killed or dropped, or when emo
/// ends in any way, a crash included.
pub struct Job(usize);

impl Job {
    pub fn new() -> io::Result<Job> {
        unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                mem::size_of_val(&info) as u32,
            );
            if set == 0 {
                let error = io::Error::last_os_error();
                CloseHandle(job);
                return Err(error);
            }
            LIVE_JOBS.lock().unwrap().push(job as usize);
            Ok(Job(job as usize))
        }
    }

    /// Starts a program without a console window and puts it in this job. The program
    /// joins the job a moment after it starts; yt-dlp and curl start no child of their
    /// own that early.
    pub fn spawn(&self, command: &mut Command) -> io::Result<Child> {
        let mut child = command.creation_flags(CREATE_NO_WINDOW).spawn()?;
        let assigned = unsafe { AssignProcessToJobObject(self.0 as HANDLE, child.as_raw_handle() as HANDLE) };
        if assigned == 0 {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(child)
    }

    pub fn kill(&self) {
        unsafe { TerminateJobObject(self.0 as HANDLE, 1) };
    }

    /// Kills the processes of every open job. Called at exit, before emo deletes its folder.
    pub fn kill_all() {
        for &job in LIVE_JOBS.lock().unwrap().iter() {
            unsafe { TerminateJobObject(job as HANDLE, 1) };
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        LIVE_JOBS.lock().unwrap().retain(|&job| job != self.0);
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("emo-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sweep_keeps_running_owners_and_deletes_the_rest() {
        let root = scratch("sweep");
        let mine = root.join(std::process::id().to_string());
        let dead = root.join("4294967290");
        let stray = root.join("not-a-pid");
        for dir in [&mine, &dead, &stray] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("audio.webm"), b"x").unwrap();
        }
        sweep_in(&root);
        assert!(mine.exists());
        assert!(!dead.exists());
        assert!(!stray.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn killing_a_job_frees_files_held_by_its_grandchildren() {
        let dir = scratch("job");
        let job = Job::new().unwrap();
        // cmd starts ping as its own child, which holds out.txt open for about 30 s.
        let mut child = job
            .spawn(
                Command::new("cmd")
                    .args(["/c", "ping -n 30 127.0.0.1 > out.txt"])
                    .current_dir(&dir),
            )
            .unwrap();
        thread::sleep(Duration::from_millis(500));
        assert!(
            fs::remove_dir_all(&dir).is_err(),
            "out.txt should be held while ping runs"
        );
        let start = Instant::now();
        job.kill();
        child.wait().unwrap();
        remove(&dir);
        assert!(!dir.exists());
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn dropping_a_job_kills_its_processes() {
        let job = Job::new().unwrap();
        let mut child = job.spawn(Command::new("ping").args(["-n", "30", "127.0.0.1"])).unwrap();
        let pid = child.id();
        drop(job);
        child.wait().unwrap();
        assert!(!is_running(pid));
    }
}
