//! Opt-in server checks of a pinned place version through Roblox Open Cloud.
//! Nothing here opens Studio, publishes a place or falls back to another target.
use crate::{CONFIG, Config, Snapshot, live, probe, report, runner};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const KEY: &str = "RBX_VERIFY_CLOUD_KEY";
const API: &str = "https://apis.roblox.com";
/// Roblox ends a task after 300 seconds. The harness stops first and reports why.
const MARGIN: u64 = 15;
const MAX_TIMEOUT: u64 = 300 - MARGIN;
const MAX_SCRIPT: usize = 4_000_000;
/// Return values are capped at 4 MB by Roblox, and JSON escaping adds to that.
const MAX_REPLY: u64 = 16 * 1024 * 1024;
const MAX_LOG: usize = 65536;
const MAX_FAILED_READS: u32 = 8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    universe_id: u64,
    place_id: u64,
    /// Universes that must never be a target. An empty list has to be written out.
    production_universes: Vec<u64>,
    /// Private file with the API key. Without it the environment is used.
    key_file: Option<PathBuf>,
    timeout_secs: Option<u64>,
}

pub struct Request {
    pub scenario: String,
    pub version: u64,
    pub allowed: bool,
    pub wait: u64,
}

/// Why a run ended without a scenario verdict.
#[derive(Debug)]
struct Stop {
    code: u8,
    blocker: Option<&'static str>,
    text: String,
}
fn stop(code: u8, text: impl Into<String>) -> Stop {
    Stop {
        code,
        blocker: None,
        text: text.into(),
    }
}
fn blocked(blocker: &'static str, text: impl Into<String>) -> Stop {
    Stop {
        code: 3,
        blocker: Some(blocker),
        text: text.into(),
    }
}

pub fn run(report: &mut Value, request: &Request, error_code: &mut u8) -> Result<u8> {
    let raw = fs::read_to_string(CONFIG).context("read rbx-verify.toml")?;
    let config: Config = toml::from_str(&raw)?;
    let settings = config.cloud.context("missing [cloud]")?;
    let limit = settings.timeout_secs.unwrap_or(60);
    ensure!(
        settings.universe_id > 0 && settings.place_id > 0,
        "expected positive cloud universe_id and place_id"
    );
    ensure!(
        (1..=MAX_TIMEOUT).contains(&limit),
        "expected cloud timeout_secs 1..{MAX_TIMEOUT}"
    );
    let name = &request.scenario;
    ensure!(live::valid_name(name), "invalid scenario name {name}");
    let file = Path::new("verification").join(format!("{name}.luau"));
    let mut snapshot = Snapshot::start()?;
    let inputs: Vec<PathBuf> = vec![CONFIG.into(), file.clone()];
    let hash = snapshot
        .hash(&inputs)
        .with_context(|| format!("read scenario {}", file.display()))?;
    let source = fs::read_to_string(&file)?;
    ensure!(
        !source.trim().is_empty(),
        "empty scenario {}",
        file.display()
    );
    let bundle = live::bundle(&source);
    report["inputs"] = json!(inputs);
    report["fingerprint"] = json!(hash);
    report["cloud"] = json!({
        "universe":settings.universe_id, "place":settings.place_id, "version":request.version,
        "submission":"not_sent"
    });
    report["limitations"] = json!([
        "Tests the saved place version, not local edits.",
        "Place scripts, physics and players do not run.",
        "No client, rendered UI or screenshot was checked."
    ]);
    report["checks"] = json!([{
        "name":name, "file":file, "status":"blocked", "required":true, "skip_reason":"not_run",
        "bundle_hash":blake3::hash(bundle.as_bytes()).to_hex().as_str()
    }]);

    let refusal = if settings
        .production_universes
        .contains(&settings.universe_id)
    {
        Some(blocked(
            "production_target",
            "The configured universe is listed as production. Nothing was sent.",
        ))
    } else if !request.allowed {
        Some(blocked(
            "cloud_not_authorized",
            "Cloud execution needs --allow-cloud on every run. Nothing was sent.",
        ))
    } else {
        None
    };
    if let Some(refusal) = refusal {
        return Ok(record(report, refusal));
    }
    let key = match &settings.key_file {
        Some(path) => read_key(path)?,
        None => env::var(KEY)
            .ok()
            .with_context(|| format!("set {KEY} or cloud key_file"))?,
    };
    ensure!(
        key.len() >= 16
            && key
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\')),
        "the configured value is not a valid API key"
    );
    *error_code = 6;
    let mut client = Client::new(key)?;
    client.deadline = Instant::now() + Duration::from_secs(request.wait);
    let job = report["job_id"].as_str().unwrap().to_owned();
    let command = json!({
        "id":job, "scenario":name, "timeout":limit, "universe":settings.universe_id,
        "place":settings.place_id, "version":request.version
    });
    let script = format!(
        "{bundle}local cmd = {}\n{}",
        probe::decode(&command.to_string()),
        include_str!("cloud.luau")
    );
    if script.len() > MAX_SCRIPT {
        *error_code = 2;
        anyhow::bail!("scenario exceeds the 4 MB script limit");
    }
    let task = Task {
        settings: &settings,
        request,
        job: &job,
        limit,
    };
    let runtime = report::private_dir(true)?;
    let outcome = task.execute(&mut client, &runtime, &mut snapshot, report, &script);
    let mut code = match outcome {
        Ok(code) => {
            let check = report["checks"][0].as_object_mut().unwrap();
            check.remove("skip_reason");
            check.insert("status".into(), json!(crate::status(code)));
            code
        }
        Err(reason) => record(report, reason),
    };
    if code != 0 && report["cloud"]["submission"] == "accepted" {
        client.logs(report);
    }
    let stale = snapshot.changed()?;
    report["stale"] = json!(stale);
    if stale && code != 130 {
        code = 4;
    }
    // Remote text is the only place a key could come back from.
    *report = serde_json::from_str(&client.redact(&report.to_string()))?;
    Ok(code)
}

