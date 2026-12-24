mod capture;
mod cloud;
mod device;
mod fingerprint;
mod live;
mod media;
mod probe;
mod report;
mod runner;
mod screen;
mod sources;
mod studio;
mod summary;
mod visual;
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use fingerprint::Snapshot;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::AtomicBool,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const CONFIG: &str = "rbx-verify.toml";

#[derive(Parser)]
#[command(version, about = "Run trusted local project checks")]
struct Cli {
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Option<Action>,
}
#[derive(Subcommand)]
enum Action {
    /// Create a starter configuration without overwriting existing files
    Init,
    /// Run named checks or the configured defaults
    Check { names: Vec<String> },
    /// Verify an edit end to end: local checks, Studio sources, owned Play, evidence
    Verify {
        scenario: Option<String>,
        /// Capture named checkpoints. Missing ones block the verdict
        #[arg(long)]
        screenshots: bool,
        /// Also record short clips. A missing clip is a warning
        #[arg(long)]
        video: bool,
        /// Check declared visual rules against the observed layout
        #[arg(long)]
        visual: bool,
        #[arg(long, requires = "visual")]
        viewport: Option<String>,
        /// Run on simulated devices: phone, tablet, console, controller, desktop or a Studio device ID
        #[arg(long, value_delimiter = ',')]
        device: Vec<String>,
        /// Maximum time waiting for shared Studio access
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
        wait_secs: u64,
    },
    /// Run live scenarios in a playtest started and ended by this command
    Test {
        scenario: Option<String>,
        #[command(flatten)]
        visual: visual::Options,
        /// Run on simulated devices: phone, tablet, console, controller, desktop or a Studio device ID
        #[arg(long, value_delimiter = ',')]
        device: Vec<String>,
        #[arg(long)]
        screenshots: bool,
        /// Request a short clip with checkpoint screenshots as fallback
        #[arg(long)]
        video: bool,
        /// Maximum time waiting for shared Studio access
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
        wait_secs: u64,
    },
    /// Record the visible Client of an existing playtest without controlling Play
    Capture {
        place: u64,
        /// Also encode a silent gameplay clip
        #[arg(long, value_parser=clap::value_parser!(u64).range(1..=10))]
        seconds: Option<u64>,
    },
    /// Show retained checkpoint evidence without contacting Studio
    Screenshot {
        id: String,
        checkpoint: String,
        #[arg(long)]
        scenario: Option<String>,
        #[arg(long)]
        video: bool,
    },
    /// Show the latest completed job for this directory
    Status,
    /// Read a retained job report
    Logs { id: String },
    /// Compare mapped disk scripts with the existing Studio in Edit mode
    VerifySources {
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
        wait_secs: u64,
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..))]
        timeout_secs: u64,
    },
    /// Optional server checks in a private test experience. Never automatic
    Cloud {
        #[command(subcommand)]
        action: CloudAction,
    },
    /// Explicit read-only Studio diagnostic
    Probe {
        place: u64,
        /// Maximum time waiting for shared Studio access
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
        wait_secs: u64,
        /// Total read-only bridge inspection budget
        #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..))]
        timeout_secs: u64,
    },
}
#[derive(Subcommand)]
enum CloudAction {
    /// Run one scenario against an already saved place version
    Run {
        scenario: String,
        /// Exact place version to test. The latest version is never assumed
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        version: u64,
        /// Authorize this one run to send code to Roblox
        #[arg(long)]
        allow_cloud: bool,
        /// Maximum time for throttling and for Roblox's own queue
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..=3600))]
        wait_secs: u64,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    inputs: Vec<PathBuf>,
    defaults: Option<Vec<String>>,
    timeout_secs: Option<u64>,
    studio: Option<sources::Settings>,
    live: Option<live::Settings>,
    visual: Option<visual::Settings>,
    cloud: Option<cloud::Settings>,
    #[serde(default)]
    checks: BTreeMap<String, Check>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    command: Vec<String>,
    timeout_secs: Option<u64>,
}

