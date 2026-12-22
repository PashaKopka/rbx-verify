//! Task 00 only. The transport exposes no Play, Luau, log or capture calls.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, ExitCode, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const PROTOCOL: &str = "2025-06-18";

struct Bridge {
    child: Child,
    replies: Receiver<Value>,
    deadline: Instant,
    id: u64,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Bridge {
    fn open() -> Result<Self> {
        let mut child = Command::new("roblox-studio-mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let (tx, replies) = mpsc::sync_channel(2);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout.take(4 * 1024 * 1024)).lines() {
                let Ok(line) = line else { break };
                let Ok(msg) = serde_json::from_str(&line) else {
                    break;
                };
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            replies,
            deadline: Instant::now() + Duration::from_secs(15),
            id: 0,
        })
    }

    fn send(&mut self, msg: Value) -> Result<()> {
        writeln!(self.child.stdin.as_mut().unwrap(), "{msg}")?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))?;
        loop {
            let msg = self
                .replies
                .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))?;
            if msg["jsonrpc"] != "2.0" {
                return Err("invalid JSON-RPC response".into());
            }
            if msg.get("id").is_none() && msg["method"].is_string() {
                continue;
            }
            if msg["id"] != self.id || msg.get("error").is_some() || !msg["result"].is_object() {
                return Err(format!("invalid or failed {method} reply").into());
            }
            return Ok(msg["result"].clone());
        }
    }

    fn inspect(&mut self, studio: Option<&str>) -> Result<String> {
        let params = match studio {
            None => json!({"name":"list_roblox_studios","arguments":{}}),
            Some(id) => json!({"name":"get_studio_state","arguments":{"studio_id":id}}),
        };
        let reply = self.request("tools/call", params)?;
        if reply.get("isError").is_some_and(|v| v != false) {
            return Err("Studio inspection failed".into());
        }
        Ok(reply["content"][0]["text"]
            .as_str()
            .ok_or("missing Studio reply")?
            .to_owned())
    }
}

fn probe(place: u64) -> Result<Value> {
    let mut bridge = Bridge::open()?;
    let init = bridge.request(
        "initialize",
        json!({"protocolVersion":PROTOCOL,"capabilities":{},
        "clientInfo":{"name":"rbx-verify","version":env!("CARGO_PKG_VERSION")}}),
    )?;
    if init["protocolVersion"] != PROTOCOL {
        return Err("unexpected protocol".into());
    }
    bridge.send(json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}))?;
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
    if !schemas.contains_key("list_roblox_studios") {
        report["identity"] = json!("unsupported");
        return Ok(report);
    }
    let list: Value = serde_json::from_str(&bridge.inspect(None)?)?;
    let studios = list["studios"].as_array().ok_or("invalid Studio list")?;
    report["studio_count"] = json!(studios.len());
    let [studio] = studios.as_slice() else {
        report["target"] = json!("closed or ambiguous");
        return Ok(report);
    };
    if studio["placeId"] != place {
        report["target"] = json!("wrong or unpublished place");
        return Ok(report);
    }
    let id = studio["id"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("missing Studio id")?;
    report["studio_id"] = json!(id);
    report["mode"] = studio["mode"].clone();
    if studio["mode"] != "Edit" {
        report["target"] = json!("busy or unknown mode");
        return Ok(report);
    }
    if !schemas.contains_key("get_studio_state") {
        report["identity"] = json!("unsupported");
        return Ok(report);
    }
    let state = bridge.inspect(Some(id))?;
    let again: Value = serde_json::from_str(&bridge.inspect(None)?)?;
    if state
        .lines()
        .any(|line| line.trim() == "- Current Studio Mode: Edit")
        && again["studios"] == list["studios"]
    {
        report["identity"] = json!("supported");
        report["target"] = json!("stable Edit snapshot");
    } else {
        report["target"] = json!("changed or unconfirmed state")
    }
    Ok(report)
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let Some(place) = (match args.as_slice() {
        [cmd, id] if cmd == "probe" => id.parse::<u64>().ok().filter(|n| *n > 0),
        _ => None,
    }) else {
        eprintln!("usage: rbx-verify probe <positive-place-id>");
        return ExitCode::from(2);
    };
    match probe(place) {
        Ok(report) => {
            println!("{report}");
            ExitCode::from(1)
        }
        Err(e) => {
            println!(
                "{}",
                json!({"live":"no-go","visual":"no-go","error":e.to_string()})
            );
            ExitCode::from(2)
        }
    }
}
