//! Owned Play sessions against a fake Studio. The generic Stop is never allowed.
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

struct Job {
    dir: tempfile::TempDir,
    report: Value,
    commands: Vec<String>,
}

fn project(live: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("verification")).unwrap();
    fs::write(root.join("src/Shared.luau"), "return {}").unwrap();
    for name in ["shop", "duo"] {
        fs::write(root.join(format!("verification/{name}.luau")), "return {}").unwrap();
    }
    fs::write(
        root.join("rbx-verify.toml"),
        format!(
            "inputs = [\"src\"]\n[studio]\nplace_id = 42\n[studio.mappings]\nReplicatedStorage = \"src\"\n[live]\nsettle_secs = 0\ntimeout_secs = 1\n{live}"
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

fn command(dir: &tempfile::TempDir, case: &str, args: &[&str]) -> Command {
    let mut cmd = invoke(dir, case);
    cmd.args(["test", "--json"]).args(args);
    cmd
}

fn invoke(dir: &tempfile::TempDir, case: &str) -> Command {
    let root = dir.path();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rbx-verify"));
    cmd.current_dir(root)
        .env("CASE", case)
        // Never record the desktop this test runs on.
        .env_remove("DISPLAY")
        .env("PATH", format!("{}:/usr/bin", root.display()))
        .env("XDG_RUNTIME_DIR", root.join("runtime"))
        .env("XDG_STATE_HOME", root.join("state"));
    cmd
}

fn commands(dir: &tempfile::TempDir) -> Vec<String> {
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap_or_default();
    calls
        .lines()
        .filter_map(|line| {
            let call: Value = serde_json::from_str(line).unwrap();
            assert_ne!(call["params"]["name"], "start_stop_play");
            if call["params"]["name"] == "user_mouse_input" {
                return Some("mouse".into());
            }
            let code = call["params"]["arguments"]["code"].as_str()?;
            let start = code.find("local cmd = ")?;
            let json = &code[start..code[start..].find('\n')? + start];
            let json = &json[json.find('{')?..=json.rfind('}')?];
            let cmd: Value = serde_json::from_str(json).unwrap();
            Some(cmd["op"].as_str().unwrap().to_owned())
        })
        .collect()
}

const ONE: &str = "isolated_startup = true\nscenarios = [\"shop\"]";

fn run(case: &str, live: &str, args: &[&str], code: i32) -> Job {
    let dir = project(live);
    let output = command(&dir, case, args).output().unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(code), "{case}: {report}");
    let commands = commands(&dir);
    Job {
        dir,
        report,
        commands,
    }
}
fn count(job: &Job, op: &str) -> usize {
    job.commands.iter().filter(|c| *c == op).count()
}

#[test]
fn runs_both_contexts_and_ends_its_own_session() {
    let job = run("ok", ONE, &[], 0);
    let check = &job.report["checks"][0];
    assert_eq!(check["status"], "passed");
    assert_eq!(check["cleanup"], "ended");
    assert_eq!(check["contexts"][0]["context"], "server");
    assert_eq!(check["contexts"][1]["context"], "client");
    assert_eq!(job.report["evidence"], "studio_play");
    assert_eq!(
        job.commands,
        ["start", "attach", "run", "poll", "run", "poll", "finish"]
    );
    let spaced = run("whitespace", ONE, &[], 0);
    assert_eq!(spaced.report["issues"][0]["trailing_whitespace_only"], true);
    assert_eq!(
        run("client_only", ONE, &[], 0).report["checks"][0]["contexts"][0]["context"],
        "client"
    );
}

#[test]
fn never_starts_or_stops_beside_manual_play() {
    for case in ["manual", "unsynced", "busy"] {
        let job = run(case, ONE, &[], if case == "unsynced" { 1 } else { 3 });
        assert_eq!(count(&job, "start"), usize::from(case == "busy"), "{case}");
        assert_eq!(count(&job, "finish"), 0, "{case}");
    }
}

#[test]
fn takeover_is_left_alone_and_stops_the_queue_of_scenarios() {
    let two = "isolated_startup = true\nscenarios = [\"shop\", \"duo\"]";
    for case in ["takeover", "takeover_start", "user_stop"] {
        let job = run(case, two, &[], 3);
        assert_eq!(count(&job, "start"), 1, "{case}");
        assert_eq!(job.report["checks"][1]["skip_reason"], "not_run");
        let expected = if case == "user_stop" {
            "ended"
        } else {
            "left_alone"
        };
        assert_eq!(job.report["checks"][0]["cleanup"], expected, "{case}");
    }
}

#[test]
fn failures_and_missing_coverage_never_pass() {
    let job = run("wrong_reward", ONE, &[], 1);
    let check = &job.report["checks"][0];
    assert_eq!(check["contexts"][1]["assertions"][0]["actual"], 9);
    assert!(check["error"].as_str().unwrap().contains("expected 10"));
    assert_eq!(check["cleanup"], "ended");

    assert_eq!(
        run("slow", ONE, &[], 5).report["checks"][0]["cleanup"],
        "ended"
    );
    // The bridge died with the session open. Only the in-session watchdog is left.
    assert_eq!(
        run("crash", ONE, &[], 6).report["checks"][0]["cleanup"],
        "unconfirmed"
    );

    let duo = "isolated_startup = true\nscenarios = [\"shop\", \"duo\"]\nplayers = { duo = 2 }";
    let job = run("ok", duo, &[], 3);
    assert_eq!(job.report["checks"][0]["status"], "passed");
    assert_eq!(
        job.report["checks"][1]["skip_reason"],
        "multiple_clients_unsupported"
    );
    assert_eq!(run("wrong_reward", duo, &[], 1).report["status"], "failed");
    assert!(run("ok", duo, &["duo"], 3).commands.is_empty());
}

#[test]
fn undeclared_or_unattested_isolation_runs_nothing() {
    let job = run("ok", "scenarios = [\"shop\"]", &[], 3);
    assert!(!job.dir.path().join("calls").exists());
}

#[test]
fn unattested_isolation_ends_the_session_without_running() {
    let job = run("leaky", ONE, &[], 3);
    assert_eq!((count(&job, "run"), count(&job, "finish")), (0, 1));
}

#[test]
fn input_and_requested_evidence() {
    assert_eq!(count(&run("click", ONE, &[], 0), "mouse"), 1);
    let job = run("shot", ONE, &["--screenshots"], 0);
    let shot = &job.report["artifacts"][0];
    assert_eq!(shot["status"], "available");
    assert_eq!(shot["assertions"][0]["passed"], true);
    let file = fs::metadata(shot["path"].as_str().unwrap()).unwrap();
    assert_eq!(file.permissions().mode() & 0o777, 0o600);
    // Unrequested evidence is never captured.
    assert!(
        run("ok", ONE, &[], 0).report["artifacts"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

fn plugin(job: &Job) -> Vec<bool> {
    let calls = fs::read_to_string(job.dir.path().join("calls")).unwrap();
    let calls = calls
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap());
    calls
        .filter(|c| c["params"]["name"] == "open_plugin")
        .map(|c| c["params"]["arguments"]["open"].as_bool().unwrap())
        .collect()
}

#[test]
fn runs_each_device_and_restores_studio() {
    let job = run("ok", ONE, &["--device", "phone,console"], 0);
    let checks = &job.report["checks"];
    assert_eq!(checks[0]["name"], "shop@phone");
    assert_eq!(checks[0]["device"]["id"], "iphone_16");
    assert_eq!(checks[1]["name"], "shop@console");
    assert_eq!(checks[1]["cleanup"], "ended");
    // Set and restored around each of the two playtests.
    assert_eq!(count(&job, "device"), 4);
    assert_eq!(plugin(&job), [true, false]);
    let rerun = job.report["rerun"].as_array().unwrap();
    assert_eq!(rerun[rerun.len() - 1], "phone,console");

    // An emulator the user opened stays open, and gamepad input reaches Studio.
    assert_eq!(
        plugin(&run("pad_open", ONE, &["--device", "controller"], 0)),
        [true]
    );
    run("pad", ONE, &["--device", "controller"], 0);
    // A failed scenario restores the device too.
    assert_eq!(
        count(
            &run("wrong_reward", ONE, &["--device", "phone"], 1),
            "device"
        ),
        2
    );
}

#[test]
fn rejects_devices_it_cannot_simulate() {
    let job = run("ok", ONE, &["--device", "iphone_99"], 2);
    let error = job.report["checks"][0]["error"].as_str().unwrap();
    assert!(error.contains("ipad_a16"), "{error}");
    assert_eq!((count(&job, "start"), count(&job, "device")), (0, 1));
    for bad in ["console-portrait", "phone,phone", "a/b"] {
        let job = run("ok", ONE, &["--device", bad], 2);
        assert!(job.commands.is_empty(), "{bad}");
    }
}

#[test]
fn visual_rules_can_target_a_device() {
    let live = format!(
        "{ONE}\n[visual.profiles]\nphone = [4, 4]\n[[visual.checks]]\nscenario = \"shop\"\ndevice = \"phone\"\ncheckpoint = \"after\"\nprofile = \"phone\"\nrequire_emulator = true\nrequired = [\"Shop/Buy\"]"
    );
    let args = ["--device", "phone", "--visual"];
    let job = run("visual", &live, &args, 0);
    assert_eq!(job.report["checks"][1]["name"], "shop@phone/after/phone");
    assert_eq!(job.report["checks"][1]["device_rendered"], true);
    // The device was switched off during the run.
    let job = run("visual_reset", &live, &args, 3);
    assert_eq!(
        job.report["checks"][1]["skip_reason"],
        "emulator_unavailable"
    );
    // The rule does not cover a run without the device.
    run("visual", &live, &["--visual"], 2);
}

#[test]
fn clips_fall_back_to_the_bridge() {
    let job = run("clip", ONE, &["--video"], 0);
    let clip = &job.report["artifacts"][0];
    assert_eq!(clip["status"], "available", "{clip}");
    assert_eq!(clip["source"], "studio_bridge");
}

#[test]
fn survives_a_brief_bridge_dropout() {
    let job = run("dropout", ONE, &[], 0);
    assert_eq!(job.report["checks"][0]["cleanup"], "ended");
    assert_eq!(count(&job, "start"), 1);
    assert_eq!(count(&job, "finish"), 1);
}

#[test]
fn lost_replies_never_hang_or_start_twice() {
    // Each case waits out one lost reply, so run them side by side.
    std::thread::scope(|scope| {
        for case in [
            "lost_start",
            "lost_attach",
            "lost_run",
            "lost_poll",
            "lost_finish",
        ] {
            scope.spawn(move || {
                let job = run(case, ONE, &[], 0);
                assert_eq!(job.report["checks"][0]["cleanup"], "ended", "{case}");
                assert_eq!(count(&job, "start"), 1, "{case}");
            });
        }
    });
}

#[test]
fn cancellation_ends_the_owned_session() {
    let dir = project(ONE);
    let config = dir.path().join("rbx-verify.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        text.replace("timeout_secs = 1\n", "timeout_secs = 60\n"),
    )
    .unwrap();
    let child = command(&dir, "hang", &[])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !commands(&dir).iter().any(|c| c == "poll") {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let output = child.wait_with_output().unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(130), "{report}");
    assert_eq!(report["checks"][0]["cleanup"], "ended");
    assert_eq!(commands(&dir).last().unwrap(), "finish");
}

#[test]
fn visual_checks_use_the_owned_screenshot_and_replay_without_studio() {
    let settings = format!(
        r#"{ONE}
[visual.profiles]
desktop=[4,4]
phone=[2,4]
emulated=[4,4]
{}"#,
        ["desktop", "phone", "emulated"]
            .map(|profile| format!(
                r#"
[[visual.checks]]
scenario="shop"
checkpoint="after"
profile="{profile}"
required=["Shop/Buy"]
require_emulator={}
"#,
                profile == "emulated"
            ))
            .join("")
    );
    let args = ["--visual", "--viewport", "desktop"];
    let job = run("visual", &settings, &args, 0);
    assert_eq!(job.report["evidence"], "studio_play");
    assert_eq!(job.report["checks"][0]["cleanup"], "ended");
    let check = &job.report["checks"][1];
    assert_eq!(check["path"], job.report["artifacts"][0]["path"]);
    assert_eq!(check["evidence"], "rendered");
    assert_eq!(check["device_rendered"], false);
    let output = command(&job.dir, "crash", &args)
        .args(["--from-job", job.report["job_id"].as_str().unwrap()])
        .output()
        .unwrap();
    let replay: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{replay}");
    assert_eq!(replay["checks"][0], *check);
    assert_eq!(replay["acquired"], false);
    assert_eq!(commands(&job.dir), job.commands);
    let missing = run("visual_missing", &settings, &args, 1);
    assert_eq!(
        missing.report["checks"][1]["issues"][0]["reason"],
        "missing"
    );
    assert_eq!(missing.report["checks"][0]["status"], "passed");
    let unstable = run("visual_unstable", &settings, &args, 3);
    assert_eq!(
        unstable.report["checks"][1]["skip_reason"],
        "unstable_layout"
    );
    let all = run("visual", &settings, &["--visual"], 3);
    assert_eq!(all.report["checks"][2]["skip_reason"], "wrong_viewport");
    assert_eq!(
        all.report["checks"][3]["skip_reason"],
        "emulator_unavailable"
    );
    assert_eq!(count(&all, "start"), 1);
    let bad = run(
        "visual",
        &settings,
        &["--visual", "--viewport", "unknown"],
        2,
    );
    assert!(bad.commands.is_empty());
}

fn opened(case: &str, pids: Option<&str>, args: &[&str], code: i32) -> (Value, usize) {
    let dir = project(ONE);
    let root = dir.path();
    if let Some(pids) = pids {
        fs::write(root.join("pids"), pids).unwrap();
    }
    let output = command(&dir, case, args).output().unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(code), "{case}: {report}");
    let launches = fs::read_to_string(root.join("launches")).unwrap_or_default();
    let calls = fs::read_to_string(root.join("calls")).unwrap_or_default();
    assert!(!calls.contains("close_place") && !calls.contains("save_place"));
    (report, launches.lines().count())
}

#[test]
fn opens_studio_and_the_place_only_when_needed() {
    let (report, launches) = opened("closed", Some(""), &[], 0);
    assert_eq!(
        (report["studio_opened"].as_str(), launches),
        (Some("studio"), 1)
    );
    let (report, launches) = opened("start_page", None, &[], 0);
    assert_eq!(
        (report["studio_opened"].as_str(), launches),
        (Some("place"), 0)
    );
    let (report, launches) = opened("ok", None, &[], 0);
    assert_eq!((report["studio_opened"].as_str(), launches), (None, 0));
}

#[test]
fn another_project_in_studio_is_left_open() {
    let (report, launches) = opened("other_place", None, &[], 0);
    assert_eq!(
        (report["studio_opened"].as_str(), launches),
        (Some("studio"), 1)
    );
}

#[test]
fn a_crash_while_opening_is_retried_once() {
    let (report, launches) = opened("crash_open", Some(""), &[], 0);
    assert_eq!(
        (report["studio_opened"].as_str(), launches),
        (Some("studio"), 2)
    );
}

#[test]
fn failing_to_open_names_the_reason() {
    let (report, _) = opened("refused", None, &[], 6);
    assert!(
        report["checks"][0]["error"]
            .as_str()
            .unwrap()
            .contains("do not have access")
    );
    let (report, launches) = opened("no_launch", Some(""), &[], 6);
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("Open Roblox Studio")
    );
    assert_eq!(launches, 1);
    // A place that never shows up must not start one Studio after another.
    let (report, launches) = opened("never", None, &[], 6);
    let error = report["checks"][0]["error"].as_str().unwrap();
    assert!(error.contains("did not finish opening"), "{error}");
    assert_eq!(launches, 0);
    let (_, launches) = opened("start_page", None, &["--no-open"], 3);
    assert_eq!(launches, 0);
}
