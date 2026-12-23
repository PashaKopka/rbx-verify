use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const KEY: &str = "test-key-0123456789abcdef";
const VERSIONED: &str = "universes/7/places/42/versions/5";
const TASK: &str = "universes/7/places/42/versions/5/luau-execution-sessions/s/tasks/t";

fn project(production: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("verification")).unwrap();
    fs::write(
        root.join("rbx-verify.toml"),
        format!(
            "inputs = [\"verification\"]\n[cloud]\nuniverse_id = 7\nplace_id = 42\n\
             production_universes = [{production}]\ntimeout_secs = 1\n"
        ),
    )
    .unwrap();
    fs::write(
        root.join("verification/rules.luau"),
        "return { cloud = function(t) t:expect('private source', 1, 1) end }",
    )
    .unwrap();
    dir
}

#[derive(Clone)]
struct Seen {
    method: String,
    path: String,
    key: bool,
    body: Value,
}
type Requests = Arc<Mutex<Vec<Seen>>>;

/// Answers each request with a status, extra headers and body. Status 0 hangs up.
fn serve(
    answer: impl Fn(&Seen, &[Seen]) -> (u16, &'static str, Value) + Send + 'static,
) -> (u16, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Requests::default();
    let shared = requests.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let mut parts = line.split(' ');
            let mut seen = Seen {
                method: parts.next().unwrap().into(),
                path: parts.next().unwrap().replace("/cloud/v2/", ""),
                key: false,
                body: Value::Null,
            };
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let Some((name, value)) = header.trim().split_once(": ") else {
                    break;
                };
                match name.to_lowercase().as_str() {
                    "x-api-key" => seen.key = value == KEY,
                    "content-length" => length = value.parse().unwrap(),
                    _ => (),
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.body = serde_json::from_slice(&body).unwrap_or_default();
            let mut all = shared.lock().unwrap();
            let (status, headers, body) = answer(&seen, &all);
            all.push(seen);
            if status == 0 {
                continue;
            }
            let body = body.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
                body.len()
            );
        }
    });
    (port, requests)
}

fn command(root: &Path, port: u16, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rbx-verify"));
    command
        .current_dir(root)
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_RUNTIME_DIR", root.join("runtime"))
        .env("PATH", root)
        .env("RBX_VERIFY_CLOUD_KEY", KEY)
        .env("RBX_VERIFY_CLOUD_TEST_PORT", port.to_string())
        .args(["--json", "cloud", "run", "rules", "--version", "5"])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}
