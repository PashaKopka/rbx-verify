//! Close a broken Studio and open the project's place again. Studio's own log
//! tells which place a process has open and whether it is still alive.
use crate::{
    CONFIG, Config, open,
    probe::{self, Bridge, Result},
};
use anyhow::Context;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

/// A working Studio writes a heartbeat about every 20 seconds. The wait is
/// longer, so one that just woke up with the computer can prove it is alive.
const LISTEN: Duration = Duration::from_secs(23);
const HEARTBEAT: &str = "onSessionHeartbeat";
const SILENT: Duration = Duration::from_secs(60);
/// With --force only the bridge needs time to find Studio.
const GLANCE: Duration = Duration::from_secs(8);
const REPLY: Duration = Duration::from_secs(5);
const EXIT: Duration = Duration::from_secs(5);

const BUSY: &str = "Studio does not answer, but it is still running. It may be loading, waiting \
     in a dialog or signed out. If it stays like this, run it again with --force.";

/// The log a Studio process is writing, as its open file. The name it has there
/// may exist only inside Vinegar's sandbox.
fn log(pid: &str) -> Option<PathBuf> {
    fs::read_dir(format!("/proc/{pid}/fd"))
        .ok()?
        .flatten()
        .map(|fd| fd.path())
        .find(|fd| {
            let path = fs::read_link(fd).unwrap_or_default();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.contains("_Studio_") && name.ends_with("_last.log")
        })
}

/// What a Studio opened last: a place ID or the path of a local file.
fn opened(log: &str) -> Option<&str> {
    let (_, rest) = log.rsplit_once("open place (identifier = ")?;
    Some(rest.split_once(") [start]")?.0)
}

/// Signed in and still on the start page, so there is nothing to lose. Studio
/// names everything it opens, also templates and local files.
fn empty(log: &str) -> bool {
    !log.to_lowercase().contains("open place") && log.contains("login [end][success]")
}

/// Processes with this place open, then those with nothing open.
fn find(place: u64) -> Result<(Vec<String>, Vec<String>)> {
    let place = place.to_string();
    let (mut ours, mut idle) = (vec![], vec![]);
    for pid in open::processes()? {
        let Some(text) = log(&pid).and_then(|path| fs::read(path).ok()) else {
            continue;
        };
        let text = String::from_utf8_lossy(&text);
        if opened(&text) == Some(&place) {
            ours.push(pid);
        } else if empty(&text) {
            idle.push(pid);
        }
    }
    Ok((ours, idle))
}

/// Seconds between the last heartbeat and the last line. A frozen Studio still
/// logs some background work, but no heartbeats.
fn quiet_tail(log: &str) -> f64 {
    let time = |line: &str| line.split(',').nth(1)?.parse::<f64>().ok();
    let last = log.lines().rev().find_map(time);
    let mut beats = log.lines().rev().filter(|l| l.contains(HEARTBEAT));
    match (last, beats.find_map(time)) {
        (Some(last), Some(beat)) => (last - beat).max(0.0),
        _ => 0.0,
    }
}

fn silent(pid: &str) -> bool {
    let Some(path) = log(pid) else {
        return false;
    };
    let written = fs::metadata(&path).and_then(|file| file.modified()).ok();
    let age = written.and_then(|time| SystemTime::now().duration_since(time).ok());
    let text = fs::read(&path).unwrap_or_default();
    let tail = quiet_tail(&String::from_utf8_lossy(&text));
    age.is_some_and(|age| age.as_secs_f64() + tail > SILENT.as_secs_f64())
}

fn alive(pid: &str) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        // The name in brackets may contain anything.
        let state = stat.rsplit_once(") ").map_or("", |(_, rest)| rest);
        !state.starts_with(['Z', 'X'])
    })
}

/// The mode of the Studio that has the place open, if it answers. Without one,
/// a start page that answers counts as `Unavailable`.
fn answer(place: u64, bridge: &mut Bridge) -> Result<Option<String>> {
    probe::initialize(bridge)?;
    let list: Value = serde_json::from_str(&bridge.inspect(None)?)?;
    let studios = list["studios"].as_array().ok_or("invalid Studio list")?;
    let Some(studio) = studios.iter().find(|s| s["placeId"] == place) else {
        let ready = studios.iter().any(open::on_start_page);
        return Ok(ready.then(|| "Unavailable".into()));
    };
    // A listed Studio can still be frozen.
    bridge.inspect(Some(studio["id"].as_str().ok_or("missing Studio id")?))?;
    Ok(studio["mode"].as_str().map(str::to_owned))
}