fn status(code: u8) -> &'static str {
    match code {
        0 => "passed",
        1 => "failed",
        2 => "config_error",
        3 => "blocked",
        4 => "stale",
        5 => "timeout",
        130 => "cancelled",
        _ => "infrastructure_error",
    }
}
/// A validated local check, ready to run.
struct Planned {
    name: String,
    command: Vec<String>,
    timeout: u64,
    found: bool,
}
impl Config {
    fn plan_checks(&self, names: Vec<String>) -> Result<Vec<Planned>> {
        let names = if names.is_empty() {
            self.defaults
                .clone()
                .unwrap_or_else(|| self.checks.keys().cloned().collect())
        } else {
            names
        };
        ensure!(!names.is_empty(), "no checks selected");
        let mut plan = Vec::new();
        for name in names {
            let spec = self
                .checks
                .get(&name)
                .with_context(|| format!("unknown check {name}"))?;
            let timeout = spec.timeout_secs.or(self.timeout_secs).unwrap_or(120);
            ensure!(
                timeout > 0
                    && !name.is_empty()
                    && spec.command.first().is_some_and(|s| !s.is_empty()),
                "invalid check {name}"
            );
            let mut command = spec.command.clone();
            let executable = which::which(&command[0]);
            if let Ok(path) = &executable {
                command[0] = path.to_str().context("non-UTF8 executable")?.to_owned()
            }
            plan.push(Planned {
                name,
                command,
                timeout,
                found: executable.is_ok(),
            });
        }
        Ok(plan)
    }
}

fn run_checks(plan: Vec<Planned>, runtime: &Path, cancel: &AtomicBool) -> (u8, Vec<Value>) {
    let mut code = 0;
    let mut results = vec![];
    for item in plan {
        let start = Instant::now();
        eprintln!("checking {}", item.name);
        let (rc, mut details) = if code == 130 {
            (130, json!({"skip_reason":"cancelled"}))
        } else if !item.found {
            (
                2,
                json!({"error":format!("missing executable: {}",item.command[0]),"skip_reason":"missing_tool"}),
            )
        } else {
            runner::run(runtime, &item.command, item.timeout, cancel)
                .unwrap_or_else(|e| (6, json!({"error":e.to_string()})))
        };
        details["name"] = json!(item.name);
        details["command"] = json!(item.command);
        details["duration_ms"] = json!(start.elapsed().as_millis());
        details["status"] = json!(if !item.found && rc == 2 {
            "missing_tool"
        } else {
            status(rc)
        });
        details["expected"] = json!(0);
        details["actual"] = details["exit"].clone();
        details["diagnostics"] = diagnostics(&details);
        results.push(details);
        code = code.max(rc);
    }
    (code, results)
}