fn finish(root: &Path, output: Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let saved = fs::read_to_string(report["report_path"].as_str().unwrap()).unwrap();
    for text in [
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        saved.into(),
    ] {
        assert!(!text.contains(KEY), "leaked key: {text}");
    }
    assert!(!root.join("runtime/rbx-verify/slot-0").exists());
    report
}
fn run(root: &Path, port: u16, args: &[&str], code: i32) -> Value {
    finish(root, command(root, port, args).output().unwrap(), code)
}
fn posts(requests: &Requests) -> usize {
    let all = requests.lock().unwrap();
    all.iter().filter(|r| r.method == "POST").count()
}
/// Universe and place lookups and the job ID that the submitted script carries.
fn metadata(seen: &Seen) -> Option<(u16, &'static str, Value)> {
    match seen.path.as_str() {
        "universes/7" => Some((
            200,
            "",
            json!({"path":"universes/7","visibility":"PRIVATE"}),
        )),
        "universes/7/places/42" => Some((200, "", json!({"path":"universes/7/places/42"}))),
        _ => None,
    }
}
fn job(all: &[Seen]) -> String {
    let script = all
        .iter()
        .find_map(|r| r.body["script"].as_str())
        .unwrap()
        .to_owned();
    let start = script.find(r#""id":""#).unwrap() + 6;
    script[start..].split('"').next().unwrap().into()
}
/// A normal task whose final state is built from the job ID.
fn tasks(last: impl Fn(&str) -> Value + Send + 'static) -> (u16, Requests) {
    serve(move |seen, all| {
        if let Some(reply) = metadata(seen) {
            return reply;
        }
        if seen.method == "POST" {
            return (200, "", json!({"path":TASK,"state":"QUEUED"}));
        }
        if seen.path.ends_with("/logs") {
            let text = format!("printed {KEY}");
            return (
                200,
                "",
                json!({"luauExecutionSessionTaskLogs":[{"messages":[text]}]}),
            );
        }
        let mut task = last(&job(all));
        task["path"] = json!(TASK);
        task["createTime"] = json!("2026-12-23T00:00:00Z");
        (200, "", task)
    })
}
fn complete(id: &str, version: u64, result: Value) -> Value {
    let answer =
        json!({"id":id,"seen":{"universe":7,"place":42,"version":version},"result":result});
    json!({"state":"COMPLETE","output":{"results":[answer.to_string()]}})
}
fn result(status: &str, actual: u64) -> Value {
    json!({"status":status,"context":"cloud","errors":if status == "passed" { json!([]) } else { json!(["balance: expected 1"]) },
        "assertions":[{"name":"balance","expected":1,"actual":actual,"passed":actual == 1}],"checkpoints":[]})
}

#[test]
fn refuse_without_authorization_target_or_key() {
    let (port, requests) = serve(|_, _| (500, "", Value::Null));
    let dir = project("9");
    let report = run(dir.path(), port, &[], 3);
    assert_eq!(report["blockers"], json!(["cloud_not_authorized"]));
    assert_eq!(report["evidence"], "none");
    assert!(!report["rerun"].to_string().contains("allow-cloud"));

    let production = project("9, 7");
    let report = run(production.path(), port, &["--allow-cloud"], 3);
    assert_eq!(report["blockers"], json!(["production_target"]));

    // Leaving the list out is an error. An empty list is a statement.
    let unnamed = project("");
    let config = unnamed.path().join("rbx-verify.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text.replace("production_universes = []\n", "")).unwrap();
    run(unnamed.path(), port, &["--allow-cloud"], 2);

    let output = command(dir.path(), port, &["--allow-cloud"])
        .env_remove("RBX_VERIFY_CLOUD_KEY")
        .output()
        .unwrap();
    let report = finish(dir.path(), output, 2);
    assert_eq!(
        report["error"],
        "set RBX_VERIFY_CLOUD_KEY or cloud key_file"
    );
    let output = command(dir.path(), port, &["--allow-cloud"])
        .env("RBX_VERIFY_CLOUD_KEY", "line\nbreak-in-the-key")
        .output()
        .unwrap();
    let report = finish(dir.path(), output, 2);
    assert!(!report.to_string().contains("break-in-the-key"));
    assert!(requests.lock().unwrap().is_empty());
}

#[test]
fn public_unknown_or_foreign_targets_get_no_code() {
    for (universe, place, status, blocker) in [
        ("PUBLIC", "universes/7/places/42", 200, "target_not_private"),
        (
            "VISIBILITY_UNSPECIFIED",
            "universes/7/places/42",
            200,
            "target_not_private",
        ),
        ("PRIVATE", "universes/8/places/42", 200, "target_unverified"),
        ("PRIVATE", "", 404, "target_not_found"),
        ("PRIVATE", "", 403, "credentials_refused"),
    ] {
        let (port, requests) = serve(move |seen, _| {
            if seen.path == "universes/7" {
                (200, "", json!({"path":"universes/7","visibility":universe}))
            } else {
                (status, "", json!({"path":place}))
            }
        });
        let report = run(project("9").path(), port, &["--allow-cloud"], 3);
        assert_eq!(report["blockers"], json!([blocker]));
        assert_eq!(report["cloud"]["submission"], "not_sent");
        assert_eq!(posts(&requests), 0);
    }
}

#[test]
fn redirects_never_carry_the_key_elsewhere() {
    let (other, leaked) = serve(|_, _| (200, "", Value::Null));
    let header: &'static str =
        Box::leak(format!("location: http://127.0.0.1:{other}/\r\n").into_boxed_str());
    let (port, _) = serve(move |_, _| (302, header, Value::Null));
    run(project("9").path(), port, &["--allow-cloud"], 6);
    assert!(leaked.lock().unwrap().is_empty());
}

#[test]
fn passed_run_is_pinned_and_attributed() {
    let (port, requests) = tasks(|id| complete(id, 5, result("passed", 1)));
    let dir = project("9");
    let report = run(dir.path(), port, &["--allow-cloud"], 0);
    assert_eq!(report["evidence"], "cloud_headless_server");
    assert_eq!(report["cloud"]["version"], 5);
    assert_eq!(report["cloud"]["task"], TASK);
    assert_eq!(
        report["cloud"]["version_confirmed_by"],
        "endpoint_and_server"
    );
    assert_eq!(report["checks"][0]["status"], "passed");
    assert!(report["checks"][0].get("skip_reason").is_none());
    assert!(report["checks"][0]["bundle_hash"].is_string());
    assert_eq!(report["limitations"].as_array().unwrap().len(), 3);
    assert!(!report.to_string().contains("private source"));
    let all = requests.lock().unwrap();
    assert!(all.iter().all(|r| r.key));
    let post = all.iter().find(|r| r.method == "POST").unwrap();
    assert_eq!(
        post.path,
        format!("{VERSIONED}/luau-execution-session-tasks")
    );
    assert_eq!(post.body["timeout"], "16s");
    assert!(
        post.body["script"]
            .as_str()
            .unwrap()
            .contains("private source")
    );
}

#[test]
fn failures_keep_their_cause_and_redact_the_key() {
    let (port, _) = tasks(|id| complete(id, 0, result("failed", 2)));
    let report = run(project("9").path(), port, &["--allow-cloud"], 1);
    assert_eq!(report["cloud"]["version_confirmed_by"], "endpoint");
    assert_eq!(
        report["checks"][0]["contexts"][0]["assertions"][0]["actual"],
        2
    );
    assert_eq!(report["checks"][0]["stdout"]["text"], "printed [redacted]");

    for (error, code) in [
        ("SCRIPT_ERROR", 1),
        ("DEADLINE_EXCEEDED", 5),
        ("INTERNAL_ERROR", 6),
    ] {
        let (port, _) =
            tasks(move |_| json!({"state":"FAILED","error":{"code":error,"message":KEY}}));
        run(project("9").path(), port, &["--allow-cloud"], code);
    }
    // A result without assertions proves nothing.
    let (port, _) = tasks(|id| complete(id, 5, json!({"status":"passed","assertions":[]})));
    run(project("9").path(), port, &["--allow-cloud"], 6);
}

#[test]
fn inconsistent_provenance_is_rejected() {
    let (port, _) = tasks(|id| complete(id, 6, result("passed", 1)));
    let report = run(project("9").path(), port, &["--allow-cloud"], 3);
    assert_eq!(report["blockers"], json!(["provenance_mismatch"]));
    let (port, _) = tasks(|_| complete("another-job", 5, result("passed", 1)));
    run(project("9").path(), port, &["--allow-cloud"], 3);

    let (port, requests) = serve(|seen, _| {
        metadata(seen).unwrap_or_else(|| (200, "", json!({"path":TASK.replace("/5/", "/6/")})))
    });
    let report = run(project("9").path(), port, &["--allow-cloud"], 3);
    assert_eq!(report["blockers"], json!(["provenance_mismatch"]));
    assert_eq!(requests.lock().unwrap().last().unwrap().method, "POST");
}

#[test]
fn throttling_is_retried_within_the_wait() {
    let (port, requests) = serve(|seen, all| {
        if let Some(reply) = metadata(seen) {
            return reply;
        }
        let count = |method: &str| all.iter().filter(|r| r.method == method).count();
        if seen.method == "POST" {
            return if count("POST") == 0 {
                (429, "retry-after: 1\r\n", Value::Null)
            } else {
                (200, "", json!({"path":TASK}))
            };
        }
        // Two lookups came first, then one unavailable poll.
        if count("GET") == 2 {
            return (503, "", Value::Null);
        }
        let mut task = complete(&job(all), 5, result("passed", 1));
        task["path"] = json!(TASK);
        (200, "", task)
    });
    run(project("9").path(), port, &["--allow-cloud"], 0);
    assert_eq!(posts(&requests), 2);

    let (port, _) = serve(|seen, _| metadata(seen).unwrap_or((429, "", Value::Null)));
    let args = ["--allow-cloud", "--wait-secs", "2"];
    let report = run(project("9").path(), port, &args, 3);
    assert_eq!(report["blockers"], json!(["throttled"]));
}

#[test]
fn ambiguous_submission_is_never_repeated() {
    for status in [0, 500, 503] {
        let (port, requests) =
            serve(move |seen, _| metadata(seen).unwrap_or((status, "", Value::Null)));
        let report = run(project("9").path(), port, &["--allow-cloud"], 6);
        assert_eq!(report["cloud"]["submission"], "unknown");
        assert_eq!(posts(&requests), 1);
    }
}

#[test]
fn cancellation_reports_the_task_left_behind() {
    let dir = project("9");
    let (port, requests) = tasks(|_| json!({"state":"PROCESSING"}));
    let child = command(dir.path(), port, &["--allow-cloud"])
        .spawn()
        .unwrap();
    let start = Instant::now();
    while posts(&requests) == 0 {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(20));
    }
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let report = finish(dir.path(), child.wait_with_output().unwrap(), 130);
    assert_eq!(report["checks"][0]["status"], "cancelled");
}

#[test]
fn a_stuck_task_times_out_and_is_named() {
    // The whole budget is the wait plus the task's own limit of 16 seconds.
    let (port, _) = tasks(|_| json!({"state":"PROCESSING"}));
    let args = ["--allow-cloud", "--wait-secs", "1"];
    let report = run(project("9").path(), port, &args, 5);
    assert_eq!(report["cloud"]["submission"], "accepted");
    assert_eq!(report["cloud"]["task"], TASK);
    assert_eq!(report["checks"][0]["skip_reason"], "no_result");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("cannot be cancelled")
    );
}

