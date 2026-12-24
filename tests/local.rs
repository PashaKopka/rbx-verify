use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};
use tempfile::TempDir;

fn project(script: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("rbx-verify.toml"),
        format!(
            r#"inputs=["src"]
[checks.sample]
command=["/bin/sh","-c",'''{script}''']
"#
        ),
    )
    .unwrap();
    dir
}
fn cli(p: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rbx-verify"));
    cmd.current_dir(p)
        .env("XDG_RUNTIME_DIR", p.join("runtime"))
        .env("XDG_STATE_HOME", p.join("state"))
        .arg("--json")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}
fn report(out: Output, code: i32) -> Value {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn results_and_storage() {
    let dir = project("echo 'src/a.luau(33,2): error' >&2; head -c 70000 /dev/zero; exit 7");
    let p = dir.path();
    let r = report(cli(p).output().unwrap(), 1);
    assert_eq!(r["checks"][0]["diagnostics"][0]["line"], 33);
    assert_eq!(r["checks"][0]["stdout"]["truncated"], true);
    assert_eq!(report(cli(p).arg("status").output().unwrap(), 0), r);
    fs::write(
        p.join("rbx-verify.toml"),
        "inputs=['src']\n[checks.a]\ncommand=['no-such-tool-rbx-123']",
    )
    .unwrap();
    let missing = report(cli(p).arg("check").output().unwrap(), 2);
    assert_eq!(missing["checks"][0]["status"], "missing_tool");
    assert_eq!(
        report(
            cli(p)
                .args(["logs", r["job_id"].as_str().unwrap()])
                .output()
                .unwrap(),
            0
        ),
        r
    );
}
#[test]
fn fingerprints() {
    let dir = project("true");
    let p = dir.path();
    let hash = || report(cli(p).output().unwrap(), 0)["fingerprint"].clone();
    let a = hash();
    fs::write(p.join("src/untracked"), "1").unwrap();
    report(cli(p).arg("status").output().unwrap(), 4);
    let b = hash();
    assert_ne!(a, b);
    fs::write(p.join("src/untracked"), "2").unwrap();
    assert_ne!(b, hash());
    let dir = project("echo x > src/transient; rm src/transient");
    assert_eq!(report(cli(dir.path()).output().unwrap(), 4)["stale"], true);
}
#[test]
fn two_shared_slots() {
    let dir = project("echo + >> events; sleep .2; echo - >> events");
    let p = dir.path();
    let jobs: Vec<_> = (0..5).map(|_| cli(p).spawn().unwrap()).collect();
    for job in jobs {
        report(job.wait_with_output().unwrap(), 0);
    }
    let mut active = 0;
    let mut peak = 0;
    for line in fs::read_to_string(p.join("events")).unwrap().lines() {
        active += if line == "+" { 1 } else { -1 };
        peak = peak.max(active);
    }
    assert_eq!((peak, active), (2, 0));
}
#[test]
fn cleanup() {
    for cancel in [true, false] {
        let dir = project("sleep 30 & echo $! > pid; wait");
        let p = dir.path();
        let file = p.join("rbx-verify.toml");
        fs::write(
            &file,
            format!("timeout_secs=1\n{}", fs::read_to_string(&file).unwrap()),
        )
        .unwrap();
        let job = cli(p).spawn().unwrap();
        if cancel {
            for _ in 0..100 {
                if p.join("pid").exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            unsafe {
                libc::kill(job.id() as i32, libc::SIGINT);
            }
        }
        report(
            job.wait_with_output().unwrap(),
            if cancel { 130 } else { 5 },
        );
        let pid = fs::read_to_string(p.join("pid")).unwrap();
        assert!(!Path::new("/proc").join(pid.trim()).exists());
        fs::File::open(p.join("runtime/rbx-verify/slot-0"))
            .unwrap()
            .try_lock()
            .unwrap();
    }
}
#[test]
fn init_maps_service_folders_and_doctor_lists_what_is_left() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    for folder in ["src/ReplicatedStorage", "src/StarterPlayerScripts", "tests"] {
        fs::create_dir_all(p.join(folder)).unwrap();
    }
    report(cli(p).args(["init", "--place", "42"]).output().unwrap(), 0);
    let config = fs::read_to_string(p.join("rbx-verify.toml")).unwrap();
    for line in [
        "inputs = [\"src\", \"tests\"]",
        "command = [\"luau-analyze\", \"src\"]",
        "place_id = 42",
        "\"ReplicatedStorage\" = \"src/ReplicatedStorage\"",
        "\"StarterPlayer/StarterPlayerScripts\" = \"src/StarterPlayerScripts\"",
        "# isolated_startup = true",
    ] {
        assert!(config.lines().any(|l| l == line), "{line} in {config}");
    }
    let state = |r: &Value, name: &str| {
        let items = r["project"].as_array().unwrap();
        let item = items.iter().find(|i| i["name"] == name).unwrap();
        item["status"].as_str().unwrap().to_owned()
    };
    let r = report(cli(p).arg("doctor").output().unwrap(), 2);
    assert_eq!(state(&r, "[studio]"), "ok");
    assert_eq!(state(&r, "[live]"), "missing");

    let live = "[live]\nscenarios = [\"startup\"]\nisolated_startup = true\n";
    fs::write(p.join("rbx-verify.toml"), config + live).unwrap();
    let r = report(cli(p).arg("doctor").output().unwrap(), 2);
    assert_eq!(state(&r, "verification/startup.luau"), "missing");
    // The promise alone is not enough without code that keeps it.
    assert_eq!(state(&r, "saved data is protected"), "missing");
    let script = "script:SetAttribute(\"RbxVerifyIsolated\", id)";
    fs::write(p.join("src/ReplicatedStorage/Start.luau"), script).unwrap();
    fs::create_dir(p.join("verification")).unwrap();
    fs::write(p.join("verification/startup.luau"), "return {}").unwrap();
    // The exit code now depends on the tools of this computer.
    let out = cli(p).arg("doctor").output().unwrap();
    let r = report(out.clone(), out.status.code().unwrap());
    assert_eq!(state(&r, "saved data is protected"), "ok");
    assert_eq!(state(&r, "instructions for agents"), "optional");
}
#[test]
fn init_preserves_config() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    report(cli(p).arg("init").output().unwrap(), 0);
    let path = p.join("rbx-verify.toml");
    fs::write(&path, "keep").unwrap();
    assert!(!cli(p).arg("init").output().unwrap().status.success());
    assert_eq!(fs::read_to_string(path).unwrap(), "keep");
}
