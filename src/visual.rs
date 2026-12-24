//! Shared assertions for fixtures, owned Play and retained checkpoints.
use crate::{media, report};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(clap::Args)]
pub struct Options {
    /// Require visual coverage for selected scenarios
    #[arg(long)]
    pub visual: bool,
    /// Judge only this profile from [visual.profiles]
    #[arg(long, requires = "visual")]
    viewport: Option<String>,
    /// Check only declared layout fixtures, without Studio
    #[arg(long, requires="visual", conflicts_with_all=["from_job","screenshots","video"])]
    simulate: bool,
    /// Replay a retained host report, without Studio
    #[arg(long, requires="visual", conflicts_with_all=["screenshots","video"])]
    from_job: Option<String>,
}
impl Options {
    pub fn request(visual: bool, viewport: Option<String>) -> Self {
        Self {
            visual,
            viewport,
            simulate: false,
            from_job: None,
        }
    }
    pub fn live(&self) -> bool {
        self.visual && !self.simulate && self.from_job.is_none()
    }
    pub fn record(&self, r: &mut Value) {
        let args = r["rerun"].as_array_mut().unwrap();
        args.push(json!("--visual"));
        if self.simulate {
            args.push(json!("--simulate"));
        }
        for (flag, value) in [
            ("--viewport", &self.viewport),
            ("--from-job", &self.from_job),
        ] {
            if let Some(value) = value {
                args.extend([json!(flag), json!(value)]);
            }
        }
        r["visual_mode"] = json!(if self.simulate {
            "simulated"
        } else if self.live() {
            "live_request"
        } else {
            "replay"
        });
    }
}

type Rect = [i32; 4];
type Layout = BTreeMap<String, Control>;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    rect: Rect,
    visible: bool,
    #[serde(default)]
    clips: Vec<Rect>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    profiles: BTreeMap<String, [u32; 2]>,
    checks: Vec<Rule>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    scenario: String,
    /// Applies only to runs with the same --device value.
    device: Option<String>,
    checkpoint: String,
    profile: String,
    required: Vec<String>,
    #[serde(default)]
    require_emulator: bool,
    #[serde(default)]
    separate: Vec<[String; 2]>,
    fixture: Option<Layout>,
    baseline: Option<String>,
    #[serde(default)]
    masks: Vec<Rect>,
    #[serde(default)]
    tolerance: u8,
    #[serde(default)]
    max_changed: u32,
}

fn contains([x, y, w, h]: Rect, [a, b, c, d]: Rect) -> bool {
    c > 0
        && d > 0
        && x <= a
        && y <= b
        && i64::from(x) + i64::from(w) >= i64::from(a) + i64::from(c)
        && i64::from(y) + i64::from(h) >= i64::from(b) + i64::from(d)
}
fn overlaps(a: Rect, b: Rect) -> bool {
    (0..2).all(|i| {
        a[i + 2] > 0
            && b[i + 2] > 0
            && i64::from(a[i]) + i64::from(a[i + 2]) > i64::from(b[i])
            && i64::from(b[i]) + i64::from(b[i + 2]) > i64::from(a[i])
    })
}
fn geometry(rule: &Rule, screen: Rect, layout: &Layout) -> Vec<Value> {
    let mut issues = vec![];
    for key in &rule.required {
        let Some(c) = layout.get(key) else {
            issues.push(json!({"control":key,"reason":"missing"}));
            continue;
        };
        for (bad, reason) in [
            (!c.visible, "hidden"),
            (!contains(screen, c.rect), "outside_viewport"),
            (
                c.clips.iter().any(|clip| !contains(*clip, c.rect)),
                "clipped",
            ),
        ] {
            if bad {
                issues.push(json!({"control":key,"reason":reason,"rect":c.rect}));
            }
        }
    }
    for [a, b] in &rule.separate {
        if let (Some(left), Some(right)) = (layout.get(a), layout.get(b))
            && overlaps(left.rect, right.rect)
        {
            issues
                .push(json!({"reason":"overlap","controls":[a,b],"rects":[left.rect,right.rect]}));
        }
    }
    issues
}

