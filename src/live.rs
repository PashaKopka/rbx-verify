//! Live scenarios in a Play session this process started and can prove it owns.
//! The queue lease serializes CLI callers only. Ownership is the run ID stored
//! by StudioTestService inside the Play server, checked there before any Stop.
use crate::{
    CONFIG, Config, Snapshot, capture,
    device::{self, Device},
    probe::{self, Bridge},
    report,
    screen::{self, Recorder},
    sources,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
    time::{Duration, Instant},
};

const START_SECS: u64 = 75;
const CLEANUP_SECS: u64 = 30;
pub const CLIP: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_millis(100);
/// Studio redials a lost bridge about every 3 seconds, so one empty list proves nothing.
const RECONNECT: Duration = Duration::from_secs(12);
/// Commands answer in well under a second. Reading every script takes longer.
const COMMAND_REPLY: Duration = Duration::from_secs(6);
const SOURCES_REPLY: Duration = Duration::from_secs(12);

fn unanswered(e: &(dyn std::error::Error + 'static)) -> bool {
    e.to_string() == probe::NO_REPLY
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    scenarios: Vec<String>,
    /// The project promises memory-only services when a run ID is present, and
    /// attests it by setting RbxVerifyIsolated on ServerScriptService.
    #[serde(default)]
    isolated_startup: bool,
    timeout_secs: Option<u64>,
    /// Pause between Play sessions. Studio on Vinegar can crash on fast restarts.
    settle_secs: Option<u64>,
    /// Clients a scenario needs, when more than one.
    #[serde(default)]
    players: BTreeMap<String, u32>,
    /// Plain text of known console errors that are unrelated to the project.
    #[serde(default)]
    ignore_errors: Vec<String>,
}

impl Settings {
    pub fn names(&self) -> &[String] {
        &self.scenarios
    }

    pub fn isolated(&self) -> bool {
        self.isolated_startup
    }
}

struct Scenario {
    observations: Value,
    /// The scenario, with the device it runs on.
    name: String,
    device: Option<Device>,
    source: String,
}

/// Names become file names, so nothing can leave the verification directory.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// What one `test` or `verify` command asked for.
pub struct Request {
    pub scenario: Option<String>,
    pub devices: Vec<String>,
    pub wait: u64,
    /// Run local checks first and judge the requested evidence.
    pub verify: bool,
    /// Open Studio and the place when they are closed.
    pub open: bool,
}

pub fn prepare(
    report: &mut Value,
    request: &Request,
    options: &crate::visual::Options,
    error_code: &mut u8,
) -> Result<u8> {
    let &Request {
        wait, verify, open, ..
    } = request;
    let devices = &request.devices;
    let raw = fs::read_to_string(CONFIG).context("read rbx-verify.toml")?;
    let config: Config = toml::from_str(&raw)?;
    let local = if verify {
        config
            .plan_checks(vec![])
            .context("verify needs local [checks]")?
    } else {
        vec![]
    };
    let mut plan = config
        .studio
        .context("missing [studio]")?
        .plan(config.inputs)?;
    let settings = config.live.context("missing [live]")?;
    let names = settings.scenarios.clone();
    ensure!(!names.is_empty(), "empty live scenario list");
    ensure!(
        settings.timeout_secs.is_none_or(|n| (1..=600).contains(&n))
            && settings.settle_secs.is_none_or(|n| n <= 60),
        "expected live timeout_secs 1..600 and settle_secs 0..60"
    );
    let mut seen = HashSet::new();
    for name in &names {
        ensure!(valid_name(name), "invalid scenario name {name}");
        ensure!(seen.insert(name), "duplicate scenario {name}");
    }
    for name in settings.players.keys() {
        ensure!(names.contains(name), "players for unknown scenario {name}");
    }
    let names = match &request.scenario {
        Some(name) => {
            ensure!(names.contains(name), "unknown scenario {name}");
            vec![name.clone()]
        }
        None => names,
    };
    let devices: Vec<Option<Device>> = if devices.is_empty() {
        vec![None]
    } else {
        let mut seen = HashSet::new();
        for name in devices {
            ensure!(seen.insert(name), "duplicate device {name}");
        }
        let parsed = devices.iter().map(|d| Device::parse(d).map(Some));
        parsed.collect::<Result<_>>()?
    };
    let mut runs = vec![];
    for name in &names {
        for device in &devices {
            let label = device::label(name, device.as_ref().map(|d| d.name.as_str()));
            runs.push((name.clone(), device.clone(), label));
        }
    }
    let labels: Vec<_> = runs.iter().map(|(_, _, label)| label.clone()).collect();
    let dir = Path::new("verification");
    if !plan.inputs.iter().any(|p| dir.starts_with(p)) {
        plan.inputs.push(dir.into());
    }
    let mut snapshot = Snapshot::start()?;
    let hash = snapshot.hash(&plan.inputs)?;
    report["inputs"] = json!(plan.inputs);
    report["fingerprint"] = json!(hash);
    report["expected_place"] = json!(plan.place);
    report["pid"] = json!(std::process::id());
    report["acquired"] = json!(false);
    let visual = if options.visual {
        Some(
            config
                .visual
                .context("missing [visual]")?
                .select(options, &labels)?,
        )
    } else {
        None
    };
    let mut scenarios = vec![];
    for (name, device, label) in runs {
        let file = dir.join(format!("{name}.luau"));
        ensure!(file.is_file(), "missing scenario {}", file.display());
        let source = fs::read_to_string(&file)?;
        ensure!(
            !source.trim().is_empty(),
            "empty scenario {}",
            file.display()
        );
        if options.visual && !options.live() {
            continue;
        }
        let reason = if !settings.isolated_startup {
            "live_execution_disabled"
        } else if settings.players.get(&name).is_some_and(|n| *n > 1) {
            "multiple_clients_unsupported"
        } else {
            "not_run"
        };
        report["checks"].as_array_mut().unwrap().push(json!({
            "name":label, "file":file, "status":"blocked", "required":true,
            "skip_reason":reason, "checkpoints":[],
            "bundle_hash":blake3::hash(bundle(&source).as_bytes()).to_hex().as_str()
        }));
        scenarios.push(Scenario {
            observations: visual
                .as_ref()
                .map(|v| v.observations(&label))
                .unwrap_or(Value::Null),
            name: label,
            device,
            source,
        });
    }
    if let Some(rules) = visual.as_ref().filter(|_| !options.live()) {
        let code = crate::visual::evaluate(report, options, rules, None)?;
        if fs::read(CONFIG)? != raw.as_bytes() || snapshot.changed()? {
            report["stale"] = json!(true);
            return Ok(4);
        }
        return Ok(code);
    }
    plan.collect()?;
    if fs::read(CONFIG)? != raw.as_bytes() || snapshot.changed()? {
        report["stale"] = json!(true);
        return Ok(4);
    }
    // Every declared visual rule is reported, even when its scenario never ran.
    let judge = |report: &mut Value, code: u8| match &visual {
        Some(rules) => {
            let mut source = report.clone();
            source["status"] = json!(crate::status(code));
            let source = settings.isolated_startup.then_some(&source);
            crate::visual::evaluate(report, options, rules, source)
        }
        None => Ok(0),
    };
    if verify {
        *error_code = 6;
        let runtime = report::private_dir(true)?;
        let cancel = crate::runner::setup()?;
        let clock = Instant::now();
        let (code, results) = crate::run_checks(local, &runtime, &cancel);
        report["evidence"] = json!("local");
        report["local"] = json!({"status":crate::status(code),"checks":results,
            "duration_ms":clock.elapsed().as_millis()});
        let stale = snapshot.changed()?;
        report["stale"] = json!(stale);
        if stale || code != 0 {
            let reason = if stale {
                "stale_inputs"
            } else {
                "local_checks_failed"
            };
            for check in report["checks"].as_array_mut().unwrap() {
                check["skip_reason"] = json!(reason);
            }
            report["error"] = json!(if stale {
                "Inputs changed during local checks. Studio was not contacted."
            } else {
                "Local checks did not pass. Studio was not contacted."
            });
            let code = if stale && code != 130 { 4 } else { code };
            judge(report, code)?;
            return Ok(code);
        }
        *error_code = 2;
    }
    if !settings.isolated_startup {
        report["blockers"] = json!(["unverified_startup_isolation"]);
        report["error"] =
            json!("Live execution disabled. The project does not declare [live] isolated_startup.");
        return Ok(rank(3, judge(report, 3)?));
    }
    let runnable = |c: &Value| c["skip_reason"] == "not_run";
    if !report["checks"].as_array().unwrap().iter().any(runnable) {
        report["blockers"] = json!(["multiple_clients_unsupported"]);
        report["error"] = json!("The Studio bridge drives one client. Nothing was started.");
        return Ok(rank(3, judge(report, 3)?));
    }
    which::which("roblox-studio-mcp").context("missing roblox-studio-mcp")?;
    *error_code = 6;
    let limit = settings.timeout_secs.unwrap_or(90);
    let settle = settings.settle_secs.unwrap_or(8);
    let budget = scenarios.len() as u64 * (limit * 2 + START_SECS + CLEANUP_SECS + settle + 60)
        + if open { crate::open::BUDGET } else { 0 };
    let place = plan.place;
    let outcome = probe::inspect(
        place,
        wait,
        budget,
        report,
        |lease, deadline, cancel, report| {
            if snapshot.changed()? {
                return Ok(4);
            }
            let mut runner = Runner {
                snapshot: &mut snapshot,
                bridge: crate::open::bridge(lease, deadline, cancel, open, report)?,
                plan: &plan,
                settings: &settings,
                studio: String::new(),
                phase: Phase::Idle,
                limit,
                media: vec![],
                dir: report::private_dir(false)?,
                area: None,
                restore: None,
            };
            let mut worst = 0;
            let mut started = false;
            for (index, scenario) in scenarios.iter().enumerate() {
                if !runnable(&report["checks"][index]) {
                    continue;
                }
                if started {
                    runner.bridge.limit(settle + 1);
                    runner.bridge.pause(Duration::from_secs(settle))?;
                }
                if runner.snapshot.changed()? {
                    return Ok(4);
                }
                started = true;
                eprintln!("running {}", scenario.name);
                let clock = Instant::now();
                let (code, stop) = runner.scenario(report, index, scenario);
                let check = &mut report["checks"][index];
                check["status"] = json!(crate::status(code));
                check["duration_ms"] = json!(clock.elapsed().as_millis());
                if check["skip_reason"] == "not_run" {
                    check.as_object_mut().unwrap().remove("skip_reason");
                }
                worst = rank(worst, code);
                // An unknown or lost session must never lead to another start.
                if stop {
                    break;
                }
            }
            Ok(worst)
        },
    );
    if snapshot.changed()? || Snapshot::default().hash(&plan.inputs).ok().as_ref() != Some(&hash) {
        report["stale"] = json!(true);
        if !matches!(outcome, Ok(130)) {
            return Ok(4);
        }
    }
    report["stale"] = json!(false);
    let mut code = outcome.map_err(|e| anyhow::anyhow!("{e}"))?;
    // A required scenario without a result never passes, whatever stopped it.
    if report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["skip_reason"].is_string())
    {
        code = rank(code, 3);
    }
    // Studio was released above. The rest only reads what this job kept.
    code = rank(code, judge(report, code)?);
    if verify && report["media_request"].is_object() {
        code = rank(code, coverage(report));
    }
    if snapshot.changed()? {
        report["stale"] = json!(true);
        code = rank(code, 4);
    }
    Ok(code)
}

