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
