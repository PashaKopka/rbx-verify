//! Open Studio and the project's place when they are not open yet. A Studio
//! that has any other place open belongs to someone else and is left alone.
use crate::probe::{Bridge, NO_REPLY, Result, initialize};
use crate::studio::StudioLease;
use serde_json::{Value, json};
use std::{
    io::ErrorKind,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

/// Time one run may add for opening Studio. A first start can include an update.
pub const BUDGET: u64 = 240;
const APPEAR: Duration = Duration::from_secs(90);
/// Studio finds a new bridge about every 3 seconds once it has loaded.
const DISCOVER: Duration = Duration::from_secs(6);
const TICK: Duration = Duration::from_millis(500);
const APP: &str = "org.vinegarhq.Vinegar";
pub const BY_HAND: &str = "Open Roblox Studio with the project's place and run the command again.";

/// Studio processes of this machine. Only the program itself counts, not a
/// shell whose arguments mention it.
pub fn processes() -> Result<Vec<String>> {
    let out = Command::new("pgrep")
        .args(["-f", r"^[^ ]*RobloxStudioBeta\.exe"])
        .output()
        .map_err(|e| format!("cannot look for Studio with pgrep: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.split_whitespace().map(str::to_owned).collect())
}

/// Start another Studio and return once its process exists.
fn launch(bridge: Option<&Bridge>, cancelled: impl Fn() -> bool) -> Result<()> {
    let before = processes()?;
    eprintln!("opening Roblox Studio");
    let mut cmd = Command::new("flatpak");
    cmd.args(["run", APP])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid only detaches the child, so Studio outlives this command.
    unsafe {
        cmd.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        })
    };
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        ErrorKind::NotFound => format!("Studio is closed and flatpak is missing. {BY_HAND}"),
        _ => format!("cannot run flatpak: {e}"),
    })?;
    let start = Instant::now();
    while start.elapsed() < APPEAR {
        if cancelled() {
            return Err("cancelled".into());
        }
        if processes()?.iter().any(|p| !before.contains(p)) {
            return Ok(());
        }
        if child.try_wait()?.is_some_and(|s| !s.success()) {
            return Err(format!("Vinegar could not start Studio. {BY_HAND}").into());
        }
        match bridge {
            Some(bridge) => bridge.pause(TICK)?,
            None => std::thread::sleep(TICK),
        }
    }
    Err(format!(
        "Studio did not start within {} s. {BY_HAND}",
        APPEAR.as_secs()
    )
    .into())
}

/// Open the bridge. With `allowed`, Studio is started first when it is closed:
/// a bridge started before it would run in a second Wine server.
pub fn bridge(
    lease: StudioLease,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
    allowed: bool,
    report: &mut Value,
) -> Result<Bridge> {
    // Without pgrep nothing is known, so the bridge has to find out.
    if allowed && processes().is_ok_and(|p| p.is_empty()) {
        launch(None, || cancel.load(std::sync::atomic::Ordering::Relaxed))?;
        report["studio_opened"] = json!("studio");
    }
    let mut bridge = Bridge::open(lease, deadline, cancel)?;
    bridge.may_open = allowed;
    if report["studio_opened"].is_string() {
        revive(&mut bridge)?;
    }
    Ok(bridge)
}

/// Start Studio after a broken one was closed.
pub fn again(bridge: &mut Bridge, report: &mut Value) -> Result<()> {
    launch(Some(bridge), || false)?;
    report["studio_opened"] = json!("studio");
    revive(bridge)
}

/// A bridge can die right after a launch, because it attached to a helper of
/// the launcher that has already left. Keep the bridge if it still answers.
fn revive(bridge: &mut Bridge) -> Result<()> {
    let start = Instant::now();
    let patience = bridge.patience.replace(DISCOVER);
    let result = loop {
        let answer = initialize(bridge).and_then(|_| studios(bridge));
        if answer.is_ok() || start.elapsed() > DISCOVER * 5 {
            break answer;
        }
        bridge.pause(TICK * 2)?;
        // A failure shows up again in the next round.
        let _ = bridge.reconnect();
    };
    bridge.patience = patience;
    result.map(|_| ())
}

