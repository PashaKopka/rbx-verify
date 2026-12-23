use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str], code: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_rbx-verify"))
        .current_dir(root)
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_RUNTIME_DIR", root.join("runtime"))
        .env("PATH", root)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn project(names: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("verification")).unwrap();
    fs::write(
        root.join("rbx-verify.toml"),
        format!(
            r#"
inputs = ["src"]
[studio]
place_id = 42
[studio.mappings]
ReplicatedStorage = "src"
[live]
scenarios = [{names}]
"#
        ),
    )
    .unwrap();
    for name in ["start", "end"] {
        fs::write(
            root.join(format!("verification/{name}.luau")),
            "error('private source')",
        )
        .unwrap();
    }
    dir
}

#[test]
fn ordered_required_scenarios_are_blocked_without_studio() {
    let dir = project(r#""start","end""#);
    let root = dir.path();
    let report = run(root, &["test"], 3);
    assert_eq!(report["checks"][0]["name"], "start");
    assert_eq!(report["checks"][1]["name"], "end");
    assert_eq!(report["status"], "blocked");
    assert_eq!(report["evidence"], "none");
    assert_eq!(report["acquired"], false);
    assert!(!report.to_string().contains("private source"));
    assert!(!root.join("runtime").exists());
    let single = run(root, &["test", "end"], 3);
    assert_eq!(single["checks"].as_array().unwrap().len(), 1);
    assert_eq!(
        single["rerun"],
        serde_json::json!(["rbx-verify", "test", "end"])
    );
    fs::write(root.join("verification/end.luau"), "return {}").unwrap();
    assert_eq!(run(root, &["status"], 4)["status"], "stale");
    assert_ne!(
        run(root, &["test", "end"], 3)["checks"][0]["bundle_hash"],
        single["checks"][0]["bundle_hash"]
    );
}

#[test]
fn reject_invalid_scenarios() {
    for names in [r#""../start""#, r#""start","start""#, r#""missing""#, ""] {
        run(project(names).path(), &["test"], 2);
    }
    run(project(r#""start""#).path(), &["test", "unknown"], 2);
}

#[test]
fn media_is_opt_in_and_does_not_bypass_the_live_gate() {
    let dir = project(r#""start""#);
    let root = dir.path();
    assert!(run(root, &["test"], 3).get("media_request").is_none());
    for flag in ["--screenshots", "--video"] {
        let job = run(root, &["test", "start", flag], 3);
        assert_eq!(job["media_request"]["video"], flag == "--video");
        assert_eq!(job["media_request"]["screenshots"], true);
        assert_eq!(job["rerun"][3], flag);
        assert_eq!(job["artifacts"], serde_json::json!([]));
        assert_eq!(job["acquired"], false);
        let lookup = run(
            root,
            &["screenshot", job["job_id"].as_str().unwrap(), "after"],
            3,
        );
        assert_eq!(lookup["reason"], "live_execution_disabled");
    }
    assert!(!root.join("runtime").exists());
}

#[test]
fn retained_evidence_is_private_scoped_and_expires() {
    use serde_json::json;
    use std::{
        os::unix::fs::{OpenOptionsExt, symlink},
        time::SystemTime,
    };
    let dir = project(r#""start""#);
    let root = dir.path();
    let mut job = run(root, &["test"], 3);
    let id = job["job_id"].as_str().unwrap().to_owned();
    let state = root.join("state/rbx-verify");
    let frame = state.join(format!("{id}.0.png"));
    let clip = state.join(format!("{id}.1.mp4"));
    let active = state.join("1-2.0.png");
    let unlisted = state.join(format!("{id}.2.png"));
    for path in [&frame, &clip, &active, &unlisted] {
        let file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        file.set_len(100).unwrap();
    }
    job["artifacts"] = json!([
        {"kind":"screenshot","scenario":"start","checkpoint":"after","status":"available","path":frame,
         "caption":"Purchase","assertions":[{"name":"balance","expected":10,"actual":9,"passed":false}]},
        {"kind":"video","scenario":"start","checkpoint":"after","status":"available","path":clip}
    ]);
    fs::write(state.join(format!("{id}.json")), job.to_string()).unwrap();
    let args = ["screenshot", &id, "after"];
    let result = run(root, &args, 0);
    assert_eq!(result["path"], json!(frame));
    assert!(
        result["caption"]
            .as_str()
            .unwrap()
            .contains("FAIL balance — expected 10, observed 9")
    );
    assert!(result["markdown"].as_str().unwrap().contains(".png"));
    assert_eq!(
        run(root, &["screenshot", &id, "after", "--video"], 0)["path"],
        json!(clip)
    );
    run(
        root,
        &["screenshot", &id, "after", "--scenario", "other"],
        3,
    );
    fs::remove_file(&clip).unwrap();
    symlink(&frame, &clip).unwrap();
    run(root, &["screenshot", &id, "after", "--video"], 3);
    for path in [&frame, &active, &unlisted] {
        fs::File::open(path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
    }
    run(root, &args, 3);
    run(root, &["test", "--screenshots"], 3);
    assert!(!frame.exists() && active.exists() && unlisted.exists() && clip.is_symlink());
    assert_eq!(run(root, &args, 3)["reason"], "missing_or_expired");
}
