//! One FIFO for all projects sharing a user's runtime directory.
//! The lease proves exclusive CLI access only, never ownership of Play.
use serde_json::{Value, json};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const POLL: Duration = Duration::from_millis(25);

pub struct StudioLease {
    // Dropped before the lock, so it never ends the next holder's rule.
    _background: crate::focus::Background,
    _lock: File,
}

struct Ticket {
    path: PathBuf,
    _lock: File,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        // Unlink while still locked. A crash instead leaves a reclaimable file.
        let _ = fs::remove_file(&self.path);
    }
}

fn open(path: &Path, create: bool) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

fn lock(file: &File) -> io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

// Only run under the queue lock. A waiter may cancel concurrently.
fn bounds(dir: &Path) -> io::Result<(Option<u64>, u64)> {
    let mut first = None;
    let mut last = 0;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(n) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("studio-ticket-"))
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        let file = match open(&path, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            other => other?,
        };
        if lock(&file)? {
            if let Err(e) = fs::remove_file(&path)
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e);
            }
        } else {
            first = Some(first.map_or(n, |f: u64| f.min(n)));
            last = last.max(n);
        }
    }
    Ok((first, last))
}

pub fn acquire(
    dir: &Path,
    job: &Value,
    deadline: Instant,
    cancel: &AtomicBool,
) -> io::Result<StudioLease> {
    let gate = open(&dir.join("studio.queue"), true)?;
    let mut owner = open(&dir.join("studio.lock"), true)?;
    let mut waiting: Option<(u64, Ticket)> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        if lock(&gate)? {
            let (first, last) = bounds(dir)?;
            let number = if let Some((number, _)) = &waiting {
                *number
            } else {
                let n = last
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("ticket overflow"))?;
                let path = dir.join(format!("studio-ticket-{n}"));
                let file = File::create_new(&path)?;
                file.try_lock()?;
                let ticket = Ticket { path, _lock: file };
                serde_json::to_writer(&ticket._lock, job)?;
                waiting = Some((n, ticket));
                n
            };
            if first.is_none_or(|head| head == number) && lock(&owner)? {
                // Never replace the lock inode. Metadata is advisory and may
                // describe the previous holder when the lock is free.
                owner.set_len(0)?;
                let mut metadata = job.clone();
                metadata["acquired_ms"] = json!(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                );
                writeln!(owner, "{metadata}")?;
                return Ok(StudioLease {
                    _background: crate::focus::Background::start(),
                    _lock: owner,
                });
            }
            gate.unlock()?;
        }
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
}
