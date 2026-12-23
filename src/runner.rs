use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// One flag per process, so a signal between local checks and Studio is kept.
pub fn setup() -> Result<Arc<AtomicBool>> {
    static CANCEL: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    if let Some(flag) = CANCEL.get() {
        return Ok(flag.clone());
    }
    let flag = Arc::new(AtomicBool::new(false));
    for signal in [libc::SIGINT, libc::SIGTERM] {
        signal_hook::flag::register(signal, flag.clone())?;
    }
    // Adopt orphaned grandchildren so killed pipelines don't leave zombies.
    ensure!(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } == 0,
        "cannot enable child reaping"
    );
    Ok(CANCEL.get_or_init(|| flag).clone())
}
fn capture(mut pipe: impl Read) -> io::Result<Value> {
    let mut bytes = Vec::new();
    pipe.by_ref().take(65536).read_to_end(&mut bytes)?;
    let truncated = io::copy(&mut pipe, &mut io::sink())? > 0;
    Ok(json!({"text":String::from_utf8_lossy(&bytes),"truncated":truncated}))
}
fn slot(dir: &Path, cancel: &AtomicBool) -> Result<Option<File>> {
    while !cancel.load(Ordering::Relaxed) {
        for i in 0..2 {
            let file = File::options()
                .create(true)
                .append(true)
                .open(dir.join(format!("slot-{i}")))?;
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(std::fs::TryLockError::WouldBlock) => (),
                Err(e) => return Err(e.into()),
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(None)
}
pub fn run(dir: &Path, cmd: &[String], timeout: u64, cancel: &AtomicBool) -> Result<(u8, Value)> {
    let Some(_slot) = slot(dir, cancel)? else {
        return Ok((130, json!({})));
    };
    let mut child = Command::new(&cmd[0])
        .args(&cmd[1..])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let group = -(child.id() as i32);
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let stdout = thread::spawn(move || capture(out));
    let stderr = thread::spawn(move || capture(err));
    let start = Instant::now();
    let result = loop {
        if cancel.load(Ordering::Relaxed) {
            break Ok(130);
        }
        match child.try_wait() {
            Ok(Some(s)) => break Ok(u8::from(!s.success())),
            Err(e) => break Err(e),
            _ => (),
        }
        if start.elapsed().as_secs() >= timeout {
            break Ok(5);
        }
        thread::sleep(Duration::from_millis(10));
    };
    // Sweep background children even when the group leader exited normally.
    unsafe {
        libc::kill(group, libc::SIGKILL);
    }
    let status = child.wait()?;
    loop {
        if unsafe { libc::waitpid(group, std::ptr::null_mut(), 0) } < 0
            && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
        {
            break;
        }
    }
    Ok((
        result?,
        json!({"exit":status.code(),"stdout":stdout.join().unwrap()?,"stderr":stderr.join().unwrap()?}),
    ))
}