fn check(report: &mut Value, names: Vec<String>, error_code: &mut u8) -> Result<u8> {
    let raw = fs::read_to_string(CONFIG).context("read rbx-verify.toml in the project root")?;
    let mut config: Config = toml::from_str(&raw)?;
    ensure!(!config.inputs.is_empty(), "inputs cannot be empty");
    config.inputs.push(CONFIG.into());
    let plan = config.plan_checks(names)?;
    *error_code = 6;
    let runtime = report::private_dir(true)?;
    let cancel = runner::setup()?;
    let mut snapshot = Snapshot::start()?;
    *error_code = 2;
    let hash = snapshot
        .hash(&config.inputs)
        .context("fingerprint configured inputs")?;
    *error_code = 6;
    report["inputs"] = json!(config.inputs);
    report["fingerprint"] = json!(hash);
    if fs::read(CONFIG)? != raw.as_bytes() {
        return Ok(4);
    }
    let (code, results) = run_checks(plan, &runtime, &cancel);
    report["checks"] = json!(results);
    let stale = Snapshot::default().hash(&config.inputs).ok().as_ref() != Some(&hash)
        || snapshot.changed()?;
    report["stale"] = json!(stale);
    Ok(if stale && code != 130 { 4 } else { code })
}
fn diagnostics(details: &Value) -> Value {
    let mut items = vec![];
    for stream in ["stderr", "stdout"] {
        for line in details[stream]["text"].as_str().unwrap_or_default().lines() {
            if let Some((file, rest)) = line.split_once(['(', ':'])
                && let Some(number) = rest
                    .split([',', ':', ')'])
                    .next()
                    .and_then(|n| n.parse::<u32>().ok())
            {
                items.push(json!({"file":file,"line":number,"message":line}));
            }
        }
    }
    json!(items)
}
fn execute(action: Option<Action>) -> Result<(u8, Value)> {
    let mut capture_request = None;
    let mut live_test = None;
    let mut verification = None;
    let mut cloud_request = None;
    let names = match action {
        Some(Action::Init) => {
            fs::File::create_new(CONFIG)?.write_all(b"inputs = [\"src\"]\ntimeout_secs = 120\ndefaults = [\"analyze\"]\n\n[checks.analyze]\ncommand = [\"luau-analyze\", \"src\"]\n")?;
            return Ok((0, json!({"version":1,"status":"initialized","path":CONFIG})));
        }
        Some(Action::Logs { id }) => {
            return Ok((0, report::read(&report::private_dir(false)?, Some(&id))?));
        }
        Some(Action::Status) => {
            let mut latest = report::read(&report::private_dir(false)?, None)?;
            if let Some(hash) = latest["fingerprint"].as_str() {
                let inputs: Vec<PathBuf> = serde_json::from_value(latest["inputs"].clone())?;
                if Snapshot::default().hash(&inputs).ok().as_deref() != Some(hash) {
                    latest["stale"] = json!(true);
                    latest["status"] = json!("stale");
                    latest["exit_code"] = json!(4);
                    // The saved summary still states the old verdict.
                    latest.as_object_mut().unwrap().remove("markdown");
                    return Ok((4, latest));
                }
            }
            return Ok((0, latest));
        }
        Some(Action::VerifySources {
            wait_secs,
            timeout_secs,
        }) => {
            verification = Some((wait_secs, timeout_secs));
            vec![]
        }
        Some(Action::Cloud {
            action:
                CloudAction::Run {
                    scenario,
                    version,
                    allow_cloud,
                    wait_secs,
                },
        }) => {
            cloud_request = Some(cloud::Request {
                scenario,
                version,
                allowed: allow_cloud,
                wait: wait_secs,
            });
            vec![]
        }
        Some(Action::Capture { place, seconds }) => {
            capture_request = Some((place, seconds));
            vec![]
        }
        Some(Action::Screenshot {
            id,
            checkpoint,
            scenario,
            video,
        }) => {
            return media::lookup(
                &report::private_dir(false)?,
                &id,
                &checkpoint,
                scenario.as_deref(),
                video,
            );
        }
        Some(Action::Test {
            scenario,
            screenshots,
            video,
            visual,
            device,
            wait_secs,
        }) => {
            live_test = Some((
                scenario,
                screenshots,
                video,
                visual,
                device,
                wait_secs,
                false,
            ));
            vec![]
        }
        Some(Action::Verify {
            scenario,
            screenshots,
            video,
            visual,
            viewport,
            device,
            wait_secs,
        }) => {
            let options = visual::Options::request(visual, viewport);
            live_test = Some((
                scenario,
                screenshots,
                video,
                options,
                device,
                wait_secs,
                true,
            ));
            vec![]
        }
        Some(Action::Check { names }) => names,
        None => vec![],
        Some(Action::Probe { .. }) => unreachable!(),
    };
    let start = Instant::now();
    let id = format!(
        "{}-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        std::process::id()
    );
    let path = report::private_dir(false)?.join(format!("{id}.json"));
    let mut rerun = vec!["rbx-verify".to_owned(), "check".to_owned()];
    rerun.extend(names.clone());
    let mut report = json!({"version":1,"job_id":id,"project":env::current_dir()?,"report_path":path,"evidence":"local","rerun":rerun,"checks":[],"artifacts":Vec::<report::Artifact>::new()});
    let mut error_code = 2;
    let result = if let Some((place, seconds)) = capture_request {
        error_code = 6;
        capture::run(&mut report, place, seconds)
    } else if let Some(request) = cloud_request {
        // The printed rerun leaves out --allow-cloud, which is granted per run.
        report["rerun"] = json!([
            "rbx-verify",
            "cloud",
            "run",
            request.scenario,
            "--version",
            request.version.to_string()
        ]);
        report["evidence"] = json!("none");
        cloud::run(&mut report, &request, &mut error_code)
    } else if let Some((scenario, screenshots, video, visual, devices, wait, verify)) = live_test {
        report["rerun"] = json!(["rbx-verify", if verify { "verify" } else { "test" }]);
        if let Some(name) = &scenario {
            report["rerun"].as_array_mut().unwrap().push(json!(name));
        }
        if !devices.is_empty() {
            let args = report["rerun"].as_array_mut().unwrap();
            args.extend([json!("--device"), json!(devices.join(","))]);
        }
        report["evidence"] = json!("none");
        if visual.visual {
            visual.record(&mut report);
        }
        if screenshots || video || visual.live() {
            media::request(&mut report, screenshots || visual.live(), video);
        }
        live::prepare(
            &mut report,
            scenario,
            &visual,
            &devices,
            wait,
            verify,
            &mut error_code,
        )
    } else if let Some((wait, timeout)) = verification {
        report["rerun"] = json!([
            "rbx-verify",
            "verify-sources",
            "--wait-secs",
            wait.to_string(),
            "--timeout-secs",
            timeout.to_string()
        ]);
        report["evidence"] = json!("studio_edit");
        sources::run(&mut report, wait, timeout, &mut error_code)
    } else {
        check(&mut report, names, &mut error_code)
    };
    let code = result.unwrap_or_else(|e| {
        report["error"] = json!(format!("{e:#}"));
        error_code
    });
    report["exit_code"] = json!(code);
    report["status"] = json!(status(code));
    report["duration_ms"] = json!(start.elapsed().as_millis());
    if report["rerun"][1] == "verify" {
        report["markdown"] = json!(summary::markdown(&report));
    }
    report::save(&path, &report)?;
    if (report.get("media_request").is_some() || report.get("source_job").is_some())
        && let Err(e) = media::prune(path.parent().unwrap())
    {
        eprintln!("media cleanup failed: {e}");
    }
    Ok((code, report))
}
fn main() -> ExitCode {
    let cli = Cli::try_parse().unwrap_or_else(|e| {
        if e.use_stderr() && env::args().any(|a| a == "--json") {
            println!(
                "{}",
                json!({"version":1,"status":"config_error","error":e.to_string()})
            );
            std::process::exit(2)
        }
        e.exit()
    });
    if let Some(Action::Probe {
        place,
        wait_secs,
        timeout_secs,
    }) = cli.action
    {
        return probe::main(place, wait_secs, timeout_secs);
    }
    let (code, r) = execute(cli.action).unwrap_or_else(|e| {
        (
            6,
            json!({"version":1,"status":status(6),"error":format!("{e:#}")}),
        )
    });
    if cli.json {
        println!("{r}")
    } else if r["rerun"][1] == "verify" && r["markdown"].is_string() {
        println!("{}", r["markdown"].as_str().unwrap());
    } else {
        println!(
            "{} {}",
            r["status"].as_str().unwrap_or_default(),
            r["job_id"].as_str().unwrap_or_default()
        );
        if let Some(e) = r["error"].as_str() {
            println!("{e}")
        }
        if let Some(reason) = r["media_request"]["reason"].as_str() {
            println!("  media unavailable ({reason})");
        }
        for a in r["artifacts"].as_array().into_iter().flatten() {
            if let Some(path) = a["path"].as_str() {
                println!("  {} {path}", a["checkpoint"]);
            }
        }
        for field in ["markdown", "caption", "path", "reason"] {
            if let Some(value) = r[field].as_str() {
                println!("{value}");
            }
        }
        if r["evidence"] == "studio_edit" {
            println!(
                "  place {} Studio {} fingerprint {}",
                r["expected_place"], r["studio_id"], r["fingerprint"]
            );
            if let Some(target) = r["target"].as_str() {
                println!("  {target}");
            }
            for issue in r["issues"].as_array().into_iter().flatten() {
                println!("  {issue}");
            }
        }
        if let Some(cloud) = r["cloud"].as_object() {
            println!(
                "  cloud universe {} place {} version {} submission {}",
                cloud["universe"], cloud["place"], cloud["version"], cloud["submission"]
            );
            for limit in r["limitations"].as_array().into_iter().flatten() {
                println!("  {}", limit.as_str().unwrap_or_default());
            }
        }
        if let Some(mode) = r["visual_mode"].as_str() {
            println!("  visual mode {mode}");
        }
        for c in r["checks"].as_array().into_iter().flatten() {
            println!(
                "  {} {}",
                c["name"].as_str().unwrap(),
                c["status"].as_str().unwrap()
            );
            if let Some(reason) = c["skip_reason"].as_str() {
                println!("    {reason}");
            }
            for issue in c["issues"].as_array().into_iter().flatten() {
                println!("    {issue}");
            }
            if let Some(path) = c["diff"].as_str() {
                println!("    diff {path}");
            }
            for v in [&c["error"], &c["stdout"]["text"], &c["stderr"]["text"]] {
                if let Some(s) = v.as_str().filter(|s| !s.is_empty()) {
                    println!("{s}")
                }
            }
        }
    }
    code.into()
}