/// Checks the opened file itself, so it cannot be swapped after the check.
fn read_key(path: &Path) -> Result<String> {
    let file = File::open(path).context("open cloud key_file")?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "cloud key_file must be your own file with mode 0600"
    );
    let mut key = String::new();
    file.take(65536)
        .read_to_string(&mut key)
        .context("read cloud key_file")?;
    Ok(key.trim().to_owned())
}

fn record(report: &mut Value, reason: Stop) -> u8 {
    report["error"] = json!(reason.text);
    if let Some(blocker) = reason.blocker {
        report["blockers"] = json!([blocker]);
    }
    report["checks"][0]["status"] = json!(crate::status(reason.code));
    if report["cloud"]["submission"] == "accepted" {
        report["checks"][0]["skip_reason"] = json!("no_result");
    }
    reason.code
}

struct Task<'a> {
    settings: &'a Settings,
    request: &'a Request,
    job: &'a str,
    limit: u64,
}
impl Task<'_> {
    fn execute(
        &self,
        client: &mut Client,
        runtime: &Path,
        snapshot: &mut Snapshot,
        report: &mut Value,
        script: &str,
    ) -> Result<u8, Stop> {
        let _turn = client.turn(runtime)?;
        let universe = format!("universes/{}", self.settings.universe_id);
        let place = format!("{universe}/places/{}", self.settings.place_id);
        report["evidence"] = json!("cloud_metadata");
        let found = client.read(&universe)?;
        report["cloud"]["visibility"] = found["visibility"].clone();
        if found["path"] != json!(universe) || found["visibility"] != "PRIVATE" {
            return Err(blocked(
                "target_not_private",
                "Roblox does not report the target universe as private. No code was sent.",
            ));
        }
        if client.read(&place)?["path"] != json!(place) {
            return Err(blocked(
                "target_unverified",
                "The place was not confirmed in the target universe. No code was sent.",
            ));
        }
        if snapshot.changed().unwrap_or(true) {
            return Err(stop(4, "Inputs changed before submission."));
        }
        let prefix = format!("{place}/versions/{}/", self.request.version);
        let created = client.submit(
            &format!("{prefix}luau-execution-session-tasks"),
            &json!({"script":script, "timeout":format!("{}s", self.limit + MARGIN)}),
            report,
        )?;
        let path = created["path"].as_str().unwrap_or_default();
        report["cloud"]["task"] = json!(path);
        if !task_path(path, &prefix) {
            return Err(blocked(
                "provenance_mismatch",
                "Roblox answered with a task for another target. Its result was not used.",
            ));
        }
        eprintln!("submitted {path}");
        // The wait covers Roblox's queue, on top of the task's own time.
        client.deadline =
            Instant::now() + Duration::from_secs(self.limit + MARGIN + self.request.wait);
        let task = client.finish(path, report)?;
        self.verdict(&task, report)
    }

    fn verdict(&self, task: &Value, report: &mut Value) -> Result<u8, Stop> {
        if task["state"] != "COMPLETE" {
            let error = &task["error"];
            let text = error["message"].as_str().unwrap_or("no details");
            let text: String = text.chars().take(1000).collect();
            report["cloud"]["error_code"] = error["code"].clone();
            return match error["code"].as_str() {
                // The harness catches scenario errors, so this one failed to load.
                Some("SCRIPT_ERROR") => {
                    report["checks"][0]["error"] = json!(text);
                    Ok(1)
                }
                Some("DEADLINE_EXCEEDED") => Err(stop(5, text)),
                _ => Err(stop(6, format!("The cloud task did not complete: {text}"))),
            };
        }
        let mismatch = |text: &str| Err(blocked("provenance_mismatch", text));
        let answer: Value = task["output"]["results"][0]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        let seen = &answer["seen"];
        report["cloud"]["observed"] = seen.clone();
        if answer["id"] != self.job {
            return mismatch("The task result does not belong to this job.");
        }
        let version = seen["version"].as_u64();
        if seen["universe"].as_u64() != Some(self.settings.universe_id)
            || seen["place"].as_u64() != Some(self.settings.place_id)
            || !(version == Some(self.request.version) || version == Some(0))
        {
            return mismatch("The server loaded another place or version than requested.");
        }
        report["cloud"]["version_confirmed_by"] = json!(if version == Some(0) {
            "endpoint"
        } else {
            "endpoint_and_server"
        });
        let result = &answer["result"];
        let code = match result["status"].as_str() {
            Some("passed")
                if result["assertions"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty()) =>
            {
                0
            }
            Some("failed") => 1,
            Some("timeout") => 5,
            _ => return Err(stop(6, "The task returned no usable scenario result.")),
        };
        report["evidence"] = json!("cloud_headless_server");
        if let Some(error) = result["errors"][0].as_str() {
            report["checks"][0]["error"] = json!(error);
        }
        report["checks"][0]["contexts"] = json!([result]);
        Ok(code)
    }
}

