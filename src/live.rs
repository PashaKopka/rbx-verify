//! Local preparation only. A CLI lease cannot establish Play ownership.
use crate::{CONFIG, Config, Snapshot};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, fs, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    scenarios: Vec<String>,
}

pub fn prepare(
    report: &mut Value,
    selected: Option<String>,
    options: &crate::visual::Options,
) -> Result<u8> {
    let raw = fs::read_to_string(CONFIG).context("read rbx-verify.toml")?;
    let config: Config = toml::from_str(&raw)?;
    let (place, mut inputs) = config
        .studio
        .context("missing [studio]")?
        .inputs(config.inputs)?;
    let names = config.live.context("missing [live]")?.scenarios;
    ensure!(!names.is_empty(), "empty live scenario list");
    let mut seen = HashSet::new();
    for name in &names {
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
            "invalid scenario name {name}"
        );
        ensure!(seen.insert(name), "duplicate scenario {name}");
    }
    let names = match selected {
        Some(name) => {
            ensure!(names.contains(&name), "unknown scenario {name}");
            vec![name]
        }
        None => names,
    };
    let dir = Path::new("verification");
    if !inputs.iter().any(|p| dir.starts_with(p)) {
        inputs.push(dir.into());
    }
    let mut snapshot = Snapshot::start()?;
    let hash = snapshot.hash(&inputs)?;
    report["inputs"] = json!(inputs);
    report["fingerprint"] = json!(hash);
    report["expected_place"] = json!(place);
    report["acquired"] = json!(false);
    report["blockers"] = json!(["unproven_play_ownership", "unverified_startup_isolation"]);
    for name in &names {
        let file = dir.join(format!("{name}.luau"));
        ensure!(file.is_file(), "missing scenario {}", file.display());
        let source = fs::read_to_string(&file)?;
        ensure!(
            !source.trim().is_empty(),
            "empty scenario {}",
            file.display()
        );
        if options.visual {
            continue;
        }
        let chunk = bundle(&source);
        report["checks"].as_array_mut().unwrap().push(json!({
            "name":name, "file":file, "status":"blocked", "required":true,
            "skip_reason":"live_execution_disabled", "checkpoints":[],
            "bundle_hash":blake3::hash(chunk.as_bytes()).to_hex().as_str()
        }));
    }
    let code = if options.visual {
        crate::visual::evaluate(
            report,
            options,
            config.visual.context("missing [visual]")?,
            &names,
        )?
    } else {
        3
    };
    if fs::read(CONFIG)? != raw.as_bytes() || snapshot.changed()? {
        report["stale"] = json!(true);
        return Ok(4);
    }
    if options.visual && !options.live() {
        return Ok(code);
    }
    report["error"] =
        json!("Live execution disabled. Play ownership and isolation before startup are unproven.");
    Ok(3)
}

// The future owned transport supplies context and capabilities at invocation.
// Keep source in memory and preserve scenario line numbers.
fn bundle(source: &str) -> String {
    format!(
        "local function scenario() {source}\nend\nlocal function harness()\n{}\nend\nreturn function(env) return harness()(env, scenario) end\n",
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