impl Rule {
    fn run(&self) -> String {
        crate::device::label(&self.scenario, self.device.as_deref())
    }
}

impl Settings {
    /// `names` are run labels such as `shop` or `shop@phone`.
    pub fn select(mut self, opts: &Options, names: &[String]) -> Result<Self> {
        self.checks.retain(|rule| {
            names.contains(&rule.run()) && opts.viewport.as_ref().is_none_or(|p| p == &rule.profile)
        });
        let mut seen = BTreeSet::new();

        for rule in &self.checks {
            let [w, h] = *self
                .profiles
                .get(&rule.profile)
                .context("unknown visual profile")?;
            ensure!(
                w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 16_777_216,
                "invalid viewport size"
            );
            let screen = [0, 0, w as i32, h as i32];
            ensure!(
                !rule.profile.is_empty()
                    && !rule.checkpoint.is_empty()
                    && seen.insert((rule.run(), &rule.profile, &rule.checkpoint)),
                "empty or duplicate visual checkpoint"
            );
            ensure!(
                !rule.required.is_empty()
                    && rule
                        .required
                        .iter()
                        .all(|k| k.split('/').all(|part| !part.is_empty()))
                    && rule.separate.iter().all(|[a, b]| a != b
                        && rule.required.contains(a)
                        && rule.required.contains(b)),
                "invalid visual selectors"
            );
            ensure!(
                rule.masks.iter().all(|m| contains(screen, *m)),
                "mask outside viewport"
            );
            if let Some(hash) = &rule.baseline {
                ensure!(
                    blake3::Hash::from_hex(hash).is_ok(),
                    "expected BLAKE3 baseline digest"
                );
            }
        }
        for name in names {
            ensure!(
                seen.iter().any(|(s, _, _)| s == name),
                "no matching visual checks for {name}"
            );
        }
        Ok(self)
    }

    pub fn observations(&self, scenario: &str) -> Value {
        let mut points = BTreeMap::<String, (BTreeSet<String>, BTreeSet<String>)>::new();
        for rule in &self.checks {
            if rule.run() == scenario {
                let (selectors, profiles) = points.entry(rule.checkpoint.clone()).or_default();
                selectors.extend(rule.required.iter().cloned());
                profiles.insert(rule.profile.clone());
            }
        }
        Value::Object(
            points
                .into_iter()
                .map(|(key, (selectors, profiles))| {
                    (key, json!({"selectors":selectors,"profiles":profiles}))
                })
                .collect(),
        )
    }
}