#[test]
fn one_cloud_run_at_a_time() {
    use std::os::unix::fs::DirBuilderExt;
    let dir = project("9");
    let runtime = dir.path().join("runtime/rbx-verify");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&runtime)
        .unwrap();
    let lock = fs::File::create(runtime.join("cloud")).unwrap();
    lock.lock().unwrap();
    let (port, requests) = tasks(|id| complete(id, 5, result("passed", 1)));
    let args = ["--allow-cloud", "--wait-secs", "1"];
    run(dir.path(), port, &args, 5);
    assert!(requests.lock().unwrap().is_empty());
    drop(lock);
    run(dir.path(), port, &args, 0);
}

#[test]
fn an_edit_during_the_run_is_stale() {
    let dir = project("9");
    let file = dir.path().join("verification/rules.luau");
    let (port, _) = tasks(move |id| {
        fs::write(&file, "return {}").unwrap();
        complete(id, 5, result("passed", 1))
    });
    let report = run(dir.path(), port, &["--allow-cloud"], 4);
    assert_eq!(report["stale"], true);
}

#[test]
fn key_file_must_be_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = project("");
    let root = dir.path();
    let config = root.join("rbx-verify.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text + "key_file = \"cloud.key\"\n").unwrap();
    let key = root.join("cloud.key");
    fs::write(&key, format!("{KEY}\n")).unwrap();
    let (port, requests) = tasks(|id| complete(id, 5, result("passed", 1)));
    let start = || {
        command(root, port, &["--allow-cloud"])
            .env_remove("RBX_VERIFY_CLOUD_KEY")
            .output()
            .unwrap()
    };
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    finish(root, start(), 2);
    assert!(requests.lock().unwrap().is_empty());
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    finish(root, start(), 0);
    assert!(requests.lock().unwrap().iter().all(|r| r.key));
}
