//! Read-only disk versus Edit verification. Never persist Studio source text.
use crate::{CONFIG, Config, Snapshot, probe};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    place_id: u64,
    mappings: BTreeMap<String, PathBuf>,
}

struct Script {
    file: PathBuf,
    class: &'static str,
    context: Option<&'static str>,
    source: String,
}
type Manifest = BTreeMap<String, Script>;

fn collect(dir: &Path, root: &str, manifest: &mut Manifest) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let name = name.to_str().context("non-UTF8 script path")?;
        if kind.is_dir() {
            collect(&path, &format!("{root}/{name}"), manifest)?;
            continue;
        }
        ensure!(kind.is_file(), "unsupported input {}", path.display());
        let Some(stem) = name.strip_suffix(".luau") else {
            continue;
        };
        let (name, class, context) = if let Some(n) = stem.strip_suffix(".client") {
            (n, "Script", Some("Client"))
        } else if let Some(n) = stem.strip_suffix(".server") {
            (n, "Script", Some("Server"))
        } else if let Some(n) = stem.strip_suffix(".local") {
            (n, "LocalScript", Some("Legacy"))
        } else {
            (stem, "ModuleScript", None)
        };
        ensure!(!name.is_empty(), "empty script name {}", path.display());
        let key = if name == "init" {
            root.to_owned()
        } else {
            format!("{root}/{name}")
        };
        let source = fs::read_to_string(&path)?.replace("\r\n", "\n");
        ensure!(
            manifest
                .insert(
                    key.clone(),
                    Script {
                        file: path,
                        class,
                        context,
                        source
                    }
                )
                .is_none(),
            "duplicate disk script {key}"
        );
    }
    Ok(())
}

#[derive(Deserialize)]
struct Edit {
    place: u64,
    roots: Vec<String>,
    count: usize,
    scripts: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    path: String,
    class: Option<String>,
    context: Option<String>,
    matches: Option<bool>,
    line: Option<usize>,
    actual_bytes: Option<usize>,
    trailing_whitespace_only: Option<bool>,
    issue: Option<String>,
}

fn compare(disk: &Manifest, edit: Edit) -> Result<Vec<Value>> {
    ensure!(edit.count == edit.scripts.len(), "incomplete Edit snapshot");
    let mut seen = BTreeSet::new();
    let mut issues = vec![];
    for row in edit.scripts {
        let path = row.path;
        ensure!(
            edit.roots
                .iter()
                .any(|r| path == *r || path.strip_prefix(r).is_some_and(|s| s.starts_with('/'))),
            "unexpected Edit path"
        );
        let expected = disk.get(&path);
        let mut issue = json!({"path":path,"file":expected.map(|s|&s.file)});
        if !seen.insert(path.clone()) {
            issue["kind"] = json!("duplicate");
        } else if let Some(reason) = row.issue {
            issue["kind"] = json!(reason);
        } else if let Some(script) = expected {
            if row.class.as_deref() != Some(script.class)
                || row.context.as_deref() != script.context
            {
                issue["kind"] = json!("wrong_class");
                issue["expected"] = json!([script.class, script.context]);
                issue["actual"] = json!([row.class, row.context]);
            } else if !row.matches.context("missing script comparison")? {
                issue["kind"] = json!("changed");
                issue["expected_bytes"] = json!(script.source.len());
                issue["actual_bytes"] = json!(row.actual_bytes);
                issue["trailing_whitespace_only"] = json!(row.trailing_whitespace_only);
                issue["line"] = json!(row.line.context("missing mismatch line")?);
            } else {
                continue;
            }
        } else {
            issue["kind"] = json!("extra");
        }
        issues.push(issue);
    }
    for (path, script) in disk {
        if !seen.contains(path) {
            issues.push(json!({"path":path,"file":script.file,"kind":"missing"}))
        }
    }
    issues.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(issues)
}

