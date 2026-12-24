//! The whole agent workflow against the fake Studio from the Play tests.
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

const LAYOUT: &str = r#"{"viewport":[4,4],"stable":true,"controls":{
    "Shop/Buy":{"rect":[0,0,2,2],"visible":true,"clips":[]},
    "Shop/Balance":{"rect":[2,0,2,2],"visible":true,"clips":[[0,0,4,4]]}}}"#;

fn project(check: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["src", "verification", "runtime"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    fs::write(root.join("src/Shared.luau"), "return {}").unwrap();
    fs::write(root.join("verification/shop.luau"), "return {}").unwrap();
    fs::write(
        root.join("rbx-verify.toml"),
        format!(
            r#"
inputs = ["src"]
[checks.unit]
command = {check}
[studio]
place_id = 42
[studio.mappings]
ReplicatedStorage = "src"
[live]
isolated_startup = true
settle_secs = 0
timeout_secs = 20
scenarios = ["shop"]
[visual.profiles]
window = [4, 4]
phone = [2, 4]
[[visual.checks]]
scenario = "shop"
checkpoint = "after"
profile = "window"
required = ["Shop/Buy", "Shop/Balance"]
separate = [["Shop/Buy", "Shop/Balance"]]
[[visual.checks]]
scenario = "shop"
checkpoint = "after"
profile = "phone"
require_emulator = true
required = ["Shop/Buy"]
"#
        ),
    )
    .unwrap();
    // A freshly written copy can be busy while a parallel test forks.
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/play.py"),
        root.join("roblox-studio-mcp"),
    )
    .unwrap();
    for tool in ["pgrep", "flatpak"] {
        std::os::unix::fs::symlink(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/studio.sh"),
            root.join(tool),
        )
        .unwrap();
    }
    dir
}

fn spawn(root: &Path, runtime: &Path, case: &str, layout: &str, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_rbx-verify"))
        .current_dir(root)
        .env("CASE", case)
        .env("LAYOUT", layout)
        .env("PATH", format!("{}:/usr/bin", root.display()))
        .env("XDG_RUNTIME_DIR", runtime)
        .env("XDG_STATE_HOME", root.join("state"))
        .arg("--json")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}