pub fn evaluate(
    r: &mut Value,
    opts: &Options,
    settings: &Settings,
    current: Option<&Value>,
) -> Result<u8> {
    let dir = report::private_dir(false)?;
    let source = if let Some(id) = &opts.from_job {
        let job = report::read(&dir, Some(id))?;
        ensure!(
            job["job_id"] == *id
                && job["project"] == r["project"]
                && job["expected_place"] == r["expected_place"],
            "wrong source job"
        );
        r["source_job"] = json!(id);
        r["source_status"] = job["status"].clone();
        if job["fingerprint"] != r["fingerprint"] || job["stale"] == true {
            r["stale"] = json!(true);
            return Ok(4);
        }
        Some(job)
    } else {
        None
    };
    if !opts.live() {
        r.as_object_mut().unwrap().remove("blockers");
    }
    if opts.simulate {
        r["evidence"] = json!("simulated");
    }
    let mut code = 0;
    for rule in &settings.checks {
        let [w, h] = settings.profiles[&rule.profile];
        let screen = [0, 0, w as i32, h as i32];
        let mut check = json!({"name":format!("{}/{}/{}",rule.run(),rule.checkpoint,rule.profile),
            "scenario":rule.run(),"checkpoint":rule.checkpoint,"profile":rule.profile,"requested":[w,h],"require_emulator":rule.require_emulator,
            "required":true,"evidence":"none","status":"blocked","device_rendered":false});
        let result = if opts.simulate {
            check["evidence"] = json!("simulated");
            check["pixels"] = json!("not_requested");
            rule.fixture
                .as_ref()
                .context("missing_fixture")
                .map(|layout| geometry(rule, screen, layout))
        } else if let Some(job) = current.or(source.as_ref()) {
            replay(&dir, job, r, &mut check, rule, screen)
        } else {
            Err(anyhow::anyhow!("live_execution_disabled"))
        };
        match result {
            Ok(issues) => {
                let pass = issues.is_empty();
                check["issues"] = json!(issues);
                check["status"] = json!(if pass { "passed" } else { "failed" });
                if !pass {
                    code = 1;
                }
            }
            Err(e) => {
                check["skip_reason"] = json!(format!("{e:#}"));
                if code == 0 {
                    code = 3;
                }
            }
        }
        r["checks"].as_array_mut().unwrap().push(check);
    }
    Ok(code)
}