/// Requested evidence is part of a verify verdict. Scenario results stay as
/// they are, so a missing picture is never reported as a broken game.
fn coverage(report: &mut Value) -> u8 {
    let mut code = 0;
    let mut warnings = vec![];
    let mut available = false;
    for a in report["artifacts"].as_array().unwrap() {
        if a["kind"] == "diff" {
            continue;
        }
        if a["status"] == "available" {
            available = true;
            continue;
        }
        let name = format!(
            "{}/{}",
            a["scenario"].as_str().unwrap_or_default(),
            a["checkpoint"].as_str().unwrap_or_default()
        );
        if a["kind"] == "video" {
            warnings.push(format!(
                "Clip {name} is missing ({}).",
                a["reason"].as_str().unwrap_or("unknown")
            ));
        } else if a["context"] == "server" {
            warnings.push(format!(
                "Checkpoint {name} is on the server, which has no picture."
            ));
        } else {
            warnings.push(format!("Required screenshot {name} is missing."));
            code = 3;
        }
    }
    if report["media_request"]["video"] == true
        && !report["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["kind"] == "video")
    {
        warnings.push("No clip was recorded. Wrap the action in t:video.".into());
    }
    if !available {
        warnings.push("No requested evidence was captured.".into());
        code = 3;
    }
    report["warnings"] = json!(warnings);
    code
}

// A real failure outranks missing coverage.
fn rank(a: u8, b: u8) -> u8 {
    let order = |code| match code {
        0 => 0,
        3 => 1,
        1 => 2,
        5 => 3,
        6 => 4,
        4 => 5,
        _ => 6,
    };
    if order(b) > order(a) { b } else { a }
}

enum Media {
    Frame(Vec<u8>),
    Clip(tempfile::TempDir, Vec<Duration>, Duration),
    Recorded(tempfile::TempDir),
}

const RECORDING: &str = "clip.mp4";

enum Recording {
    /// Smooth, from Studio's own window.
    Window(Recorder, tempfile::TempDir),
    /// A few frames per second through the bridge, when the window is unavailable.
    Bridge(Instant, tempfile::TempDir, Vec<Duration>),
}

/// Studio settings to put back after a scenario.
#[derive(Default)]
struct Restore {
    device: Option<Value>,
    close_gamepad: bool,
}

#[derive(Debug)]
struct UnknownDevice(String);
impl std::error::Error for UnknownDevice {}
impl std::fmt::Display for UnknownDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a scenario ended without a verdict.
enum Stop {
    /// The session is gone or was never ours. Touch nothing.
    Lost(&'static str),
    Blocked(&'static str),
    Timeout(&'static str),
    /// Inputs changed, so further actions would test something else.
    Stale,
    Failed(String),
}
impl<E: Into<Box<dyn std::error::Error>>> From<E> for Stop {
    fn from(e: E) -> Self {
        Stop::Failed(e.into().to_string())
    }
}

#[derive(PartialEq)]
enum Phase {
    Idle,
    /// Start was requested, but Play has not appeared yet.
    Starting,
    Playing,
}

struct Runner<'a> {
    snapshot: &'a mut Snapshot,
    bridge: Bridge,
    plan: &'a sources::Plan,
    settings: &'a Settings,
    studio: String,
    phase: Phase,
    limit: u64,
    media: Vec<Media>,
    dir: std::path::PathBuf,
    area: Option<screen::Area>,
    restore: Option<Restore>,
}

impl Runner<'_> {
    /// Returns the exit code and whether later scenarios must not start.
    fn scenario(&mut self, report: &mut Value, index: usize, scenario: &Scenario) -> (u8, bool) {
        self.media.clear();
        self.phase = Phase::Idle;
        self.bridge.limit(40);
        self.bridge.patience = Some(SOURCES_REPLY);
        let mut verified = self.plan.verify(&mut self.bridge, report);
        if verified.as_ref().is_err_and(|e| unanswered(e.as_ref())) {
            verified = self.plan.verify(&mut self.bridge, report);
        }
        self.bridge.patience = Some(COMMAND_REPLY);
        match verified {
            Ok(0) => report["checks"][index]["sources"] = json!("matched"),
            // Trailing whitespace cannot change behavior. It stays listed in issues.
            Ok(1) if harmless(&report["issues"]) => {
                report["checks"][index]["sources"] = json!("whitespace_differs");
            }
            Ok(code) => {
                if code == 1 {
                    report["checks"][index]["sources"] = json!("different");
                }
                let reason = if code == 1 {
                    "Studio sources differ from disk. See issues.".into()
                } else {
                    format!("Studio is not ready: {}", report["target"])
                };
                report["checks"][index]["error"] = json!(reason);
                return (code, true);
            }
            Err(e) => {
                report["checks"][index]["error"] = json!(e.to_string());
                return (self.interrupted().unwrap_or(6), true);
            }
        }
        self.studio = report["studio_id"].as_str().unwrap_or_default().into();
        let id = format!("{}-{index}", report["job_id"].as_str().unwrap());
        report["checks"][index]["session"] = json!(id);
        report["evidence"] = json!("studio_play");
        self.area = None;
        if let Some(device) = &scenario.device
            && let Err(e) = self.simulate(&id, device)
        {
            report["checks"][index]["error"] = json!(e.to_string());
            let code = self
                .interrupted()
                .unwrap_or(if e.is::<UnknownDevice>() { 2 } else { 6 });
            self.unsimulate(&id, &mut report["checks"][index]);
            return (code, true);
        }
        if let Some(device) = &scenario.device {
            report["checks"][index]["device"] = device.plan();
        }
        let result = self.play(report, index, scenario, &id);
        let interrupted = self.interrupted();
        let (mut code, lost) = match result {
            Ok(code) => (code, false),
            Err(stop) => {
                let (code, text, lost) = match stop {
                    Stop::Lost(text) => (3, text.to_owned(), true),
                    Stop::Blocked(text) => (3, text.to_owned(), false),
                    Stop::Timeout(text) => (5, text.to_owned(), false),
                    Stop::Stale => (
                        4,
                        "Inputs changed during the playtest. It was ended early.".into(),
                        false,
                    ),
                    Stop::Failed(text) => (6, text, false),
                };
                report["checks"][index]["error"] = json!(text);
                (interrupted.unwrap_or(code), lost)
            }
        };
        let cleanup = self.finish(&id);
        report["checks"][index]["cleanup"] = json!(cleanup);
        if cleanup == "unconfirmed" {
            code = rank(code, 6);
        }
        if cleanup != "left_alone" {
            self.unsimulate(&id, &mut report["checks"][index]);
        }
        // Encode after the session ended, so evidence never slows the game.
        if let Err(e) = self.keep(report, index, &scenario.name) {
            eprintln!("media: {e:#}");
        }
        (
            code,
            lost || cleanup != "ended" || matches!(code, 4 | 6 | 130),
        )
    }

    /// Set up the device in Edit, so the game starts on it.
    fn simulate(&mut self, id: &str, device: &Device) -> probe::Result<()> {
        self.bridge.limit(30);
        self.restore = Some(Restore::default());
        let orientation = if device.portrait {
            "Portrait"
        } else {
            "LandscapeRight"
        };
        let reply = self.command(
            "Edit",
            json!({"op":"device","id":id,"place":self.plan.place,"device":device.id,"orientation":orientation}),
            "",
        )?;
        if let Some(known) = reply["unknown"].as_array() {
            let known: Vec<_> = known.iter().filter_map(Value::as_str).collect();
            return Err(Box::new(UnknownDevice(format!(
                "Studio has no device {}. Use phone, tablet, console, controller, desktop or one of {}",
                device.id,
                known.join(", ")
            ))));
        }
        let restore = self.restore.as_mut().unwrap();
        restore.device = Some(reply["previous"].clone());
        if device.gamepad {
            let text = self.gamepad(true)?;
            self.restore.as_mut().unwrap().close_gamepad = !text.contains("already open");
        }
        Ok(())
    }

    /// Give the user's own simulator settings back. Never changes the verdict.
    fn unsimulate(&mut self, id: &str, check: &mut Value) {
        let Some(restore) = self.restore.take() else {
            return;
        };
        self.bridge.begin_cleanup(15);
        let mut failed = vec![];
        if restore.close_gamepad
            && let Err(e) = self.gamepad(false)
        {
            failed.push(format!("Controller Emulator left open: {e}"));
        }
        if let Some(previous) = restore.device {
            let command = json!({"op":"device","id":id,"place":self.plan.place,
                "device":previous["device"],"orientation":previous["orientation"]});
            if let Err(e) = self.command("Edit", command, "") {
                failed.push(format!("Device Simulator not restored: {e}"));
            }
        }
        if !failed.is_empty() {
            check["device"]["restore_error"] = json!(failed.join("\n"));
        }
    }

    fn gamepad(&mut self, open: bool) -> probe::Result<String> {
        self.tool(
            "open_plugin",
            json!({"studio_id":self.studio,"data_model":"Standalone","plugin_type":"Feature",
                "plugin_id":"ControlsEmulator","item_id":"Toggle","open":open}),
        )
    }

    fn fresh(&mut self) -> std::result::Result<(), Stop> {
        match self.snapshot.changed() {
            Ok(false) => Ok(()),
            _ => Err(Stop::Stale),
        }
    }

    fn interrupted(&self) -> Option<u8> {
        self.bridge.cancelled().then_some(130)
    }

    fn command(&mut self, model: &str, body: Value, prefix: &str) -> probe::Result<Value> {
        let code = format!(
            "{prefix}local cmd = {}\n{}",
            probe::decode(&body.to_string()),
            include_str!("session.luau")
        );
        let reply = self.bridge.request(
            "tools/call",
            json!({"name":"execute_luau","arguments":{
                "studio_id":self.studio,"datamodel_type":model,"code":code,"timeout":20}}),
        )?;
        let text = reply["content"][0]["text"].as_str().unwrap_or_default();
        if reply.get("isError").is_some_and(|v| v != false) {
            let text: String = text.chars().take(400).collect();
            return Err(format!("{model} command failed: {text}").into());
        }
        let value: Value = serde_json::from_str(text).map_err(|_| {
            format!(
                "unexpected {model} reply: {}",
                text.chars().take(200).collect::<String>()
            )
        })?;
        if value["ok"] != true {
            return Err("invalid session reply".into());
        }
        Ok(value)
    }

    /// Edit, Play or gone, plus whether both Play DataModels are up.
    fn mode(&mut self) -> probe::Result<(String, bool)> {
        let list: Value = serde_json::from_str(&self.bridge.inspect(None)?)?;
        let studios = list["studios"].as_array().ok_or("invalid Studio list")?;
        let Some(studio) = studios.iter().find(|s| s["id"] == self.studio.as_str()) else {
            return Ok(("gone".into(), false));
        };
        if studio["placeId"] != self.plan.place {
            return Ok(("gone".into(), false));
        }
        if studio["mode"] == "Play" && self.phase == Phase::Starting {
            self.phase = Phase::Playing;
        }
        let models = studio["state"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.trim().strip_prefix("- Available DataModels:"))
            .unwrap_or_default()
            .to_owned();
        Ok((
            studio["mode"].as_str().unwrap_or_default().into(),
            models.contains("Client") && models.contains("Server"),
        ))
    }

    /// The mode, once any brief bridge dropout is over.
    fn settled(&mut self) -> probe::Result<(String, bool)> {
        let start = Instant::now();
        loop {
            match self.mode() {
                Ok(seen) if seen.0 != "gone" || start.elapsed() > RECONNECT => return Ok(seen),
                Err(e) if !unanswered(e.as_ref()) || start.elapsed() > RECONNECT => return Err(e),
                _ => {}
            }
            self.bridge.pause(TICK * 3)?;
        }
    }

    fn play(
        &mut self,
        report: &mut Value,
        index: usize,
        scenario: &Scenario,
        id: &str,
    ) -> std::result::Result<u8, Stop> {
        self.bridge.limit(START_SECS);
        let start = Instant::now();
        self.phase = Phase::Starting;
        let start_play = json!({"op":"start","id":id,"place":self.plan.place});
        let reply = match self.command("Edit", start_play, "") {
            // Never start twice. Attaching below finds out whether this ID is running.
            Err(e) if unanswered(e.as_ref()) => Value::Null,
            reply => reply?,
        };
        if reply["busy"] == true {
            self.phase = Phase::Idle;
            return Err(Stop::Lost(
                "Another playtest is active. Nothing was started.",
            ));
        }
        if let Some(e) = reply["error"].as_str() {
            // The engine rejects a second test, so whatever runs is not ours.
            self.phase = Phase::Idle;
            report["checks"][index]["start_error"] = json!(e);
            return Err(Stop::Lost("Studio refused to start a playtest."));
        }
        let limit = self.limit * 2 + START_SECS + CLEANUP_SECS;
        let attach = json!({"op":"attach","id":id,"limit":limit});
        let mut foreign = None;
        let mut attached = None;
        loop {
            self.fresh()?;
            let (mode, ready) = self.settled()?;
            match mode.as_str() {
                "gone" => return Err(Stop::Lost("Studio closed or crashed while starting Play.")),
                "Edit" if start.elapsed() > Duration::from_secs(30) => {
                    return Err(Stop::Lost("Play did not start."));
                }
                _ => {}
            }
            // Both DataModels can be listed before they accept commands.
            if ready && let Ok(state) = self.command("Server", attach.clone(), "") {
                if state["foreign"] == true {
                    let since = *foreign.get_or_insert_with(Instant::now);
                    if since.elapsed() > Duration::from_secs(5) {
                        return Err(Stop::Lost(
                            "The running playtest is not this job's. It was left alone.",
                        ));
                    }
                } else if state["players"].as_u64() > Some(0) {
                    if state["isolated"] == true {
                        break;
                    }
                    let since = *attached.get_or_insert_with(Instant::now);
                    if since.elapsed() > Duration::from_secs(15) {
                        return Err(Stop::Blocked(
                            "The game did not attest isolated startup. No scenario ran.",
                        ));
                    }
                }
            }
            if start.elapsed() > Duration::from_secs(START_SECS - 5) {
                return Err(Stop::Timeout("Play was not ready in time."));
            }
            self.bridge.pause(TICK * 3)?;
        }
        report["checks"][index]["ready_ms"] = json!(start.elapsed().as_millis());
        report["checks"][index]["contexts"] = json!([]);
        let mut worst = 0;
        let mut ran = false;
        for context in ["server", "client"] {
            let Some(result) = self.context(report, scenario, id, context)? else {
                continue;
            };
            ran = true;
            let code = match result["status"].as_str() {
                Some("passed") => 0,
                Some("timeout") => 5,
                Some("cancelled") => 130,
                _ => 1,
            };
            worst = rank(worst, code);
            let check = &mut report["checks"][index];
            let mut checkpoints = result["checkpoints"].as_array().cloned();
            for point in checkpoints.iter_mut().flatten() {
                point["context"] = json!(context);
            }
            check["checkpoints"]
                .as_array_mut()
                .unwrap()
                .extend(checkpoints.unwrap_or_default());
            if let Some(e) = result["errors"].as_array().filter(|e| !e.is_empty()) {
                let text: Vec<_> = e.iter().filter_map(Value::as_str).collect();
                let old = check["error"].as_str().map(|s| format!("{s}\n"));
                check["error"] = json!(format!(
                    "{}{context}: {}",
                    old.unwrap_or_default(),
                    text.join("\n")
                ));
            }
            check["contexts"].as_array_mut().unwrap().push(json!({
                "context":context, "status":result["status"], "assertions":result["assertions"],
                "errors":result["errors"], "ignored_errors":result["ignored_errors"]}));
        }
        if !ran {
            return Err(Stop::Failed(
                "the scenario has neither a server nor a client function".into(),
            ));
        }
        Ok(worst)
    }

    fn context(
        &mut self,
        report: &Value,
        scenario: &Scenario,
        id: &str,
        context: &str,
    ) -> std::result::Result<Option<Value>, Stop> {
        let model = if context == "server" {
            "Server"
        } else {
            "Client"
        };
        let wants = |kind: &str| report["media_request"][kind] == true;
        self.bridge.limit(self.limit + 20);
        let begun = Instant::now();
        let run = json!({"op":"run","id":id,"job":report["job_id"],"scenario":scenario.name,
            "context":context,"visual":scenario.observations,"device":scenario.device.as_ref().map(Device::plan),"timeout":self.limit,"ignore":self.settings.ignore_errors,
            "screenshots":wants("screenshots"),"video":wants("video")});
        let reply = loop {
            // The server marker reaches the client a moment after attaching.
            match self.command(model, run.clone(), &bundle(&scenario.source)) {
                Ok(reply) if reply["foreign"] != true => break reply,
                Ok(_) if begun.elapsed() > Duration::from_secs(10) => {
                    return Err(Stop::Lost("Lost the owned playtest. Nothing was stopped."));
                }
                // Asking again never runs the scenario twice.
                Err(e) if !unanswered(e.as_ref()) || begun.elapsed() > RECONNECT * 2 => {
                    return Err(e.into());
                }
                _ => {}
            }
            self.bridge.pause(TICK * 3)?;
        };
        if reply["absent"] == true {
            return Ok(None);
        }
        let mut answer = Value::Null;
        let mut done = 0;
        let mut misses = 0;
        let mut recording: Option<Recording> = None;
        loop {
            let mut poll = json!({"op":"poll","id":id,"context":context});
            if !answer.is_null() {
                poll["reply"] = answer.clone();
            }
            let state = match self.command(model, poll, "") {
                Ok(state) => state,
                Err(e) => {
                    // Polling is safe to repeat. The answer is kept until it arrives.
                    let mode = self.settled().map(|(mode, _)| mode).unwrap_or_default();
                    misses += 1;
                    match mode.as_str() {
                        "Play" if misses < 4 => {
                            self.bridge.pause(TICK * 3)?;
                            continue;
                        }
                        "Edit" => {
                            return Err(Stop::Lost(
                                "The playtest ended before the scenario finished.",
                            ));
                        }
                        "gone" => {
                            return Err(Stop::Lost("Studio closed or stopped answering."));
                        }
                        _ => return Err(e.into()),
                    }
                }
            };
            misses = 0;
            answer = Value::Null;
            // Checked before every action the scenario asks for.
            self.fresh()?;
            if state["foreign"] == true || state["lost"] == true {
                return Err(Stop::Lost("Lost the owned playtest. Nothing was stopped."));
            }
            if state["result"].is_object() {
                return Ok(Some(state["result"].clone()));
            }
            let request = &state["request"];
            let number = request["n"].as_u64().unwrap_or(0);
            if number > done {
                done = number;
                answer = match self.serve(request, &mut recording) {
                    Ok(value) => json!({"n":number,"value":value}),
                    Err(e) if self.bridge.cancelled() => return Err(e.into()),
                    Err(e) => json!({"n":number,"error":e.to_string()}),
                };
                continue;
            }
            if let Some(Recording::Bridge(since, dir, times)) = &mut recording
                && since.elapsed() < CLIP
            {
                let time = since.elapsed();
                // A dropped frame only shortens the evidence.
                if let Ok(data) = capture::frame(&mut self.bridge, &self.studio, "RbxVerifyClip") {
                    fs::write(dir.path().join(format!("{}.img", times.len())), data)?;
                    times.push(time);
                }
                continue;
            }
            if begun.elapsed() > Duration::from_secs(self.limit + 10) {
                return Err(Stop::Timeout("The scenario stopped responding."));
            }
            self.bridge.pause(TICK)?;
        }
    }

    fn serve(
        &mut self,
        request: &Value,
        recording: &mut Option<Recording>,
    ) -> probe::Result<Value> {
        match request["op"].as_str().unwrap_or_default() {
            "click" => self.input(
                "user_mouse_input",
                json!([{"action":"moveTo","x":request["x"],"y":request["y"]},
                    {"action":"wait","wait_time_ms":60},
                    {"action":"mouseButtonClick","mouse_button":"left"}]),
            ),
            "key" => self.input(
                "user_keyboard_input",
                json!([{"action":"keyPress","key_code":request["key"]}]),
            ),
            "pad" => self.input(
                "user_keyboard_input",
                json!([{"action":"keyDown","key_code":request["key"]},
                    {"action":"wait","wait_time_ms":request["hold"]},
                    {"action":"keyUp","key_code":request["key"]},
                    {"action":"wait","wait_time_ms":50}]),
            ),
            "locate" => {
                self.area = screen::locate()
                    .inspect_err(|e| eprintln!("smooth video unavailable: {e:#}"))
                    .ok()
                    .filter(|area| area.shows(&request["size"]));
                Ok(json!(self.area.is_some()))
            }
            "capture" => {
                let data = capture::frame(&mut self.bridge, &self.studio, "RbxVerifyShot")?;
                self.media.push(Media::Frame(data));
                Ok(json!((self.media.len() - 1).to_string()))
            }
            "begin_video" => {
                let dir = tempfile::tempdir_in(&self.dir)?;
                let window = self.area.take().and_then(|area| {
                    Recorder::start(&area, &dir.path().join(RECORDING), CLIP)
                        .inspect_err(|e| eprintln!("smooth video unavailable: {e:#}"))
                        .ok()
                });
                *recording = Some(match window {
                    Some(recorder) => Recording::Window(recorder, dir),
                    None => Recording::Bridge(Instant::now(), dir, vec![]),
                });
                Ok(json!("recording"))
            }
            "end_video" => {
                let clip = match recording.take().ok_or("no recording")? {
                    _ if request["discard"] == true => return Err("discarded".into()),
                    Recording::Window(recorder, dir) => {
                        recorder.stop()?;
                        Media::Recorded(dir)
                    }
                    Recording::Bridge(_, _, times) if times.len() < 2 => {
                        return Err("too few frames".into());
                    }
                    Recording::Bridge(since, dir, times) => {
                        Media::Clip(dir, times, since.elapsed().min(CLIP))
                    }
                };
                self.media.push(clip);
                Ok(json!((self.media.len() - 1).to_string()))
            }
            other => Err(format!("unknown host request {other}").into()),
        }
    }

    fn input(&mut self, tool: &str, actions: Value) -> probe::Result<Value> {
        let arguments =
            json!({"studio_id":self.studio,"datamodel_type":"Client","actions":actions});
        self.tool(tool, arguments)?;
        Ok(json!(true))
    }

    fn tool(&mut self, name: &str, arguments: Value) -> probe::Result<String> {
        let reply = self
            .bridge
            .request("tools/call", json!({"name":name,"arguments":arguments}))?;
        let text = reply["content"][0]["text"].as_str();
        if reply.get("isError").is_some_and(|v| v != false) {
            let text = text.unwrap_or("Studio rejected the action");
            return Err(text.chars().take(240).collect::<String>().into());
        }
        Ok(text.unwrap_or_default().into())
    }

    /// End only a session whose server still holds this run ID, then confirm Edit.
    fn finish(&mut self, id: &str) -> &'static str {
        if self.phase == Phase::Idle {
            return "not_required";
        }
        self.bridge.begin_cleanup(CLEANUP_SECS);
        let start = Instant::now();
        let mut sent = false;
        let mut gone = None;
        while start.elapsed() < Duration::from_secs(CLEANUP_SECS - 1) {
            match self.mode() {
                // A start cancelled early can still open Play a moment later.
                Ok((mode, _))
                    if mode == "Edit"
                        && (self.phase == Phase::Playing
                            || start.elapsed() > Duration::from_secs(CLEANUP_SECS - 5)) =>
                {
                    return "ended";
                }
                Ok((mode, _)) if mode == "gone" => {
                    // Keep asking for a while, giving up would strand the playtest.
                    if gone.get_or_insert_with(Instant::now).elapsed() > RECONNECT {
                        return "unconfirmed";
                    }
                }
                Ok((_, true)) if !sent => {
                    // The call may not answer because it ends its own server.
                    match self.command("Server", json!({"op":"finish","id":id}), "") {
                        Ok(reply) if reply["foreign"] == true => return "left_alone",
                        Ok(_) => sent = true,
                        Err(_) => {}
                    }
                }
                Ok(_) => gone = None,
                Err(e) if unanswered(e.as_ref()) => {}
                Err(_) => return "unconfirmed",
            }
            if self.bridge.pause(TICK * 3).is_err() {
                break;
            }
        }
        "unconfirmed"
    }

    fn keep(&mut self, report: &mut Value, index: usize, scenario: &str) -> Result<()> {
        if !report["media_request"].is_object() {
            return Ok(());
        }
        let job = report["job_id"].as_str().unwrap().to_owned();
        let points = report["checks"][index]["checkpoints"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for point in points {
            let video = point["kind"] == "video";
            if video && report["media_request"]["video"] != true {
                continue;
            }
            let number = report["artifacts"].as_array().unwrap().len();
            let ext = if video { "mp4" } else { "png" };
            let path = self.dir.join(format!("{job}.{number}.{ext}"));
            let media = point["mediaId"]
                .as_str()
                .and_then(|id| id.parse::<usize>().ok())
                .and_then(|i| self.media.get(i));
            let source = media.map(|m| match m {
                Media::Recorded(_) => "studio_window",
                _ => "studio_bridge",
            });
            let saved = media
                .context("capture_unavailable")
                .and_then(|m| store(m, &path));
            let mut artifact = json!({"kind":point["kind"],"scenario":scenario,
                "checkpoint":point["name"],"caption":point["caption"],"context":point["context"],
                "assertions":evidence(&point["assertions"])});
            if !video && point["visual"].is_object() {
                artifact["visual"] = point["visual"].clone();
                // Studio itself named the device that was active at the checkpoint.
                let wanted = report["checks"][index]["device"]["id"].as_str();
                let emulated = wanted.is_some_and(|id| point["visual"]["device"] == id);
                artifact["visual"]["backend"] = json!(if emulated { "emulator" } else { "client" });
            }
            if video {
                artifact["source"] = json!(source);
            }
            match saved {
                Ok(()) => {
                    artifact["status"] = json!("available");
                    artifact["path"] = json!(path);
                    report["media_request"]["status"] = json!("captured");
                    report["media_request"]
                        .as_object_mut()
                        .unwrap()
                        .remove("reason");
                }
                Err(e) => {
                    artifact["status"] = json!("unavailable");
                    artifact["reason"] = json!(format!("{e:#}"));
                }
            }
            report["artifacts"].as_array_mut().unwrap().push(artifact);
        }
        Ok(())
    }
}

fn harmless(issues: &Value) -> bool {
    issues.as_array().is_some_and(|list| {
        list.iter()
            .all(|i| i["kind"] == "changed" && i["trailing_whitespace_only"] == true)
    })
}

// Luau drops nil fields, so restore them for the evidence contract.
fn evidence(assertions: &Value) -> Vec<Value> {
    assertions
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            json!({"name":a["name"],"expected":a["expected"],
            "actual":a["actual"],"passed":a["passed"]})
        })
        .collect()
}