fn listen(place: u64, bridge: &mut Bridge, limit: Duration) -> Result<Option<String>> {
    let start = Instant::now();
    let patience = bridge.patience.replace(REPLY);
    let mode = loop {
        if let Ok(Some(mode)) = answer(place, bridge) {
            break Some(mode);
        }
        if start.elapsed() > limit {
            break None;
        }
        bridge.pause(Duration::from_secs(1))?;
    };
    bridge.patience = patience;
    Ok(mode)
}

fn close(pid: &str, bridge: &Bridge) -> Result<()> {
    let id: i32 = pid.parse()?;
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        // SAFETY: kill has no memory effects. The caller just identified the process.
        unsafe { libc::kill(id, signal) };
        let start = Instant::now();
        while start.elapsed() < EXIT {
            if !alive(pid) {
                return Ok(());
            }
            bridge.pause(Duration::from_millis(100))?;
        }
    }
    Err(format!("Studio (process {pid}) could not be closed").into())
}

/// Returns 3 with a reason when Studio must not be closed.
fn replace(place: u64, force: bool, bridge: &mut Bridge, report: &mut Value) -> Result<u8> {
    let mode = listen(place, bridge, if force { GLANCE } else { LISTEN })?;
    let (mut ours, idle) = find(place)?;
    if mode.is_none() {
        // A frozen start page would block opening the place.
        ours.extend(idle.into_iter().filter(|pid| force || silent(pid)));
    }
    let reason = match mode.as_deref() {
        Some("Edit") if !force => {
            "Studio answers, so it was not restarted. If its picture is black or it is broken in \
             another way, run it again with --force."
        }
        Some("Edit") if ours.is_empty() => {
            "Cannot tell which Studio process has the place open. Close it by hand."
        }
        Some("Edit") => "",
        // Only the place is missing, and an empty Studio can take it.
        Some("Unavailable") if ours.is_empty() => "",
        Some("Unavailable") if !force && !ours.iter().all(|pid| silent(pid)) => BUSY,
        Some("Unavailable") => "",
        Some(_) => {
            "Studio answers and a playtest is running, so it was not restarted. A playtest left \
             by this tool ends by itself within a few minutes. Any other belongs to a person."
        }
        None if !force && !ours.iter().all(|pid| silent(pid)) => BUSY,
        None => "",
    };
    if !reason.is_empty() {
        report["error"] = json!(reason);
        return Ok(3);
    }
    if ours.is_empty() {
        return Ok(0);
    }
    // The old bridge would keep the old Wine server.
    bridge.hang_up();
    for pid in &ours {
        eprintln!("closing Studio, process {pid}");
        close(pid, bridge)?;
    }
    report["closed"] = json!(ours);
    open::again(bridge, report)?;
    Ok(0)
}

pub fn run(report: &mut Value, wait: u64, force: bool, error_code: &mut u8) -> anyhow::Result<u8> {
    let raw = fs::read_to_string(CONFIG).context("read rbx-verify.toml in the project root")?;
    let config: Config = toml::from_str(&raw)?;
    let place = config.studio.context("missing [studio]")?.place()?;
    report["expected_place"] = json!(place);
    report["pid"] = json!(std::process::id());
    report["acquired"] = json!(false);
    which::which("roblox-studio-mcp").context("missing roblox-studio-mcp")?;
    *error_code = 6;
    probe::inspect(
        place,
        wait,
        open::BUDGET + 60,
        report,
        |lease, deadline, cancel, report| {
            let mut bridge = open::bridge(lease, deadline, cancel, true, report)?;
            if report["studio_opened"].is_null() {
                let code = replace(place, force, &mut bridge, report)?;
                if code != 0 {
                    return Ok(code);
                }
            }
            open::place(place, &mut bridge, report)?;
            if listen(place, &mut bridge, LISTEN)?.as_deref() != Some("Edit") {
                return Err("Studio opened the place but does not answer".into());
            }
            Ok(0)
        },
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_opened_place_counts() {
        let line = |id: &str| format!("x [FLog] open place (identifier = {id}) [start]\n");
        assert_eq!(opened(&(line("7") + &line("42") + "more")), Some("42"));
        assert_eq!(opened(&line("Z:/a (1).rbxl")), Some("Z:/a (1).rbxl"));
        assert_eq!(opened("nothing"), None);
        let page = "x login [end][success]\n";
        assert!(empty(page));
        assert!(!empty("x login (automatic) [start]\n"));
        assert!(!empty(&(page.to_owned() + &line("Z:/a.rbxl"))));
    }

    #[test]
    fn background_lines_do_not_hide_missing_heartbeats() {
        let log = "a,10.5,1 onSessionHeartbeat\na,100.5,1 settings\nno time\n";
        assert_eq!(quiet_tail(log), 90.0);
        assert_eq!(quiet_tail("a,10.5,1 settings\n"), 0.0);
    }
}