fn studios(bridge: &mut Bridge) -> Result<Vec<Value>> {
    let list: Value = serde_json::from_str(&bridge.inspect(None)?)?;
    Ok(list["studios"]
        .as_array()
        .ok_or("invalid Studio list")?
        .clone())
}

/// A Studio on its start page has no place, saved or not.
pub fn on_start_page(studio: &Value) -> bool {
    studio["mode"] == "Unavailable" && studio["placeId"].is_null() && studio["file"].is_null()
}

fn text(reply: &Value) -> String {
    let text = reply["content"][0]["text"].as_str().unwrap_or("no answer");
    text.chars().take(300).collect()
}

/// Make sure one Studio has the place open. Returns without a change if the
/// place is already open in any mode, so the usual checks decide what to say.
pub fn place(place: u64, bridge: &mut Bridge, report: &mut Value) -> Result<()> {
    let mut retried = false;
    let mut launched = report["studio_opened"] == "studio";
    let mut asked = false;
    // Studio died, and the bridge usually dies with it.
    let mut lost = false;
    let mut expected = processes()?.len();
    let mut waiting = Instant::now();
    loop {
        let list = if lost {
            vec![]
        } else {
            match studios(bridge) {
                Err(_) if launched && processes()?.is_empty() => vec![],
                list => list?,
            }
        };
        if list.iter().any(|s| s["placeId"] == place) {
            return Ok(());
        }
        let running = processes()?.len();
        let ready = list.iter().find(|s| on_start_page(s));
        if let Some(studio) = ready.filter(|_| !asked) {
            eprintln!("opening place {place}");
            asked = true;
            report["studio_opened"] = json!(if launched { "studio" } else { "place" });
            let patience = bridge.patience.replace(APPEAR);
            let reply = bridge.request(
                "tools/call",
                json!({"name":"open_place","arguments":{"studio_id":studio["id"],"place_id":place}}),
            );
            bridge.patience = patience;
            match reply {
                Ok(reply) if reply.get("isError").is_some_and(|v| v != false) => {
                    return Err(
                        format!("Studio could not open place {place}: {}", text(&reply)).into(),
                    );
                }
                Ok(_) => {}
                Err(_) if processes()?.len() < running => lost = true,
                Err(e) if e.to_string() == NO_REPLY => {}
                Err(e) => return Err(e),
            }
            waiting = Instant::now();
            continue;
        }
        // Start another Studio only if none can take the place, or ours died.
        // One that has not answered yet is still loading.
        let gone = lost || running < expected;
        let settled = waiting.elapsed() > DISCOVER;
        let crowded = !launched && !asked && !list.is_empty() && running <= list.len();
        if gone || settled && (running == 0 || crowded) {
            if (launched || gone) && std::mem::replace(&mut retried, true) {
                return Err(format!("Studio closed twice while opening. {BY_HAND}").into());
            }
            launch(Some(bridge), || false)?;
            revive(bridge)?;
            launched = true;
            asked = false;
            lost = false;
            expected = processes()?.len();
            report["studio_opened"] = json!("studio");
            waiting = Instant::now();
            continue;
        }
        if asked && waiting.elapsed() > DISCOVER * 5 {
            return Err(format!("Studio did not finish opening place {place}. {BY_HAND}").into());
        }
        if waiting.elapsed() > APPEAR {
            return Err(format!(
                "Studio is running but did not connect. Sign in to Studio, allow MCP servers in \
                 its Assistant settings and close any open dialog. {BY_HAND}"
            )
            .into());
        }
        bridge.pause(TICK)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_empty_studio_counts_as_the_start_page() {
        assert!(on_start_page(&json!({"id":"a","mode":"Unavailable"})));
        for other in [
            json!({"id":"a","mode":"Edit"}),
            json!({"id":"a","mode":"Unavailable","placeId":7}),
            json!({"id":"a","mode":"Unavailable","file":"/tmp/a.rbxl"}),
        ] {
            assert!(!on_start_page(&other), "{other}");
        }
    }
}
