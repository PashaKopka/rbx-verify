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

fn visual_project(extra: &str) -> tempfile::TempDir {
    let dir = project(r#""start""#);
    let path = dir.path().join("rbx-verify.toml");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(
        path,
        format!(
            r#"{config}
[visual.profiles]
phone=[4,2]
desktop=[20,10]
[[visual.checks]]
scenario="start"
checkpoint="shop"
profile="desktop"
required=["buy","balance"]
separate=[["buy","balance"]]
fixture.buy={{rect=[0,0,10,10],visible=true}}
fixture.balance={{rect=[10,0,10,10],visible=true}}
[[visual.checks]]
scenario="start"
checkpoint="shop"
profile="phone"
require_emulator=true
required=["buy","balance","price"]
separate=[["buy","balance"]]
fixture.buy={{rect=[-1,0,4,2],visible=true,clips=[[0,0,2,2]]}}
fixture.balance={{rect=[2,0,2,2],visible=false}}
{extra}
"#
        ),
    )
    .unwrap();
    dir
}

#[test]
fn simulation_is_distinct_from_rendered_coverage() {
    let dir = visual_project("");
    let root = dir.path();
    let live = run(root, &["test", "--visual"], 3);
    assert_eq!(live["media_request"]["screenshots"], true);
    assert_eq!(live["checks"][1]["skip_reason"], "live_execution_disabled");
    assert_eq!(live["checks"][1]["device_rendered"], false);
    let sim = run(root, &["test", "--visual", "--simulate"], 1);
    assert_eq!(sim["evidence"], "simulated");
    assert_eq!(sim["checks"][0]["status"], "passed");
    let issues = sim["checks"][1]["issues"].as_array().unwrap();
    for reason in [
        "missing",
        "clipped",
        "hidden",
        "overlap",
        "outside_viewport",
    ] {
        assert!(issues.iter().any(|i| i["reason"] == reason));
    }
    run(
        root,
        &["test", "--visual", "--simulate", "--viewport", "desktop"],
        0,
    );
    run(root, &["test", "--visual", "--viewport", "unknown"], 2);
    run(root, &["test", "--simulate"], 2);
    run(
        root,
        &[
            "test",
            "--visual",
            "--from-job",
            sim["job_id"].as_str().unwrap(),
        ],
        3,
    );
    assert!(!root.join("runtime").exists());
}

fn png_bytes(pixels: &[u8]) -> Vec<u8> {
    let mut bytes = vec![];
    let mut encoder = png::Encoder::new(&mut bytes, 4, 2);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(pixels)
        .unwrap();
    bytes
}
#[test]
fn replay_requires_matching_host_evidence_and_private_baseline() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    let baseline = png_bytes(&[0; 24]);
    let hash = blake3::hash(&baseline);
    let dir = visual_project(&format!(
        "baseline=\"{hash}\"\nmasks=[[0,0,1,1]]\ntolerance=2"
    ));
    let root = dir.path();
    let mut job = run(root, &["test", "--visual"], 3);
    let id = job["job_id"].as_str().unwrap().to_string();
    let args = ["test", "--visual", "--viewport", "phone", "--from-job", &id];
    let state = root.join("state/rbx-verify");
    let file = state.join(format!("{id}.0.png"));
    let reference = state.join(format!("baseline-{hash}.png"));
    let write = |p: &Path, data: &[u8]| {
        fs::write(p, data).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o600)).unwrap();
    };
    let save = |job: &Value| fs::write(state.join(format!("{id}.json")), job.to_string()).unwrap();
    job["evidence"] = json!("live");
    job["status"] = json!("passed");
    job["artifacts"] = json!([{"kind":"screenshot","scenario":"start","checkpoint":"shop","status":"available","path":file,
    "visual":{"profile":"phone","viewport":[4,2],"stable":true,"backend":"client","controls":{
        "buy":{"visible":true,"rect":[0,0,2,1]},"balance":{"visible":true,"rect":[2,0,2,1]},"price":{"visible":true,"rect":[0,1,2,1]}
    }}}]);
    save(&job);
    write(&file, &baseline);
    assert_eq!(
        run(root, &args, 3)["checks"][0]["skip_reason"],
        "emulator_unavailable"
    );
    job["artifacts"][0]["visual"]["backend"] = json!("emulator");
    save(&job);
    run(root, &args, 3);
    write(&reference, &baseline);
    let mut pixels = [0; 24];
    pixels[0] = 255;
    pixels[3] = 2;
    write(&file, &png_bytes(&pixels));
    let ok = run(root, &args, 0);
    assert_eq!(ok["checks"][0]["device_rendered"], true);
    assert_eq!(ok["evidence"], "rendered_replay");
    pixels[3] = 3;
    write(&file, &png_bytes(&pixels));
    let failed = run(root, &args, 1);
    assert_eq!(failed["checks"][0]["pixels"]["changed"], 1);
    let diff = Path::new(failed["checks"][0]["diff"].as_str().unwrap());
    assert_eq!(diff.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(reference).unwrap(), baseline);
    job["artifacts"][0]["visual"]["viewport"] = json!([2, 4]);
    save(&job);
    run(root, &args, 3);
    fs::write(root.join("src/changed.luau"), "return 1").unwrap();
    run(root, &args, 4);
}
