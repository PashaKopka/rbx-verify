use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

fn run(case: &str, expected: &[&str]) -> Value {
    // Only the fake executable is on PATH. Record each call before replying.
    let dir = std::env::temp_dir().join(format!("rbx-probe-{}-{case}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let exe = dir.join("roblox-studio-mcp");
    fs::write(&exe, include_str!("bridge.sh")).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rbx-verify"))
        .current_dir(&dir)
        .env("PATH", &dir)
        .env("XDG_RUNTIME_DIR", &dir)
        .env_remove("QUEUE_TRACE")
        .env("CASE", case)
        .args(["probe", "42"])
        .output()
        .unwrap();
    let calls = fs::read_to_string(dir.join("calls")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    let messages: Vec<Value> = calls
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(messages.len(), 3 + expected.len(), "{case}");
    for (msg, method) in
        messages
            .iter()
            .zip(["initialize", "notifications/initialized", "tools/list"])
    {
        assert_eq!(msg["method"], method);
    }
    for (msg, name) in messages[3..].iter().zip(expected) {
        assert_eq!(msg["method"], "tools/call");
        let args = if *name == "get_studio_state" {
            json!({"studio_id":"a"})
        } else {
            json!({})
        };
        assert_eq!(msg["params"], json!({"name":name,"arguments":args}));
    }
    assert_eq!(
        output.status.code(),
        Some(if case == "disconnect" { 2 } else { 1 })
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["live"], "no-go");
    assert_eq!(report["visual"], "no-go");
    report
}

const LIST: &str = "list_roblox_studios";
const EDIT: &[&str] = &[LIST, "get_studio_state", LIST];

#[test]
fn rejects_before_state_query() {
    for case in ["closed", "ambiguous", "wrong", "unpublished", "play"] {
        let report = run(case, &[LIST]);
        assert_eq!(report["identity"], "inconclusive");
        assert_eq!(report["conditional_stop"], "unsupported");
    }
}
#[test]
fn edit_snapshot_does_not_prove_ownership() {
    let report = run("edit", EDIT);
    assert_eq!(report["identity"], "supported");
    assert_eq!(report["ownership"], "inconclusive");
    assert_eq!(run("future", EDIT)["conditional_stop"], "inconclusive");
}
#[test]
fn rejects_takeover_or_disconnect() {
    for case in ["takeover", "replaced", "state_mismatch"] {
        assert_eq!(run(case, EDIT)["identity"], "inconclusive");
    }
    assert!(run("disconnect", &[LIST, "get_studio_state"])["error"].is_string());
}
