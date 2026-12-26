mod capture;
mod cloud;
mod device;
mod fingerprint;
mod focus;
mod live;
mod media;
mod open;
mod probe;
mod report;
mod restart;
mod runner;
mod screen;
mod setup;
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
const ABOUT: &str = "Test Roblox changes in a real Studio playtest";
const LONG_ABOUT: &str = "\
Test Roblox changes in a real Studio playtest and keep screenshots and videos as
proof. Made for coding agents.

Run it from the root of a Roblox project that has an rbx-verify.toml. Studio and
the place are opened when they are closed. The command starts its own playtest
and ends it. A playtest started by a person is never touched.";
const AFTER: &str = "\
Start with `rbx-verify doctor`. Use `rbx-verify help COMMAND` for details and
`man rbx-verify` for the full manual.";
const AFTER_LONG: &str = "\
Examples:
  rbx-verify doctor                                   What is still missing here?
  rbx-verify init --place 123456789                   Set a project up
  rbx-verify verify shop --screenshots --json         Check a change
  rbx-verify verify shop --video --device phone,tablet --json
  rbx-verify verify-sources                           Is Studio in sync with disk?
  rbx-verify screenshot JOB_ID shop-open              Find a picture again
  rbx-verify restart --json                           Replace a frozen Studio

Exit codes:
  0 passed    1 failed   2 bad setup         3 blocked, nothing proven
  4 stale     5 timeout  6 Studio or tool    130 cancelled

`man rbx-verify` explains the configuration, how to write scenarios, devices and
the JSON report.";