pub fn run(report: &mut Value, wait: u64, timeout: u64, error_code: &mut u8) -> Result<u8> {
    let raw = fs::read_to_string(CONFIG)?;
    let config: Config = toml::from_str(&raw)?;
    let settings = config.studio.context("missing [studio] configuration")?;
    let (place, inputs) = settings.inputs(config.inputs)?;
    let roots: Vec<_> = settings.mappings.keys().cloned().collect();

    let mut snapshot = Snapshot::start()?;
    let hash = snapshot.hash(&inputs)?;
    report["inputs"] = json!(inputs);
    report["fingerprint"] = json!(hash);
    report["expected_place"] = json!(place);
    report["pid"] = json!(std::process::id());
    report["acquired"] = json!(false);
    let mut stale = || -> Result<bool> {
        Ok(Snapshot::default().hash(&inputs).ok().as_ref() != Some(&hash) || snapshot.changed()?)
    };
    if fs::read(CONFIG)? != raw.as_bytes() {
        report["stale"] = json!(true);
        return Ok(4);
    }
    let mut disk = Manifest::new();
    for (root, dir) in &settings.mappings {
        collect(dir, root, &mut disk)?;
        ensure!(
            !disk.contains_key(root),
            "init script cannot replace mapped root {root}"
        );
    }
    report["script_count"] = json!(disk.len());
    report["mappings"] = json!(settings.mappings);
    which::which("roblox-studio-mcp").context("missing roblox-studio-mcp")?;
    *error_code = 6;
    let result = probe::inspect(
        place,
        wait,
        timeout,
        report,
        |lease, deadline, cancel, report| {
            if stale()? {
                return Ok(4);
            }
            let mut bridge = probe::Bridge::open(lease, deadline, cancel)?;
            let sources = disk
                .iter()
                .map(|(key, s)| (key.as_str(), s.source.as_str()))
                .collect();
            let Some(text) = bridge.read_sources(place, report, &roots, sources)? else {
                return Ok(3);
            };
            let edit: Edit = serde_json::from_str(&text).map_err(|e| {
                format!(
                    "invalid Edit snapshot ({} bytes, {:?} at {}:{})",
                    text.len(),
                    e.classify(),
                    e.line(),
                    e.column()
                )
            })?;
            if edit.place != place {
                report["target"] = json!("wrong Edit place");
                return Ok(3);
            }
            if edit.roots != roots {
                return Err("incomplete Edit roots".into());
            }
            let issues = compare(&disk, edit)?;
            let failed = !issues.is_empty();
            report["issues"] = json!(issues);
            Ok(u8::from(failed))
        },
    );
    let changed = matches!(result, Ok(4)) || stale()?;
    report["stale"] = json!(changed);
    if changed && !matches!(result, Ok(130)) {
        return Ok(4);
    }
    result.map_err(|e| anyhow::anyhow!("{e}"))
}

impl Settings {
    pub fn inputs(&self, inputs: Vec<PathBuf>) -> Result<(u64, Vec<PathBuf>)> {
        let place = self.place_id;
        ensure!(
            place > 0 && place < (1 << 53),
            "expected a positive, exactly representable place_id"
        );
        let roots: Vec<_> = self.mappings.keys().cloned().collect();
        ensure!(!roots.is_empty(), "missing Studio mappings");
        let mut inputs = inputs;
        inputs.push(CONFIG.into());
        for (root, dir) in &self.mappings {
            ensure!(
                root.split('/')
                    .all(|s| !s.is_empty()
                        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')),
                "invalid Studio root {root}"
            );
            ensure!(
                !roots.iter().any(|r| r.starts_with(&format!("{root}/"))),
                "overlapping Studio roots"
            );
            ensure!(
                dir.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
                "expected project-relative mapping: {}",
                dir.display()
            );
            ensure!(dir.is_dir(), "missing mapped directory {}", dir.display());
            if !inputs.iter().any(|p| dir.starts_with(p)) {
                inputs.push(dir.clone())
            }
        }
        Ok((place, inputs))
    }
}
