//! Root-scoped coordination for local Unix recorders.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use rustix::{
    io::Errno,
    process::{test_kill_process, Pid},
};
use serde::{Deserialize, Serialize};

use super::{markers, RECORDER_CEILING_MS};

pub(super) struct InFlight {
    marker: PathBuf,
    stderr: PathBuf,
    notice_scope: String,
    _lock: File,
}

impl InFlight {
    pub fn lock(root: &Path, session: &str) -> Option<Self> {
        let key = markers::digest(&[root.as_os_str().as_encoded_bytes()]);
        let directory = markers::markers_dir()?;
        let base = directory.join(format!("inflight-{}", &key[..32]));
        // Protect the marker and stderr between checking for a recorder and publishing a
        // detachment. Use a bounded set of lock files outside the marker directory so
        // its cleanup never replaces a locked inode.
        let lock = markers::lock_file(&directory.with_file_name("feedback-inflight-locks").join(&key[..3])).ok()?;
        fs::create_dir_all(&directory).ok()?;
        Some(Self {
            marker: base.with_extension("json"),
            stderr: base.with_extension("stderr"),
            notice_scope: markers::root_scope(session, root),
            _lock: lock,
        })
    }

    pub fn still_running(&self) -> bool {
        let marker = match File::open(&self.marker) {
            // JSON escaping can expand the executable path well beyond its native length.
            Ok(file) => serde_json::from_reader(file.take(32 * 1024)).ok(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
            Err(_) => None,
        };
        match marker.as_ref().map_or(Verification::Unverifiable, verify) {
            Verification::Running => return true,
            #[cfg(target_os = "linux")]
            Verification::Signalled => {
                self.notice("ceiling", "feedback recorder exceeded its ceiling; sent it SIGTERM");
                return true;
            }
            Verification::Unverifiable => {
                self.notice(
                    "unverified",
                    "feedback recorder marker could not be verified; removed it",
                );
            }
            Verification::Exited => {}
        }
        self.remove();
        false
    }

    pub fn open_stderr(&self) -> io::Result<File> {
        // Replacing the path also gives the new recorder a fresh file if an unverifiable
        // former recorder still has the old file open.
        Ok(tempfile::NamedTempFile::new_in(self.stderr.parent().expect("cache directory"))?.persist(&self.stderr)?)
    }

    pub fn read_stderr(&self) -> Option<String> {
        super::first_stderr_line(File::open(&self.stderr).ok()?)
    }

    pub fn remove(&self) {
        let _ = fs::remove_file(&self.marker);
        let _ = fs::remove_file(&self.stderr);
    }

    pub fn detach(&self, pid: u32, launched_exe: Option<&Path>, spawned_at: SystemTime) {
        let _ = self.write(pid, launched_exe, spawned_at);
        self.notice("detached", "feedback recorder still running; continuing in background");
    }

    // The marker and deferred records live in the person's private record area. The marker
    // holds process facts only (no capture content). Brit gives the recorder no log of its
    // own: stdout is null, and stderr goes to the cache file removed with the marker.
    fn write(&self, pid: u32, launched_exe: Option<&Path>, spawned_at: SystemTime) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        let observed_exe = proc_exe(pid).ok();
        #[cfg(not(target_os = "linux"))]
        let observed_exe: Option<PathBuf> = None;
        let exe = observed_exe
            .or_else(|| launched_exe.map(Path::to_owned))
            .ok_or_else(|| io::Error::other("recorder executable path unavailable"))?;
        let start = proc_start(pid).ok().flatten().unwrap_or_default();
        let marker = Marker {
            v: 1,
            pid,
            start,
            exe,
            spawned_at: markers::utc_seconds(spawned_at)?,
            ceiling_ms: RECORDER_CEILING_MS,
        };
        let mut temp = tempfile::NamedTempFile::new_in(self.marker.parent().expect("cache directory"))?;
        serde_json::to_writer(&mut temp, &marker)?;
        temp.persist(&self.marker)?;
        Ok(())
    }