fn store(media: &Media, dest: &Path) -> Result<()> {
    match media {
        Media::Frame(data) => {
            let tmp = tempfile::tempdir_in(dest.parent().unwrap())?;
            fs::write(tmp.path().join("0.img"), data)?;
            capture::encode(tmp.path(), &["-i", "0.img", "-frames:v", "1", "0.png"])?;
            capture::save(&fs::read(tmp.path().join("0.png"))?, dest)
        }
        Media::Recorded(dir) => capture::save(&fs::read(dir.path().join(RECORDING))?, dest),
        Media::Clip(dir, times, length) => {
            capture::clip(dir.path(), times, *length, "clip.mp4")?;
            capture::save(&fs::read(dir.path().join("clip.mp4"))?, dest)
        }
    }
}

// Line 1 of the chunk is line 1 of the scenario, so assertion lines stay exact.
pub fn bundle(source: &str) -> String {
    format!(
        "local function scenario() {source}\nend\nlocal function harness()\n{}\nend\nlocal function bundle() return scenario, harness() end\n",
        include_str!("harness.luau")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the standalone Luau interpreter on PATH"]
    fn run_generated_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let chunk = bundle(
            r#"return {
    setup = function(t) t:defer(function() t.fixture.cleaned = true end) end,
    server = function(t)
        t:expect("value", 42, 42)
        t:checkpoint("ready")
    end,
}"#,
        );
        let chunk = format!(
            "{chunk}return function(env) local load, harness = bundle() return harness(env, load) end"
        );
        fs::write(dir.path().join("scenario.luau"), chunk).unwrap();
        fs::write(
            dir.path().join("run.luau"),
            r#"
local run = require("./scenario")
local fixture = {}
local result = run({
    job = "job", session = "session", scenario = "example", context = "server",
    fixture = fixture, clock = os.clock, deadline = os.clock() + 1,
    cancelled = function() return false end, errors = function() return {} end,
})
assert(result.status == "passed" and fixture.cleaned)
assert(result.assertions[1].line == 4 and result.checkpoints[1].name == "ready")
"#,
        )
        .unwrap();
        assert!(
            std::process::Command::new("luau")
                .current_dir(dir.path())
                .arg("run.luau")
                .status()
                .unwrap()
                .success()
        );
    }
}