/// The path becomes part of the next URL, so every byte of it is checked.
fn task_path(path: &str, prefix: &str) -> bool {
    let id = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    let Some(rest) = path.strip_prefix(prefix) else {
        return false;
    };
    match rest.split('/').collect::<Vec<_>>()[..] {
        ["luau-execution-session-tasks", task] => id(task),
        ["luau-execution-sessions", session, "tasks", task] => id(session) && id(task),
        _ => false,
    }
}

struct Reply {
    status: u16,
    body: Value,
    retry_after: Option<Duration>,
}
struct Client {
    agent: ureq::Agent,
    base: String,
    key: String,
    cancel: Arc<AtomicBool>,
    deadline: Instant,
}
impl Client {
    fn new(key: String) -> Result<Self> {
        let mut base = API.to_owned();
        // Tests talk to a local mock. Release builds only ever contact Roblox.
        if cfg!(debug_assertions)
            && let Ok(url) = env::var("RBX_VERIFY_CLOUD_TEST_PORT")
        {
            base = format!("http://127.0.0.1:{}", url.parse::<u16>()?);
        }
        let mut agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(base == API)
            // A redirect could carry the key to another host.
            .max_redirects(0)
            .max_idle_connections(0)
            .timeout_global(Some(Duration::from_secs(20)));
        if base != API {
            agent = agent.proxy(None);
        }
        Ok(Self {
            agent: agent.build().new_agent(),
            base,
            key,
            cancel: runner::setup()?,
            deadline: Instant::now(),
        })
    }
    fn redact(&self, text: &str) -> String {
        text.replace(&self.key, "[redacted]")
    }
    fn check(&self) -> Result<(), Stop> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(stop(130, "Cancelled."));
        }
        if Instant::now() >= self.deadline {
            return Err(stop(5, "Timed out waiting for Open Cloud."));
        }
        Ok(())
    }
    fn pause(&self, time: Duration) -> Result<(), Stop> {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.check()?;
            thread::sleep(Duration::from_millis(25));
        }
        self.check()
    }
    /// One cloud run per user at a time, so parallel agents share the quota.
    fn turn(&self, runtime: &Path) -> Result<File, Stop> {
        let file = File::options()
            .create(true)
            .append(true)
            .open(runtime.join("cloud"))
            .map_err(|e| stop(6, e.to_string()))?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(fs::TryLockError::WouldBlock) => self.pause(Duration::from_millis(100))?,
                Err(e) => return Err(stop(6, e.to_string())),
            }
        }
    }
    fn call(&self, path: &str, body: Option<&Value>) -> Result<Reply, String> {
        let url = format!("{}/cloud/v2/{path}", self.base);
        let reply = match body {
            Some(body) => self
                .agent
                .post(url)
                .header("x-api-key", &self.key)
                .header("content-type", "application/json")
                .send(body.to_string()),
            None => self.agent.get(url).header("x-api-key", &self.key).call(),
        };
        let mut reply = reply.map_err(|e| self.redact(&e.to_string()))?;
        let retry_after = reply
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .map(|s: u64| Duration::from_secs(s.min(60)));
        let status = reply.status().as_u16();
        let text = reply
            .body_mut()
            .with_config()
            .limit(MAX_REPLY)
            .read_to_string()
            .map_err(|e| self.redact(&e.to_string()))?;
        Ok(Reply {
            status,
            // Error pages may not be JSON. Only the status is used then.
            body: serde_json::from_str(&text).unwrap_or_default(),
            retry_after,
        })
    }
    /// Reads are safe to repeat, within the deadline and a fixed number of failures.
    fn read(&self, path: &str) -> Result<Value, Stop> {
        let mut failures = 0;
        let mut delay = Duration::from_secs(1);
        loop {
            self.check()?;
            let (text, wait) = match self.call(path, None) {
                Ok(r) if r.status == 200 => return Ok(r.body),
                Ok(r) if r.status == 429 || r.status >= 500 => {
                    (format!("Open Cloud answered {}", r.status), r.retry_after)
                }
                Ok(r) => return Err(refused(r.status)),
                Err(e) => (e, None),
            };
            failures += 1;
            if failures == MAX_FAILED_READS {
                return Err(stop(6, format!("{text} {failures} times in a row.")));
            }
            self.pause(delay.max(wait.unwrap_or_default()))?;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }
    /// Only a 429 proves that no task was created. Roblox documents no
    /// idempotency key, so any other failure is never sent again.
    fn submit(&self, path: &str, body: &Value, report: &mut Value) -> Result<Value, Stop> {
        let mut delay = Duration::from_secs(1);
        loop {
            self.check()?;
            match self.call(path, Some(body)) {
                Ok(r) if r.status == 200 => {
                    report["cloud"]["submission"] = json!("accepted");
                    return Ok(r.body);
                }
                Ok(r) if r.status == 429 => {
                    report["cloud"]["submission"] = json!("throttled");
                    let wait = delay.max(r.retry_after.unwrap_or_default());
                    if Instant::now() + wait >= self.deadline {
                        return Err(blocked(
                            "throttled",
                            "Roblox throttled the submission until the wait ran out. No task was created.",
                        ));
                    }
                    self.pause(wait)?;
                    delay = (delay * 2).min(Duration::from_secs(30));
                }
                Ok(r) if (400..500).contains(&r.status) && r.status != 408 => {
                    report["cloud"]["submission"] = json!("rejected");
                    return Err(refused(r.status));
                }
                other => {
                    report["cloud"]["submission"] = json!("unknown");
                    let text = match other {
                        Ok(r) => format!("Open Cloud answered {}", r.status),
                        Err(e) => e,
                    };
                    return Err(stop(
                        6,
                        format!("{text}. A task may be running, so it was not submitted again."),
                    ));
                }
            }
        }
    }
    fn finish(&self, path: &str, report: &mut Value) -> Result<Value, Stop> {
        let mut delay = Duration::from_secs(1);
        loop {
            let result = self
                .pause(delay)
                .and_then(|()| self.read(path))
                .map_err(|mut reason| {
                    reason.text +=
                        " The submitted task cannot be cancelled and ends by its own time limit.";
                    reason
                });
            let task = result?;
            if task["path"] != path {
                return Err(blocked(
                    "provenance_mismatch",
                    "Roblox answered with another task. Its result was not used.",
                ));
            }
            for (field, key) in [
                ("state", "state"),
                ("created", "createTime"),
                ("updated", "updateTime"),
            ] {
                report["cloud"][field] = task[key].clone();
            }
            match task["state"].as_str() {
                Some("COMPLETE" | "FAILED" | "CANCELLED") => return Ok(task),
                Some("QUEUED" | "PROCESSING") => (),
                _ => return Err(stop(6, "Open Cloud reported an unknown task state.")),
            }
            delay = (delay * 3 / 2).min(Duration::from_secs(10));
        }
    }
    /// Best effort. Missing logs never change the verdict.
    fn logs(&self, report: &mut Value) {
        let state = report["cloud"]["state"].as_str();
        if !matches!(state, Some("COMPLETE" | "FAILED")) || self.cancel.load(Ordering::Relaxed) {
            return;
        }
        let path = format!("{}/logs", report["cloud"]["task"].as_str().unwrap());
        let Ok(reply) = self.call(&path, None) else {
            return;
        };
        let mut lines: Vec<&str> = vec![];
        for page in reply.body["luauExecutionSessionTaskLogs"]
            .as_array()
            .into_iter()
            .flatten()
        {
            lines.extend(
                page["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
        }
        let text = self.redact(&lines.join("\n"));
        let mut end = text.len().min(MAX_LOG);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        report["checks"][0]["stdout"] = json!({"text":&text[..end],"truncated":end < text.len()});
    }
}
fn refused(status: u16) -> Stop {
    match status {
        401 | 403 => blocked(
            "credentials_refused",
            format!("Open Cloud answered {status}. Check the API key, its scopes and allowed IPs."),
        ),
        404 => blocked(
            "target_not_found",
            "Open Cloud found no such universe, place, version or task.",
        ),
        _ => stop(6, format!("Open Cloud answered {status}.")),
    }
}

#[test]
fn task_paths_stay_on_the_pinned_version() {
    let prefix = "universes/1/places/2/versions/3/";
    for (rest, ok) in [
        ("luau-execution-sessions/a-1/tasks/b_2", true),
        ("luau-execution-session-tasks/b", true),
        ("luau-execution-sessions/a/tasks/../x", false),
        ("luau-execution-sessions/a/tasks/b?x=1", false),
        ("luau-execution-session-tasks/", false),
    ] {
        assert_eq!(task_path(&format!("{prefix}{rest}"), prefix), ok, "{rest}");
    }
    assert!(!task_path(
        "universes/1/places/2/versions/4/luau-execution-session-tasks/b",
        prefix
    ));
}