    fn notice(&self, kind: &str, message: &str) {
        if markers::claim_notice(&format!("{}.inflight-{kind}", self.notice_scope)) {
            brit_epr::diagnostic::emit(format_args!("brit: {message}"));
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Marker {
    v: u8,
    pid: u32,
    start: u64,
    exe: PathBuf,
    spawned_at: String,
    ceiling_ms: u64,
}

enum Verification {
    Running,
    #[cfg(target_os = "linux")]
    Signalled,
    Exited,
    Unverifiable,
}

fn verify(marker: &Marker) -> Verification {
    let Some(pid) = i32::try_from(marker.pid).ok().and_then(Pid::from_raw) else {
        return Verification::Unverifiable;
    };
    if marker.v != 1 || marker.ceiling_ms != RECORDER_CEILING_MS {
        return Verification::Unverifiable;
    }
    if test_kill_process(pid) == Err(Errno::SRCH) {
        return Verification::Exited;
    }
    let Ok(spawned_at) = chrono::DateTime::parse_from_rfc3339(&marker.spawned_at) else {
        return Verification::Unverifiable;
    };
    let overdue = markers::unix_nanos(SystemTime::now()) - i128::from(spawned_at.timestamp()) * 1_000_000_000
        > i128::from(marker.ceiling_ms) * 2 * 1_000_000;
    #[cfg(target_os = "linux")]
    {
        verify_linux(marker, pid, overdue)
    }
    #[cfg(not(target_os = "linux"))]
    {
        live_without_start(overdue)
    }
}

fn live_without_start(overdue: bool) -> Verification {
    if overdue {
        Verification::Unverifiable
    } else {
        Verification::Running
    }
}

#[cfg(target_os = "linux")]
fn verify_linux(marker: &Marker, pid: Pid, overdue: bool) -> Verification {
    use rustix::process::{pidfd_open, pidfd_send_signal, PidfdFlags, Signal};

    // Bind the signal to this process before comparing its identity so reuse of the
    // numeric PID after verification cannot deliver TERM to a replacement process.
    let pidfd = (overdue && marker.start != 0).then(|| pidfd_open(pid, PidfdFlags::empty()));
    match proc_start(marker.pid) {
        Ok(None) => return Verification::Exited,
        Ok(Some(_)) if marker.start == 0 => return live_without_start(overdue),
        Ok(Some(start)) if start != marker.start => return Verification::Unverifiable,
        Ok(Some(_)) => {}
        Err(_) if test_kill_process(pid) == Err(Errno::SRCH) => return Verification::Exited,
        Err(_) => return live_without_start(overdue),
    }
    if !overdue {
        return Verification::Running;
    }
    if !proc_exe(marker.pid).is_ok_and(|exe| exe == marker.exe) {
        return if test_kill_process(pid) == Err(Errno::SRCH) {
            Verification::Exited
        } else {
            Verification::Unverifiable
        };
    }
    match pidfd {
        Some(Ok(fd)) => match pidfd_send_signal(fd, Signal::TERM) {
            Ok(()) => Verification::Signalled,
            Err(Errno::SRCH) => Verification::Exited,
            // An unavailable signalling facility does not invalidate the identity.
            Err(_) => Verification::Running,
        },
        Some(Err(Errno::SRCH)) => Verification::Exited,
        Some(Err(_)) | None => Verification::Running,
    }
}

#[cfg(target_os = "linux")]
fn proc_exe(pid: u32) -> io::Result<PathBuf> {
    PathBuf::from(format!("/proc/{pid}/exe")).canonicalize()
}

#[cfg(target_os = "linux")]
fn proc_start(pid: u32) -> io::Result<Option<u64>> {
    let stat = fs::read(format!("/proc/{pid}/stat"))?;
    let end = stat.iter().rposition(|&byte| byte == b')').ok_or_else(bad_stat)?;
    let mut fields = stat[end + 1..]
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty());
    if matches!(fields.next(), Some(b"Z" | b"X")) {
        return Ok(None);
    }
    // The state just consumed is field 3. The 19th remaining field is starttime (22).
    let start = fields
        .nth(18)
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse().ok())
        .ok_or_else(bad_stat)?;
    Ok(Some(start))
}

#[cfg(target_os = "linux")]
fn bad_stat() -> io::Error {
    io::Error::other("invalid /proc process stat")
}

#[cfg(not(target_os = "linux"))]
fn proc_start(_pid: u32) -> io::Result<Option<u64>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn live_pid_without_start_defers_until_overdue() -> gix::error::TestResult {
        let mut marker = Marker {
            v: 1,
            pid: std::process::id(),
            start: 0,
            exe: std::env::current_exe()?.canonicalize()?,
            spawned_at: markers::utc_seconds(SystemTime::now())?,
            ceiling_ms: RECORDER_CEILING_MS,
        };
        assert!(
            matches!(verify(&marker), Verification::Running),
            "a live recorder with no start time suppresses another spawn before the cutoff"
        );
        marker.spawned_at = markers::utc_seconds(SystemTime::now() - Duration::from_millis(3 * marker.ceiling_ms))?;
        assert!(
            matches!(verify(&marker), Verification::Unverifiable),
            "an overdue recorder with no start time is cleared without signalling"
        );
        Ok(())
    }
}
