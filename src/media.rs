//! Offline evidence only. Never accept a capture path from scenario code.
use crate::report::{self, Artifact, Availability, Kind};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::MetadataExt, path::Path, time::Duration};

const MAX_AGE: Duration = Duration::from_secs(7 * 86400);
const MAX_TOTAL: u64 = 500 * 1024 * 1024;
const MAX_FILE: u64 = 20 * 1024 * 1024;

pub fn request(report: &mut Value, screenshots: bool, video: bool) {
    for (enabled, flag) in [(screenshots, "--screenshots"), (video, "--video")] {
        if enabled {
            report["rerun"].as_array_mut().unwrap().push(json!(flag));
        }
    }
    report["media_request"] = json!({
        "screenshots": screenshots || video, "video": video,
        "status":"unavailable", "reason":"live_execution_disabled",
        "limits":{"max_bytes": MAX_FILE, "video_ms":crate::live::CLIP.as_millis() as u64, "fps":crate::screen::FPS, "height":720}
    });
}

// A report's zero-based artifact index is its stable ID within the job.
// Neither scenario names nor checkpoint names become filesystem components.
fn private_file(m: &fs::Metadata) -> bool {
    m.is_file() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0 && m.nlink() == 1
}

pub fn lookup(
    dir: &Path,
    id: &str,
    checkpoint: &str,
    scenario: Option<&str>,
    video: bool,
) -> Result<(u8, Value)> {
    let job = report::read(dir, Some(id))?;
    lookup_index(dir, &job, id, checkpoint, scenario, video, None)
}

pub fn lookup_index(
    dir: &Path,
    report: &Value,
    id: &str,
    checkpoint: &str,
    scenario: Option<&str>,
    video: bool,
    index: Option<usize>,
) -> Result<(u8, Value)> {
    ensure!(
        report["job_id"] == id && report["project"] == json!(std::env::current_dir()?),
        "job does not match this project"
    );
    let records: Vec<Artifact> = serde_json::from_value(report["artifacts"].clone())?;
    let kind = if video { Kind::Video } else { Kind::Screenshot };
    let mut matches = records.iter().enumerate().filter(|(i, a)| {
        index.is_none_or(|n| n == *i)
            && a.kind == kind
            && a.checkpoint == checkpoint
            && scenario.is_none_or(|s| a.scenario == s)
    });
    let unavailable = |reason: &str| {
        (
            3,
            json!({"version":1,"job_id":id,"status":"unavailable","reason":reason,"checkpoint":checkpoint,"kind":kind}),
        )
    };
    let Some((index, artifact)) = matches.next() else {
        return Ok(unavailable(
            report["media_request"]["reason"]
                .as_str()
                .unwrap_or("checkpoint_not_found"),
        ));
    };
    if matches.next().is_some() {
        return Ok(unavailable("ambiguous_checkpoint"));
    }
    let mut out = json!(artifact);
    out["version"] = json!(1);
    out["job_id"] = json!(id);
    out["artifact_id"] = json!(index);
    let Availability::Available { path } = &artifact.availability else {
        return Ok((3, out));
    };
    let ext = if video { "mp4" } else { "png" };
    if path != &dir.join(format!("{id}.{index}.{ext}")) {
        return Ok(unavailable("unsafe_media_path"));
    }
    let Ok(m) = fs::symlink_metadata(path) else {
        return Ok(unavailable("missing_or_expired"));
    };
    if !private_file(&m)
        || !(1..=MAX_FILE).contains(&m.len())
        || m.modified()?.elapsed().unwrap_or_default() >= MAX_AGE
    {
        return Ok(unavailable("unsafe_or_expired_media"));
    }
    let mut caption = format!("{} / {}", artifact.scenario, checkpoint);
    if !artifact.caption.is_empty() {
        caption.push_str(&format!(" — {}", artifact.caption));
    }
    for check in &artifact.assertions {
        let verdict = if check.passed { "PASS" } else { "FAIL" };
        caption.push_str(&format!(
            "\n{verdict} {} — expected {}, observed {}",
            check.name, check.expected, check.actual
        ));
    }
    out["caption"] = json!(caption);
    let raw = path.to_string_lossy();
    if !raw.contains(['<', '>', '\\']) && !raw.chars().any(char::is_control) {
        out["markdown"] = json!(format!("![Checkpoint {index}](<{raw}>)"));
    }
    Ok((0, out))
}

pub fn prune(dir: &Path) -> Result<()> {
    let mut files = vec![];
    let mut total = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let mut parts = name.split('.');
        let (Some(id), Some(index), Some("png" | "mp4"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(index) = index.parse::<usize>() else {
            continue;
        };
        if !id
            .split_once('-')
            .is_some_and(|(ts, pid)| ts.parse::<u128>().is_ok() && pid.parse::<u32>().is_ok())
        {
            continue;
        }
        // An atomic final report is the completion marker. Leave unlisted files alone.
        let Ok(job) = report::read(dir, Some(id)) else {
            continue;
        };
        let record = &job["artifacts"][index];
        if job["job_id"] != id
            || record["status"] != "available"
            || record["path"] != json!(entry.path())
        {
            continue;
        }
        let Ok(m) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if private_file(&m) {
            total += m.len();
            files.push((m.modified()?, entry.path(), m.len()));
        }
    }
    files.sort();
    for (time, path, size) in files {
        if total <= MAX_TOTAL && time.elapsed().unwrap_or_default() < MAX_AGE {
            break;
        }
        match fs::remove_file(path) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        total -= size;
    }
    Ok(())
}

#[test]
fn quota_removes_oldest_completed_media_first() {
    use std::{os::unix::fs::OpenOptionsExt, time::SystemTime};
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut artifacts = vec![];
    let now = SystemTime::now();
    for index in 0..26 {
        let path = dir.join(format!("100-1.{index}.png"));
        let file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        // Sparse files exercise the real byte limit without writing media.
        file.set_len(MAX_FILE).unwrap();
        file.set_modified(now - Duration::from_secs(index)).unwrap();
        artifacts.push(json!({"status":"available","path":path}));
    }
    report::save(
        &dir.join("100-1.json"),
        &json!({"job_id":"100-1","artifacts":artifacts}),
    )
    .unwrap();
    prune(dir).unwrap();
    assert!(!dir.join("100-1.25.png").exists());
    assert!(dir.join("100-1.24.png").exists());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 26);
}