// A host-owned observation is keyed by its artifact index. Scenario values
// and PNG dimensions alone cannot establish the active emulator profile.
fn replay(
    dir: &Path,
    job: &Value,
    r: &mut Value,
    check: &mut Value,
    rule: &Rule,
    screen: Rect,
) -> Result<Vec<Value>> {
    ensure!(
        matches!(job["evidence"].as_str(), Some("studio_play" | "live"))
            && matches!(
                job["status"].as_str(),
                Some("passed" | "failed" | "blocked" | "timeout")
            ),
        "no_completed_live_evidence"
    );
    let mut matches = job["artifacts"]
        .as_array()
        .context("missing artifacts")?
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            a["kind"] == "screenshot"
                && a["scenario"] == rule.run()
                && a["checkpoint"] == rule.checkpoint
                && (a["visual"]["profile"] == rule.profile
                    || a["visual"]["requested_profiles"]
                        .as_array()
                        .is_some_and(|profiles| profiles.iter().any(|p| *p == rule.profile)))
        });
    let (index, a) = matches.next().context("missing_profile_evidence")?;
    ensure!(matches.next().is_none(), "ambiguous_profile_evidence");
    let v = &a["visual"];
    let size = json!([screen[2], screen[3]]);
    check["observed"] = v["viewport"].clone();
    check["artifact_id"] = json!(index);
    ensure!(v["stable"] == true, "unstable_layout");
    ensure!(v["viewport"] == size, "wrong_viewport");
    ensure!(
        v["backend"] == "emulator" || v["backend"] == "client",
        "unknown_render_backend"
    );
    ensure!(
        !rule.require_emulator || v["backend"] == "emulator",
        "emulator_unavailable"
    );
    if let Some(meta) = a["metadata"].as_object() {
        ensure!(
            meta.get("width") == Some(&size[0]) && meta.get("height") == Some(&size[1]),
            "conflicting_image_metadata"
        );
    }
    // Roblox JSONEncode uses [] for an empty table.
    let layout: Layout = if v["controls"] == json!([]) {
        Layout::new()
    } else {
        serde_json::from_value(v["controls"].clone())
            .context("missing or invalid observed controls")?
    };
    let mut issues = geometry(rule, screen, &layout);
    check["issues"] = json!(issues);
    check["evidence"] = json!("observed_geometry");
    let result = (|| -> Result<()> {
        let (rc, media) = media::lookup_index(
            dir,
            job,
            job["job_id"].as_str().unwrap(),
            &rule.checkpoint,
            Some(&rule.run()),
            false,
            Some(index),
        )?;
        ensure!(
            rc == 0,
            "{}",
            media["reason"].as_str().unwrap_or("missing screenshot")
        );
        let path = Path::new(media["path"].as_str().context("missing screenshot path")?);
        let actual = decode(path, screen, None)?;
        check["path"] = json!(path);
        check["evidence"] = json!("rendered");
        check["device_rendered"] = json!(v["backend"] == "emulator");
        check["backend"] = v["backend"].clone();
        if r["job_id"] != job["job_id"] {
            r["evidence"] = json!("rendered_replay");
        }
        if let Some(hash) = &rule.baseline {
            let expected = decode(
                &dir.join(format!("baseline-{hash}.png")),
                screen,
                Some(hash),
            )?;
            let (changed, diff) = compare(&actual, &expected, screen, rule)?;
            check["pixels"] =
                json!({"changed":changed,"max_changed":rule.max_changed,"baseline":hash});
            if changed > rule.max_changed {
                issues.push(json!({"reason":"pixel_difference","actual":changed,"expected_max":rule.max_changed}));
                let index = r["artifacts"].as_array().unwrap().len();
                let path = dir.join(format!("{}.{index}.png", r["job_id"].as_str().unwrap()));
                write_diff(&path, screen, &diff)?;
                check["diff"] = json!(path);
                r["artifacts"].as_array_mut().unwrap().push(json!({"kind":"diff","status":"available","path":path,
                    "scenario":rule.run(),"checkpoint":rule.checkpoint,"profile":rule.profile,"source_artifact":check["artifact_id"]}));
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        if issues.is_empty() {
            return Err(e);
        }
        check["media_error"] = json!(format!("{e:#}"));
    }
    Ok(issues)
}

fn decode(path: &Path, screen: Rect, digest: Option<&str>) -> Result<Vec<u8>> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let m = file.metadata()?;
    ensure!(
        m.is_file()
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0
            && m.nlink() == 1,
        "unsafe image"
    );
    let mut bytes = Vec::new();
    const LIMIT: u64 = 20 * 1024 * 1024;
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "oversize image");
    if let Some(hash) = digest {
        ensure!(
            blake3::hash(&bytes).to_hex().as_str() == hash,
            "baseline digest mismatch"
        );
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    ensure!(
        reader.info().size() == (screen[2] as u32, screen[3] as u32)
            && reader.info().animation_control.is_none(),
        "unexpected image dimensions or animation"
    );
    let mut buf = vec![0; reader.output_buffer_size().context("image too large")?];
    let frame = reader.next_frame(&mut buf)?;
    reader.finish()?;
    match frame.color_type {
        png::ColorType::Rgba => Ok(buf),
        png::ColorType::Rgb => Ok(buf
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect()),
        _ => anyhow::bail!("expected RGB or RGBA PNG"),
    }
}

fn compare(actual: &[u8], expected: &[u8], screen: Rect, rule: &Rule) -> Result<(u32, Vec<u8>)> {
    let width = screen[2] as usize;
    let mut diff = vec![0; actual.len() / 4];
    for &[x, y, w, h] in &rule.masks {
        for row in y..y + h {
            let start = row as usize * width + x as usize;
            diff[start..start + w as usize].fill(64);
        }
    }
    let mut changed = 0;
    let mut compared = 0;
    for ((a, b), out) in actual
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.as_chunks::<4>().0.iter())
        .zip(&mut diff)
    {
        if *out != 0 {
            continue;
        }
        compared += 1;
        if a.iter()
            .zip(b)
            .any(|(x, y)| x.abs_diff(*y) > rule.tolerance)
        {
            changed += 1;
            *out = 255;
        }
    }
    ensure!(compared > 0, "all pixels masked");
    Ok((changed, diff))
}

fn write_diff(path: &Path, screen: Rect, data: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    let mut encoder = png::Encoder::new(file, screen[2] as u32, screen[3] as u32);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(data)?;
    writer.finish()?;
    Ok(())
}
