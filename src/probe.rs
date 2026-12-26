//! Studio bridge transport and the read-only diagnostic.
use crate::studio::{self, POLL, StudioLease};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    os::fd::AsRawFd,
    process::{Child, Command, ExitCode, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const PROTOCOL: &str = "2025-06-18";
pub(crate) const TIMED_OUT: &str = "inspection timed out";
const NOT_ANSWERING: &str =
    "Studio is not answering. If it stays like this, run rbx-verify restart.";
/// A reply lost with a dropped Studio connection never arrives.
pub(crate) const NO_REPLY: &str = "Studio did not answer";

pub(crate) struct Bridge {
    _lease: StudioLease,
    child: Child,
    replies: Receiver<Value>,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
    id: u64,
    target: Option<Value>,
    /// The answer to the handshake, which a bridge gets only once.
    init: Option<Value>,
    cleaning: bool,
    /// Longest wait for one reply, for callers that can safely ask again.
    pub(crate) patience: Option<Duration>,
    /// Whether Studio and the place may be opened when they are not.
    pub(crate) may_open: bool,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start the bridge program and read its replies in the background.
fn connect() -> Result<(Child, Receiver<Value>)> {
    let mut child = Command::new("roblox-studio-mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let (tx, replies) = mpsc::sync_channel(2);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            let limit = 32 * 1024 * 1024;
            if !matches!(reader.by_ref().take(limit).read_line(&mut line),Ok(n) if n>0 && n<limit as usize)
            {
                break;
            }

            let Ok(msg) = serde_json::from_str(&line) else {
                break;
            };
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
    // A bridge which stops consuming requests must not pin the lease.
    let fd = child.stdin.as_ref().unwrap().as_raw_fd();
    // SAFETY: the live child stdin owns this newly created pipe.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        let error = std::io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(error.into());
    }
    Ok((child, replies))
}

impl Bridge {
    pub fn open(lease: StudioLease, deadline: Instant, cancel: Arc<AtomicBool>) -> Result<Self> {
        let (child, replies) = connect()?;
        Ok(Self {
            _lease: lease,
            child,
            replies,
            deadline,
            cancel,
            id: 0,
            target: None,
            init: None,
            cleaning: false,
            patience: None,
            may_open: false,
        })
    }

    /// End the bridge program and keep the lease.
    pub(crate) fn hang_up(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.init = None;
    }

    /// Replace the bridge program after Studio was restarted.
    pub(crate) fn reconnect(&mut self) -> Result<()> {
        self.hang_up();
        (self.child, self.replies) = connect()?;
        initialize(self)?;
        Ok(())
    }

    /// Bound the next phase of a longer live job.
    pub(crate) fn limit(&mut self, seconds: u64) {
        self.deadline = Instant::now() + Duration::from_secs(seconds);
        self.cleaning = false;
    }

    /// Let cleanup of an owned session finish after a cancellation or timeout.
    pub(crate) fn begin_cleanup(&mut self, seconds: u64) {
        self.limit(seconds);
        self.cleaning = true;
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(crate) fn pause(&self, duration: Duration) -> Result<()> {
        let end = Instant::now() + duration;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            std::thread::sleep(self.remaining()?.min(left).min(POLL));
        }
        Ok(())
    }

    fn remaining(&self) -> Result<Duration> {
        if self.cancelled() && !self.cleaning {
            return Err("cancelled".into());
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| TIMED_OUT.into())
    }

    fn send(&mut self, msg: Value) -> Result<()> {
        let line = format!("{msg}\n");
        let mut bytes = line.as_bytes();
        while !bytes.is_empty() {
            let remaining = self.remaining()?;
            let pipe = self.child.stdin.as_mut().ok_or("the bridge has ended")?;
            match pipe.write(bytes) {
                Ok(0) => return Err("bridge pipe closed".into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(remaining.min(POLL))
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    pub(crate) fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))?;
        let sent = Instant::now();
        loop {
            let msg = match self.replies.recv_timeout(self.remaining()?.min(POLL)) {
                Ok(msg) => msg,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.patience.is_some_and(|limit| sent.elapsed() > limit) {
                        return Err(NO_REPLY.into());
                    }
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if msg["jsonrpc"] != "2.0" {
                return Err("invalid JSON-RPC response".into());
            }
            if msg.get("id").is_none() && msg["method"].is_string() {
                continue;
            }
            // A cancelled or timed out request may still answer during cleanup.
            if msg["id"].as_u64().is_some_and(|id| id < self.id) {
                continue;
            }
            if msg["id"] != self.id || msg.get("error").is_some() || !msg["result"].is_object() {
                return Err(format!("invalid or failed {method} reply").into());
            }
            return Ok(msg["result"].clone());
        }
    }

    pub(crate) fn inspect(&mut self, studio: Option<&str>) -> Result<String> {
        let params = match studio {
            None => json!({"name":"list_roblox_studios","arguments":{}}),
            Some(id) => json!({"name":"get_studio_state","arguments":{"studio_id":id}}),
        };
        let reply = self.request("tools/call", params)?;
        if reply.get("isError").is_some_and(|v| v != false) {
            return Err(NOT_ANSWERING.into());
        }
        Ok(reply["content"][0]["text"]
            .as_str()
            .ok_or("missing Studio reply")?
            .to_owned())
    }
}

pub(crate) fn initialize(bridge: &mut Bridge) -> Result<Value> {
    if let Some(init) = &bridge.init {
        return Ok(init.clone());
    }
    let init = bridge.request(
        "initialize",
        json!({"protocolVersion":PROTOCOL,"capabilities":{},
        "clientInfo":{"name":"rbx-verify","version":env!("CARGO_PKG_VERSION")}}),
    )?;
    if init["protocolVersion"] != PROTOCOL {
        return Err("unexpected protocol".into());
    }
    bridge.send(json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}))?;
    bridge.init = Some(init.clone());
    Ok(init)
}
fn probe(place: u64, bridge: &mut Bridge) -> Result<Value> {
    let init = initialize(bridge)?;
    let mut schemas = BTreeMap::new();
    let mut params = json!({});
    loop {
        let page = bridge.request("tools/list", params)?;
        for tool in page["tools"].as_array().ok_or("invalid catalog")? {
            let name = tool["name"].as_str().ok_or("missing tool name")?;
            if !matches!(
                name,
                "list_roblox_studios"
                    | "get_studio_state"
                    | "start_stop_play"
                    | "execute_luau"
                    | "get_console_output"
                    | "screen_capture"
            ) {
                continue;
            }
            let properties = tool["inputSchema"]["properties"]
                .as_object()
                .map(|p| p.keys().cloned().collect::<Vec<_>>());
            if schemas.insert(name.to_owned(), properties).is_some() {
                return Err("duplicate tool".into());
            }
        }
        if page["nextCursor"].is_null() {
            break;
        }
        params = json!({"cursor":page["nextCursor"].as_str().ok_or("invalid cursor")?});
    }
    let stop = match schemas.get("start_stop_play") {
        None => "unsupported",
        Some(Some(keys)) if keys == &["is_start", "studio_id"] => "unsupported",
        _ => "inconclusive",
    };
    let mut report = json!({"live":"no-go","visual":"no-go","server":init["serverInfo"],
        "expected_place":place,"inputs":schemas,"identity":"inconclusive","ownership":"inconclusive",
        "conditional_stop":stop,"readiness":"inconclusive","log_scoping":"inconclusive",
        "viewport":"inconclusive","source_freshness":"inconclusive"});
    confirm(place, bridge, &mut report)?;
    Ok(report)
}

fn confirm(place: u64, bridge: &mut Bridge, report: &mut Value) -> Result<()> {
    report["identity"] = json!("inconclusive");
    if report["inputs"].get("list_roblox_studios").is_none() {
        report["identity"] = json!("unsupported");
        // The bridge offers nothing while Studio is frozen.
        report["target"] = json!(NOT_ANSWERING);
        return Ok(());
    }
    let list: Value = serde_json::from_str(&bridge.inspect(None)?)?;
    let studios = list["studios"].as_array().ok_or("invalid Studio list")?;
    report["studio_count"] = json!(studios.len());
    // Other Studios may have other projects open. Every call names its Studio.
    let mut matching = studios.iter().filter(|s| s["placeId"] == place);
    let studio = match (matching.next(), matching.next()) {
        (Some(studio), None) => studio,
        (None, _) if studios.len() == 1 => {
            report["target"] = json!("wrong or unpublished place");
            return Ok(());
        }
        _ => {
            report["target"] = json!("closed or ambiguous");
            return Ok(());
        }
    };
    let id = studio["id"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("missing Studio id")?;
    report["studio_id"] = json!(id);
    report["mode"] = studio["mode"].clone();
    if studio["mode"] != "Edit" {
        report["target"] = json!("busy or unknown mode");
        return Ok(());
    }
    if report["inputs"].get("get_studio_state").is_none() {
        report["identity"] = json!("unsupported");
        return Ok(());
    }
    let state = bridge.inspect(Some(id))?;
    let again: Value = serde_json::from_str(&bridge.inspect(None)?)?;
    if state
        .lines()
        .any(|line| line.trim() == "- Current Studio Mode: Edit")
        && again["studios"].as_array().is_some_and(|items| {
            let mut same = items.iter().filter(|s| s["placeId"] == place);
            same.next()
                .is_some_and(|s| s["id"] == id && s["mode"] == "Edit")
                && same.next().is_none()
        })
    {
        report["identity"] = json!("supported");
        report["target"] = json!("stable Edit snapshot");
    } else {
        report["target"] = json!("changed or unconfirmed state")
    }
    Ok(())
}

/// Luau expression that decodes `encoded` JSON passed as a literal.
pub(crate) fn decode(encoded: &str) -> String {
    let mut delimiter = String::from("=");
    while encoded.contains(&format!("]{delimiter}]")) {
        delimiter.push('=');
    }
    format!("game:GetService(\"HttpService\"):JSONDecode([{delimiter}[{encoded}]{delimiter}])")
}

impl Bridge {
    pub fn read_sources(
        &mut self,
        place: u64,
        report: &mut Value,
        roots: &[String],
        sources: BTreeMap<&str, &str>,
    ) -> Result<Option<String>> {
        let mut details = match self.target.clone() {
            // Initialize one bridge once, but always confirm the target again.
            Some(mut known) => {
                confirm(place, self, &mut known)?;
                known
            }
            None => probe(place, self)?,
        };
        // Studio reconnects to a newly launched MCP process on a ~3s interval.
        // Retry only initial discovery, never a lost or ambiguous target.
        let started = Instant::now();
        while details["studio_count"] == 0 && started.elapsed() < Duration::from_secs(5) {
            for _ in 0..10 {
                std::thread::sleep(self.remaining()?.min(POLL));
            }
            confirm(place, self, &mut details)?;
        }
        // Open the place once, before anything else of this job touched Studio.
        if self.may_open && self.target.is_none() && details["studio_id"].is_null() {
            let left = self.deadline;
            self.limit(crate::open::BUDGET);
            crate::open::place(place, self, report)?;
            let taken = Duration::from_secs(crate::open::BUDGET).saturating_sub(self.remaining()?);
            self.deadline = left + taken;
            confirm(place, self, &mut details)?;
        }
        self.may_open = false;
        for key in ["studio_id", "mode", "target", "identity", "studio_count"] {
            report[key] = details[key].clone();
        }
        if details["identity"] != "supported" {
            return Ok(None);
        }
        self.target = Some(details.clone());
        let schema = &details["inputs"]["execute_luau"];
        if !["code", "studio_id", "datamodel_type"].iter().all(|key| {
            schema
                .as_array()
                .is_some_and(|keys| keys.iter().any(|k| k == key))
        }) {
            report["target"] = json!("Edit source reader unsupported");
            return Ok(None);
        }
        let id = details["studio_id"].clone();
        // Encode roots as data. Never interpolate caller-provided Luau.
        let encoded = serde_json::to_string(&(roots, sources))?;
        let code = format!(
            "local place = {place}\nlocal payload = {}\n{}",
            decode(&encoded),
            include_str!("read_sources.luau")
        );
        let reply = self.request(
            "tools/call",
            json!({
                "name":"execute_luau",
                "arguments":{"studio_id":id,"datamodel_type":"Edit","code":code}
            }),
        )?;
        confirm(place, self, &mut details)?;
        if details["identity"] != "supported" || details["studio_id"] != id {
            report["identity"] = json!("inconclusive");
            report["target"] = json!("Studio changed during source inspection");
            return Ok(None);
        }
        if reply.get("isError").is_some_and(|v| v != false) {
            return Err("Edit source inspection failed".into());
        }
        Ok(Some(
            reply["content"][0]["text"]
                .as_str()
                .ok_or("missing Edit snapshot")?
                .to_owned(),
        ))
    }
}

pub fn inspect(
    place: u64,
    wait: u64,
    timeout: u64,
    report: &mut Value,
    operation: impl FnOnce(StudioLease, Instant, Arc<AtomicBool>, &mut Value) -> Result<u8>,
) -> Result<u8> {
    let dir = crate::report::private_dir(true)?;
    let cancel = crate::runner::setup()?;
    let start = Instant::now();
    let deadline = start
        .checked_add(Duration::from_secs(wait))
        .ok_or("invalid queue timeout")?;
    let job = json!({"job_id":report["job_id"],"pid":report["pid"],
        "project":report["project"],"expected_place":place});
    let lease = studio::acquire(&dir, &job, deadline, &cancel);
    report["queue_ms"] = json!(start.elapsed().as_millis());
    if cancel.load(Ordering::Relaxed) {
        return Ok(130);
    }
    if Instant::now() >= deadline {
        return Ok(5);
    }
    let lease = lease?;
    report["acquired"] = json!(true);
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(timeout))
        .ok_or("invalid inspection timeout")?;
    let result = operation(lease, deadline, cancel.clone(), report);
    if cancel.load(Ordering::Relaxed) {
        return Ok(130);
    }
    if Instant::now() >= deadline {
        return Ok(5);
    }
    result
}

pub fn main(place: u64, wait: u64, timeout: u64) -> ExitCode {
    if place == 0 {
        eprintln!("usage: rbx-verify probe <positive-place-id>");
        return ExitCode::from(2);
    }
    let pid = std::process::id();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mut report = json!({"version":1,"job_id":format!("{}-{pid}",now.as_nanos()),"pid":pid,
        "project":std::env::current_dir().ok(),"expected_place":place,
        "live":"no-go","visual":"no-go","acquired":false,"cleanup":"not_required"});
    let code = inspect(
        place,
        wait,
        timeout,
        &mut report,
        |lease, deadline, cancel, report| match Bridge::open(lease, deadline, cancel)
            .and_then(|mut bridge| probe(place, &mut bridge))
        {
            Ok(details) => {
                report
                    .as_object_mut()
                    .unwrap()
                    .extend(details.as_object().unwrap().clone());
                Ok(1)
            }
            Err(e) => {
                report["error"] = json!(e.to_string());
                Ok(2)
            }
        },
    )
    .unwrap_or_else(|e| {
        report["error"] = json!(e.to_string());
        6
    });
    report["exit_code"] = json!(code);
    report["status"] = json!(match code {
        1 => "no-go",
        2 => "inspection_error",
        _ => crate::status(code),
    });
    println!("{report}");
    code.into()
}