fn parse(output: Output, code: i32) -> Value {
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(code), "{report}");
    report
}
fn run(root: &Path, case: &str, layout: &str, args: &[&str], code: i32) -> Value {
    let child = spawn(root, &root.join("runtime"), case, layout, args);
    parse(child.wait_with_output().unwrap(), code)
}
fn calls(root: &Path) -> String {
    fs::read_to_string(root.join("calls")).unwrap_or_default()
}
fn ops(root: &Path, op: &str) -> usize {
    calls(root).matches(&format!(r#"\"op\":\"{op}\""#)).count()
}
fn wait(what: impl Fn() -> bool) {
    let start = Instant::now();
    while !what() {
        assert!(start.elapsed() < Duration::from_secs(15), "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}
const FULL: [&str; 5] = [
    "verify",
    "--screenshots",
    "--visual",
    "--viewport",
    "window",
];

#[test]
fn one_command_returns_a_verdict_with_attributable_evidence() {
    let dir = project(r#"["true"]"#);
    let root = dir.path();
    let job = run(root, "shot", LAYOUT, &FULL, 0);
    assert_eq!(job["local"]["checks"][0]["status"], "passed");
    let check = &job["checks"][0];
    assert_eq!(check["sources"], "matched");
    assert_eq!(check["cleanup"], "ended");
    assert_eq!(job["checks"][1]["status"], "passed");
    assert_eq!(job["checks"][1]["evidence"], "rendered");
    assert_eq!(job["checks"][1]["device_rendered"], false);
    assert_eq!(job["evidence"], "studio_play");
    assert_eq!(job["warnings"], json!([]));
    assert!(calls(root).contains(r#"\"selectors\":[\"Shop/Balance\",\"Shop/Buy\"]"#));
    let text = job["markdown"].as_str().unwrap();
    let shot = job["artifacts"][0]["path"].as_str().unwrap();
    for part in [
        "**PASSED**",
        "PASS `coins`: expected `10`, observed `10`",
        "playtest ended",
        &format!("](<{shot}>)"),
        job["job_id"].as_str().unwrap(),
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // The retained job replays without Studio.
    let before = calls(root);
    let id = job["job_id"].as_str().unwrap();
    let args = ["test", "--visual", "--viewport", "window", "--from-job", id];
    assert_eq!(
        run(root, "shot", "", &args, 0)["evidence"],
        "rendered_replay"
    );
    assert_eq!(calls(root), before);
    // An old verdict is not repeated for newer files.
    run(root, "shot", LAYOUT, &FULL, 0);
    fs::write(root.join("src/Shared.luau"), "return 1").unwrap();
    assert!(
        run(root, "shot", "", &["status"], 4)
            .get("markdown")
            .is_none()
    );
}

#[test]
fn failed_local_checks_never_reach_studio() {
    for (command, code) in [
        (r#"["false"]"#, 1),
        (r#"["absent-tool"]"#, 2),
        (r#"["sh", "-c", "echo 'return 2' > src/Shared.luau"]"#, 4),
    ] {
        let dir = project(command);
        let job = run(dir.path(), "shot", LAYOUT, &FULL, code);
        assert!(calls(dir.path()).is_empty());
        assert_eq!(job["acquired"], false);
        assert_eq!(job["checks"][0]["status"], "blocked");
        assert_eq!(job["checks"][1]["status"], "blocked");
    }
    let dir = project(r#"["true"]"#);
    let config = dir.path().join("rbx-verify.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        text.replace("[checks.unit]\ncommand = [\"true\"]\n", ""),
    )
    .unwrap();
    run(dir.path(), "shot", LAYOUT, &["verify"], 2);
    assert!(calls(dir.path()).is_empty());
}

#[test]
fn cancelling_local_checks_never_reaches_studio() {
    let dir = project(r#"["sh", "-c", "touch started; sleep 30"]"#);
    let root = dir.path();
    let child = spawn(root, &root.join("runtime"), "shot", LAYOUT, &FULL);
    wait(|| root.join("started").exists());
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    parse(child.wait_with_output().unwrap(), 130);
    assert!(calls(root).is_empty());
}

#[test]
fn agents_share_studio_in_order_with_their_own_evidence() {
    let shared = tempfile::tempdir().unwrap();
    let dirs: Vec<_> = (0..3).map(|_| project(r#"["true"]"#)).collect();
    let jobs: Vec<_> = dirs
        .iter()
        .map(|d| spawn(d.path(), shared.path(), "shared", LAYOUT, &FULL))
        .collect();
    let mut ids = std::collections::HashSet::new();
    let mut queued = 0;
    for (dir, job) in dirs.iter().zip(jobs) {
        // The fake Studio refuses to open a second playtest.
        let report = parse(job.wait_with_output().unwrap(), 0);
        assert_eq!(report["project"], json!(dir.path()));
        let path = report["artifacts"][0]["path"].as_str().unwrap();
        assert!(Path::new(path).starts_with(dir.path().join("state")));
        queued += u32::from(report["queue_ms"].as_u64().unwrap() >= 200);
        assert!(ids.insert(report["job_id"].as_str().unwrap().to_owned()));
    }
    assert!(queued >= 2);
}

#[test]
fn an_edit_during_play_stops_the_scenario_and_cleans_up() {
    let dir = project(r#"["true"]"#);
    let root = dir.path();
    let child = spawn(root, &root.join("runtime"), "hang", "", &["verify"]);
    wait(|| ops(root, "poll") > 0);
    // Even a reverted edit means the run no longer describes one version.
    let file = root.join("src/Shared.luau");
    fs::write(&file, "return 1").unwrap();
    fs::write(&file, "return {}").unwrap();
    let job = parse(child.wait_with_output().unwrap(), 4);
    assert_eq!(job["stale"], true);
    assert_eq!(job["checks"][0]["status"], "stale");
    assert_eq!(job["checks"][0]["cleanup"], "ended");
    assert_eq!(ops(root, "finish"), 1);
    assert!(job["markdown"].as_str().unwrap().contains("**STALE**"));
}

#[test]
fn an_edit_while_queued_starts_nothing() {
    let shared = tempfile::tempdir().unwrap();
    let (first, second) = (project(r#"["true"]"#), project(r#"["true"]"#));
    let holder = spawn(first.path(), shared.path(), "hang", "", &["verify"]);
    wait(|| ops(first.path(), "poll") > 0);
    let mut waiter = spawn(second.path(), shared.path(), "shot", LAYOUT, &FULL);
    std::thread::sleep(Duration::from_millis(500));
    assert!(waiter.try_wait().unwrap().is_none() && calls(second.path()).is_empty());
    fs::write(second.path().join("src/Shared.luau"), "return 1").unwrap();
    unsafe { libc::kill(holder.id() as i32, libc::SIGINT) };
    assert_eq!(
        parse(holder.wait_with_output().unwrap(), 130)["checks"][0]["cleanup"],
        "ended"
    );
    parse(waiter.wait_with_output().unwrap(), 4);
    assert!(calls(second.path()).is_empty());
}

#[test]
fn different_sources_and_manual_play_are_reported_not_touched() {
    for (case, code) in [("unsynced", 1), ("manual", 3), ("busy", 3), ("takeover", 3)] {
        let dir = project(r#"["true"]"#);
        let job = run(dir.path(), case, LAYOUT, &FULL, code);
        if case == "takeover" {
            // Ending is requested by run ID, and the session refuses.
            assert_eq!(job["checks"][0]["cleanup"], "left_alone");
        } else {
            assert_eq!(ops(dir.path(), "finish"), 0, "{case}");
        }
        if case == "unsynced" {
            assert_eq!(job["checks"][0]["sources"], "different");
            let text = job["markdown"].as_str().unwrap();
            assert!(
                text.contains("Studio script `ReplicatedStorage/Shared`"),
                "{text}"
            );
            assert_eq!(ops(dir.path(), "start"), 0);
        }
    }
}

#[test]
fn a_failed_assertion_keeps_its_values() {
    let dir = project(r#"["true"]"#);
    let job = run(dir.path(), "wrong_reward", LAYOUT, &["verify"], 1);
    let text = job["markdown"].as_str().unwrap();
    assert!(
        text.contains("FAIL `coins`: expected `10`, observed `9`"),
        "{text}"
    );
}

#[test]
fn observed_layout_decides_the_visual_verdict() {
    let dir = project(r#"["true"]"#);
    let root = dir.path();
    let moved = LAYOUT.replace("[2,0,2,2]", "[1,0,2,2]");
    let job = run(root, "shot", &moved, &FULL, 1);
    assert_eq!(job["checks"][0]["status"], "passed");
    assert_eq!(job["checks"][1]["issues"][0]["reason"], "overlap");
    for (layout, reason) in [
        (
            LAYOUT.replace("true,\"con", "false,\"con"),
            "unstable_layout",
        ),
        (LAYOUT.replace("[4,4]", "[9,4]"), "wrong_viewport"),
        ("null".into(), "missing_profile_evidence"),
    ] {
        let job = run(root, "shot", &layout, &FULL, 3);
        assert_eq!(job["checks"][0]["status"], "passed");
        assert_eq!(job["checks"][1]["skip_reason"], reason);
    }
    // Studio cannot prove an emulated device, so a matching size is not enough.
    let phone = LAYOUT.replace("[4,4]", "[2,4]");
    let args = ["verify", "--visual", "--viewport", "phone"];
    assert_eq!(
        run(root, "shot", &phone, &args, 3)["checks"][1]["skip_reason"],
        "emulator_unavailable"
    );
}

#[test]
fn missing_pictures_block_and_missing_clips_warn() {
    let dir = project(r#"["true"]"#);
    let root = dir.path();
    let job = run(root, "noshot", "", &["verify", "--screenshots"], 3);
    assert_eq!(job["checks"][0]["status"], "passed");
    assert_eq!(
        job["warnings"][0],
        "Required screenshot shop/after is missing."
    );
    let job = run(root, "shot", "", &["verify", "--video"], 0);
    assert!(job["warnings"][0].as_str().unwrap().contains("clip"));
    // Plain test keeps reporting assertions independently of media.
    run(root, "noshot", "", &["test", "--screenshots"], 0);
}