#[derive(Parser)]
#[command(version, about = ABOUT, long_about = LONG_ABOUT, after_help = AFTER, after_long_help = AFTER_LONG)]
struct Cli {
    /// Print one JSON object on stdout. Progress goes to stderr
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Option<Action>,
}
#[derive(Subcommand)]
enum Action {
    /// Check what this computer and this project still need
    ///
    /// Lists every tool and every part of the project setup with the way to fix
    /// what is missing. It never contacts Studio. Exit 0 means nothing required
    /// is missing, 2 that something is.
    Doctor,
    /// Create a starter rbx-verify.toml without overwriting an existing one
    ///
    /// Folders named after Roblox services are mapped automatically. Check the
    /// result and follow the comments in the file.
    Init {
        /// The published place ID, from the game's URL or Studio's game settings
        #[arg(long, value_name = "ID", value_parser = clap::value_parser!(u64).range(1..))]
        place: Option<u64>,
    },
    /// Run local checks only. Never contacts Studio
    ///
    /// Runs the commands under [checks], such as an analyzer or unit tests.
    Check {
        /// Names from [checks]. The defaults run without any
        names: Vec<String>,
    },
    /// Check a change completely: local checks, then a playtest with evidence
    ///
    /// The command to run after every change. It runs the local checks, opens
    /// Studio if needed, compares Studio's scripts with the disk, plays the
    /// scenarios and returns Markdown to paste into the reply.
    Verify {
        /// A name from [live] scenarios. All of them run without one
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
        /// Judge only this profile from [visual.profiles]
        #[arg(long, requires = "visual")]
        viewport: Option<String>,
        /// Run on simulated devices: phone, tablet, console, controller, desktop or a Studio device ID
        #[arg(long, value_delimiter = ',')]
        device: Vec<String>,
        /// Maximum time waiting for shared Studio access
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
        wait_secs: u64,
        /// Do not open Studio or the place when they are closed
        #[arg(long)]
        no_open: bool,
    },
    /// Play scenarios without the local checks
    ///
    /// Like verify, but it needs no [checks] and missing pictures do not block
    /// the result.
    Test {
        /// A name from [live] scenarios. All of them run without one
        scenario: Option<String>,
        #[command(flatten)]
        visual: visual::Options,
        /// Run on simulated devices: phone, tablet, console, controller, desktop or a Studio device ID
        #[arg(long, value_delimiter = ',')]
        device: Vec<String>,
        /// Save a screenshot at every checkpoint
        #[arg(long)]
        screenshots: bool,
        /// Request a short clip with checkpoint screenshots as fallback
        #[arg(long)]
        video: bool,
        /// Maximum time waiting for shared Studio access
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
        wait_secs: u64,
        /// Do not open Studio or the place when they are closed
        #[arg(long)]
        no_open: bool,
    },
    /// Take a picture of a playtest someone else is running
    ///
    /// It only watches. It never sends input and never starts or stops Play.
    Capture {
        /// The published place ID
        place: u64,
        /// Also encode a silent gameplay clip
        #[arg(long, value_parser=clap::value_parser!(u64).range(1..=10))]
        seconds: Option<u64>,
    },
    /// Find a screenshot or video of an earlier job
    Screenshot {
        /// The job_id from the report
        id: String,
        /// The name given to t:checkpoint or t:video
        checkpoint: String,
        /// Needed when several scenarios used the name, for example shop@phone
        #[arg(long)]
        scenario: Option<String>,
        /// Look for a video instead of a screenshot
        #[arg(long)]
        video: bool,
    },
    /// Show the latest job of this project and whether it is still current
    Status,
    /// Show the full report of an earlier job
    Logs {
        /// The job_id from the report
        id: String,
    },
    /// Compare Studio's scripts with the files on disk
    ///
    /// Reads only. It lists every difference and never syncs or saves.
    VerifySources {
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
        wait_secs: u64,
        /// Do not open Studio or the place when they are closed
        #[arg(long)]
        no_open: bool,
        /// Time for the comparison itself
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..))]
        timeout_secs: u64,
    },
    /// Close a frozen or black Studio and open the place again
    ///
    /// Waits until no other agent uses Studio. It closes only the Studio that has
    /// this project's place open, and only if that Studio is frozen. Unsaved
    /// changes in a place without Team Create are lost.
    Restart {
        /// Also close a Studio that still runs, such as one with a black picture. Never during a playtest
        #[arg(long)]
        force: bool,
        /// Maximum time waiting for shared Studio access
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
        wait_secs: u64,
    },
    /// Test server code on Roblox's servers. Only when the user asked for it
    Cloud {
        #[command(subcommand)]
        action: CloudAction,
    },
    /// Show what the Studio bridge offers, for debugging this tool
    Probe {
        /// The published place ID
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
        /// A file name in verification/ without .luau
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
    let mut restart_request = None;
    let names = match action {
        Some(Action::Init { place }) => {
            let text = setup::template(Path::new("."), place);
            fs::File::create_new(CONFIG)
                .with_context(|| format!("create {CONFIG}"))?
                .write_all(text.as_bytes())?;
            return Ok((0, json!({"version":1,"status":"initialized","path":CONFIG})));
        }
        Some(Action::Doctor) => return Ok(setup::doctor()),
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
            no_open,
        }) => {
            verification = Some((wait_secs, timeout_secs, !no_open));
            vec![]
        }
        Some(Action::Restart { force, wait_secs }) => {
            restart_request = Some((wait_secs, force));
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
            no_open,
        }) => {
            let request = live::Request {
                scenario,
                devices: device,
                wait: wait_secs,
                verify: false,
                open: !no_open,
            };
            live_test = Some((request, screenshots, video, visual));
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
            no_open,
        }) => {
            let options = visual::Options::request(visual, viewport);
            let request = live::Request {
                scenario,
                devices: device,
                wait: wait_secs,
                verify: true,
                open: !no_open,
            };
            live_test = Some((request, screenshots, video, options));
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
    } else if let Some((wait, force)) = restart_request {
        // A forced restart is a decision for one moment, so it is not repeated.
        report["rerun"] = json!(["rbx-verify", "restart"]);
        report["evidence"] = json!("none");
        restart::run(&mut report, wait, force, &mut error_code)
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
    } else if let Some((request, screenshots, video, visual)) = live_test {
        report["rerun"] = json!(["rbx-verify", if request.verify { "verify" } else { "test" }]);
        if let Some(name) = &request.scenario {
            report["rerun"].as_array_mut().unwrap().push(json!(name));
        }
        if !request.devices.is_empty() {
            let args = report["rerun"].as_array_mut().unwrap();
            args.extend([json!("--device"), json!(request.devices.join(","))]);
        }
        report["evidence"] = json!("none");
        if visual.visual {
            visual.record(&mut report);
        }
        if screenshots || video || visual.live() {
            media::request(&mut report, screenshots || visual.live(), video);
        }
        live::prepare(&mut report, &request, &visual, &mut error_code)
    } else if let Some((wait, timeout, open)) = verification {
        report["rerun"] = json!([
            "rbx-verify",
            "verify-sources",
            "--wait-secs",
            wait.to_string(),
            "--timeout-secs",
            timeout.to_string()
        ]);
        report["evidence"] = json!("studio_edit");
        sources::run(&mut report, wait, timeout, open, &mut error_code)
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
    } else if r["computer"].is_array() {
        setup::print(&r);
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn missing(cmd: &clap::Command, manual: &str, out: &mut Vec<String>) {
        for arg in cmd.get_arguments().filter_map(|a| a.get_long()) {
            if !matches!(arg, "help" | "version") && !manual.contains(&format!("--{arg}")) {
                out.push(format!("{} --{arg}", cmd.get_name()));
            }
        }
        for sub in cmd.get_subcommands() {
            if !manual.contains(&format!("\n.B {}", sub.get_name())) && sub.get_name() != "run" {
                out.push(sub.get_name().to_owned());
            }
            missing(sub, manual, out);
        }
    }

    #[test]
    fn the_manual_covers_every_command_and_option() {
        Cli::command().debug_assert();
        let manual = include_str!("../man/rbx-verify.1").replace("\\-", "-");
        let mut out = vec![];
        missing(&Cli::command(), &manual, &mut out);
        assert!(out.is_empty(), "missing in man/rbx-verify.1: {out:?}");
    }
}
