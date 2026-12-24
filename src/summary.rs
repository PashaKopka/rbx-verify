//! Markdown an agent can paste into its own thread. It repeats the report and
//! judges nothing. Names and values come from the game, so they are quoted.
use serde_json::Value;

fn code(value: &Value) -> String {
    let text = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let text: String = text
        .chars()
        .map(|c| match c {
            '`' => '\'',
            c if c.is_control() => ' ',
            c => c,
        })
        .take(200)
        .collect();
    format!("`{text}`")
}
fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}
/// A local link target, or nothing if the path could break out of it.
fn target(value: &Value) -> Option<String> {
    let path = value.as_str()?;
    let safe = !path.contains(['<', '>', '\\']) && !path.chars().any(char::is_control);
    safe.then(|| format!("<{path}>"))
}

pub fn markdown(r: &Value) -> String {
    let status = r["status"].as_str().unwrap_or("unknown");
    let mut out = vec![format!("**{}**", status.replace('_', " ").to_uppercase())];
    let mut lines = vec![];
    if let Some(e) = r["error"].as_str() {
        lines.push(format!("- {}", code(&e.into())));
    }
    if let Some(local) = r["local"].as_object() {
        lines.push(format!(
            "- Local checks: {}",
            local["status"].as_str().unwrap()
        ));
        for c in list(&local["checks"]).filter(|c| c["status"] != "passed") {
            lines.push(format!("  - {} {}", code(&c["name"]), code(&c["status"])));
        }
    }
    if let Some(ms) = r["queue_ms"].as_u64() {
        lines.push(format!("- Waited {:.1} s for Studio", ms as f64 / 1000.0));
    }
    if r["studio_opened"].is_string() {
        lines.push("- Opened Studio for this run and left it open".into());
    }
    if r["stale"] == true {
        lines.push("- Inputs changed during the run, so this result is out of date".into());
    }
    for c in list(&r["checks"]) {
        let mut line = format!(
            "- {}: {}",
            code(&c["name"]),
            c["status"].as_str().unwrap_or("unknown")
        );
        if let Some(reason) = c["skip_reason"].as_str() {
            line += &format!(" ({})", code(&reason.into()));
        }
        if let Some(sources) = c["sources"].as_str() {
            line += &format!(", sources {}", sources.replace('_', " "));
        }
        if let Some(cleanup) = c["cleanup"].as_str() {
            line += &format!(", playtest {}", cleanup.replace('_', " "));
        }
        lines.push(line);
        if let Some(e) = c["error"].as_str() {
            lines.push(format!("  - {}", code(&e.into())));
        }
        if let Some(e) = c["device"]["restore_error"].as_str() {
            lines.push(format!("  - Studio settings: {}", code(&e.into())));
        }
        for a in list(&c["contexts"]).flat_map(|x| list(&x["assertions"])) {
            lines.push(format!(
                "  - {} {}: expected {}, observed {}",
                if a["passed"] == true { "PASS" } else { "FAIL" },
                code(&a["name"]),
                code(&a["expected"]),
                code(&a["actual"])
            ));
        }
        for i in list(&c["issues"]) {
            lines.push(format!("  - {}", code(i)));
        }
    }
    // Sources are compared before each playtest, the report keeps the last one.
    for i in list(&r["issues"]).take(10) {
        lines.push(format!(
            "- Studio script {}: {}",
            code(&i["path"]),
            code(&i["kind"])
        ));
    }
    for w in list(&r["warnings"]) {
        lines.push(format!("- Warning: {}", code(w)));
    }
    out.push(lines.join("\n"));
    for a in list(&r["artifacts"]).filter(|a| a["status"] == "available") {
        let caption = if a["caption"].is_string() {
            &a["caption"]
        } else {
            &a["checkpoint"]
        };
        if let Some(path) = target(&a["path"]) {
            out.push(format!(
                "{} / {} ({})\n\n![{} evidence]({path})",
                code(&a["scenario"]),
                code(caption),
                a["kind"].as_str().unwrap_or("file"),
                a["kind"].as_str().unwrap_or("file")
            ));
        }
    }
    if let Some(path) = target(&r["report_path"]) {
        out.push(format!(
            "[Full private report]({path}), job {}",
            code(&r["job_id"])
        ));
    }
    out.join("\n\n")
}
