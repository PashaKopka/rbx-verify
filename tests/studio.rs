use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct Queue(TempDir);
impl Queue {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("roblox-studio-mcp");
        fs::write(&exe, include_str!("bridge.sh")).unwrap();
        fs::set_permissions(exe, fs::Permissions::from_mode(0o700)).unwrap();
        Self(root)
    }
    fn spawn(&self, n: usize, case: &str, args: &[&str]) -> Child {
        let root = self.0.path();
        let project = root.join(format!("project-{}", n % 3));
        fs::create_dir_all(&project).unwrap();
        Command::new(env!("CARGO_BIN_EXE_rbx-verify"))
            .current_dir(project)
            .env("PATH", root)
            .env("XDG_RUNTIME_DIR", root)
            .env("CASE", case)
            .env("QUEUE_TRACE", root.join("trace"))
            .env("N", n.to_string())
            .args(["probe", "42"])
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }
    fn tickets(&self) -> usize {
        fs::read_dir(self.0.path().join("rbx-verify"))
            .unwrap()
            .flatten()
            .filter(|f| {
                f.file_name()
                    .to_string_lossy()
                    .starts_with("studio-ticket-")
            })
            .count()
    }
    fn trace(&self) -> String {
        fs::read_to_string(self.0.path().join("trace")).unwrap_or_default()
    }
    fn holder(&self) -> Child {
        let child = self.spawn(0, "hang", &[]);
        until(|| self.trace().contains("start 0"));
        child
    }
}
fn until(f: impl Fn() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn finish(child: Child, code: i32) -> Value {
    let out = child.wait_with_output().unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(code), "{value}");
    assert_eq!(value["exit_code"], code);
    assert_eq!(value["live"], "no-go");
    value
}
fn cancel(child: Child) -> Value {
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    finish(child, 130)
}

#[test]
fn fifo_across_projects() {
    let q = Queue::new();
    let holder = q.holder();
    let mut children = vec![];
    for n in 1..=5 {
        children.push(q.spawn(n, "edit", &[]));
        until(|| q.tickets() == n);
    }
    assert_eq!(q.trace(), "start 0\n");
    assert_eq!(cancel(holder)["acquired"], true);
    for child in children {
        assert_eq!(finish(child, 1)["identity"], "supported");
    }
    assert_eq!(
        q.trace(),
        "start 0\nstart 1\nend 1\nstart 2\nend 2\nstart 3\nend 3\nstart 4\nend 4\nstart 5\nend 5\n"
    );
    assert_eq!(q.tickets(), 0);
}

#[test]
fn cancelled_and_dead_waiters_and_crashed_holder() {
    let q = Queue::new();
    let mut holder = q.holder();
    let waiter = q.spawn(1, "edit", &[]);
    until(|| q.tickets() == 1);
    assert_eq!(cancel(waiter)["acquired"], false);
    assert_eq!(q.tickets(), 0);
    let mut dead = q.spawn(2, "edit", &[]);
    until(|| q.tickets() == 1);
    dead.kill().unwrap();
    dead.wait().unwrap();
    let next = q.spawn(3, "play", &[]);
    until(|| {
        q.tickets() == 1
            && fs::read_dir(q.0.path().join("rbx-verify"))
                .unwrap()
                .flatten()
                .any(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("studio-ticket-")
                        && fs::read_to_string(e.path())
                            .unwrap_or_default()
                            .contains("project-0")
                })
    });
    holder.kill().unwrap();
    holder.wait().unwrap();
    assert_eq!(finish(next, 1)["target"], "busy or unknown mode");
    assert_eq!(q.trace(), "start 0\nstart 3\n");
    assert_eq!(q.tickets(), 0);
}

#[test]
fn studio_stays_in_the_background_only_during_a_run() {
    let q = Queue::new();
    let exe = q.0.path().join("hyprctl");
    fs::write(&exe, "#!/bin/sh\necho \"$4\" >> \"$QUEUE_TRACE\"\n").unwrap();
    fs::set_permissions(exe, fs::Permissions::from_mode(0o700)).unwrap();
    let holder = q.holder();
    let waiter = q.spawn(1, "edit", &[]);
    until(|| q.tickets() == 1);
    cancel(holder);
    finish(waiter, 1);
    let trace = q.trace();
    let lines: Vec<_> = trace.lines().collect();
    let [on, "start 0", off, on_again, "start 1", "end 1", off_again] = lines[..] else {
        panic!("{trace}");
    };
    assert!(on.contains("enabled=true") && on.contains("focus_on_activate=false"));
    assert!(off.contains("enabled=false"));
    assert_eq!((on, off), (on_again, off_again));
}

#[test]
fn bounded_wait_and_inspection() {
    let q = Queue::new();
    let holder = q.holder();
    let timed = q.spawn(1, "edit", &["--wait-secs", "1"]);
    assert_eq!(finish(timed, 5)["acquired"], false);
    assert_eq!(q.tickets(), 0);
    cancel(holder);
    assert_eq!(
        finish(q.spawn(1, "hang", &["--timeout-secs", "1"]), 5)["acquired"],
        true
    );
    assert_eq!(
        finish(q.spawn(2, "takeover", &[]), 1)["target"],
        "changed or unconfirmed state"
    );
}
