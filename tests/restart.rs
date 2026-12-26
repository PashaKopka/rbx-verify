//! Closing a broken Studio. A sleeping process with an open log stands in for it.
use serde_json::Value;
use std::{
    fs::{self, File},
    os::unix::fs::symlink,
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime},
};

struct Studio {
    dir: tempfile::TempDir,
    process: Child,
}

impl Drop for Studio {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Studio {
    fn new(opened: &str, silence: u64) -> Self {
        Self::log(
            &format!("open place (identifier = {opened}) [start]\n"),
            silence,
        )
    }

    /// `silence` is the time since the last line of its log, in seconds.
    fn log(text: &str, silence: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(
            root.join("rbx-verify.toml"),
            "inputs = [\"src\"]\n[studio]\nplace_id = 42\n[studio.mappings]\nReplicatedStorage = \"src\"\n",
        )
        .unwrap();
        for (tool, script) in [
            ("roblox-studio-mcp", "play.py"),
            ("pgrep", "studio.sh"),
            ("flatpak", "studio.sh"),
        ] {
            let script = format!("{}/tests/{script}", env!("CARGO_MANIFEST_DIR"));
            symlink(script, root.join(tool)).unwrap();
        }
        let path = root.join("0.1_Studio_AAAAA_last.log");
        fs::write(&path, text).unwrap();
        let log = File::options().append(true).open(&path).unwrap();
        log.set_modified(SystemTime::now() - Duration::from_secs(silence))
            .unwrap();
        let process = Command::new("sleep")
            .arg("300")
            .stdout(Stdio::from(log))
            .spawn()
            .unwrap();
        fs::write(root.join("real"), process.id().to_string()).unwrap();
        fs::write(root.join("pids"), format!("{}\n", process.id())).unwrap();
        Self { dir, process }
    }

    /// The report, whether the process was closed and how many were started.
    fn restart(&mut self, case: &str, args: &[&str], code: i32) -> (Value, bool, usize) {
        let root = self.dir.path();
        let output = Command::new(env!("CARGO_BIN_EXE_rbx-verify"))
            .current_dir(root)
            .env("CASE", case)
            .env("PATH", format!("{}:/usr/bin", root.display()))
            .env("XDG_RUNTIME_DIR", root.join("runtime"))
            .env("XDG_STATE_HOME", root.join("state"))
            .args(["restart", "--json"])
            .args(args)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        assert_eq!(output.status.code(), Some(code), "{case}: {report}");
        let launches = fs::read_to_string(root.join("launches")).unwrap_or_default();
        let closed = self.process.try_wait().unwrap().is_some();
        assert_eq!(report["closed"].is_array(), closed, "{report}");
        (report, closed, launches.lines().count())
    }
}

#[test]
fn a_frozen_studio_is_replaced() {
    let (report, closed, launches) = Studio::new("42", 600).restart("frozen", &[], 0);
    assert!(closed);
    assert_eq!(
        (report["studio_opened"].as_str(), launches),
        (Some("studio"), 1)
    );
}

#[test]
fn a_studio_that_still_logs_needs_force() {
    let (report, closed, launches) = Studio::new("42", 0).restart("frozen", &[], 3);
    assert_eq!((closed, launches), (false, 0));
    assert!(report["error"].as_str().unwrap().contains("--force"));
}

#[test]
fn force_replaces_a_studio_that_still_logs() {
    let (_, closed, launches) = Studio::new("42", 0).restart("frozen", &["--force"], 0);
    assert_eq!((closed, launches), (true, 1));
}

#[test]
fn a_studio_that_answers_needs_force() {
    // An old log does not matter while Studio answers.
    let mut studio = Studio::new("42", 600);
    let (report, closed, launches) = studio.restart("ok", &[], 3);
    assert_eq!((closed, launches), (false, 0));
    assert!(report["error"].as_str().unwrap().contains("--force"));
    let (_, closed, launches) = studio.restart("ok", &["--force"], 0);
    assert_eq!((closed, launches), (true, 1));
}

#[test]
fn a_running_playtest_is_never_closed() {
    let (report, closed, launches) = Studio::new("42", 600).restart("manual", &["--force"], 3);
    assert_eq!((closed, launches), (false, 0));
    assert!(report["error"].as_str().unwrap().contains("playtest"));
}

#[test]
fn a_frozen_start_page_is_replaced() {
    let page = "login [end][success]\n";
    let (_, closed, launches) = Studio::log(page, 600).restart("frozen", &["--force"], 0);
    assert_eq!((closed, launches), (true, 1));
}

#[test]
fn a_window_with_unknown_work_is_never_closed() {
    let file = "login [end][success]\nopen place (identifier = Z:/mine.rbxl) [start]\n";
    let (_, closed, _) = Studio::log(file, 600).restart("other_place", &["--force"], 0);
    assert!(!closed);
}

#[test]
fn another_project_is_never_closed() {
    let (_, closed, launches) = Studio::new("7", 600).restart("other_place", &["--force"], 0);
    assert_eq!((closed, launches), (false, 1));
}
