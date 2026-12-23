//! Observe only an already-running client. Never start, stop or steer Play.
use crate::{
    probe::{self, Bridge},
    report,
};
use anyhow::{Context, Result, ensure};
use base64::prelude::*;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

fn target(b: &mut Bridge, place: u64, wait: bool) -> probe::Result<String> {
    let start = Instant::now();
    loop {
        let list: Value = serde_json::from_str(&b.inspect(None)?)?;
        let studios = list["studios"].as_array().ok_or("invalid Studio list")?;
        if let [s] = studios.as_slice() {
            if s["placeId"] != place {
                return Err("wrong place".into());
            }
            if s["state"]
                .as_str()
                .unwrap_or("")
                .lines()
                .any(|l| l.trim() == "- Focused DataModel in the viewport: Client")
                && s["mode"] != "Edit"
            {
                return Ok(s["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("missing Studio ID")?
                    .into());
            }
        }
        if studios.len() > 1 || !wait || start.elapsed() > Duration::from_secs(8) {
            return Err(format!(
                "expected one visible Play client, found {} studios, mode {}",
                studios.len(),
                list["studios"][0]["mode"]
            )
            .into());
        }
        sleep(Duration::from_millis(250));
    }
}

pub(crate) fn frame(b: &mut Bridge, id: &str, key: &str) -> probe::Result<Vec<u8>> {
    let reply=b.request("tools/call",json!({"name":"screen_capture","arguments":{"studio_id":id,"datamodel_type":"Client","capture_id":key}}))?;
    let image = reply["content"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["type"] == "image"));
    if reply["isError"] == true || image.is_none() {
        return Err(format!(
            "capture failed: {}",
            reply["content"][0]["text"]
                .as_str()
                .unwrap_or("no image")
                .chars()
                .take(240)
                .collect::<String>()
        )
        .into());
    }
    let bytes = BASE64_STANDARD.decode(image.unwrap()["data"].as_str().ok_or("missing image")?)?;
    if bytes.len() > 20 * 1024 * 1024
        || !(bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[255, 216, 255]))
    {
        return Err("unexpected image format or size".into());
    }
    Ok(bytes)
}

pub fn run(r: &mut Value, place: u64, seconds: Option<u64>) -> Result<u8> {
    let mut args = vec!["rbx-verify".to_owned(), "capture".into(), place.to_string()];
    if let Some(n) = seconds {
        args.extend(["--seconds".into(), n.to_string()]);
    }
    r["rerun"] = json!(args);
    r["pid"] = json!(std::process::id());
    r["expected_place"] = json!(place);
    r["evidence"] = json!("none");
    r["media_request"] = json!({"screenshots":true,"video":seconds.is_some()});
    if place == 0 {
        r["error"] = json!("expected a positive place ID");
        return Ok(2);
    }
    let dir = report::private_dir(false)?;
    let tmp = tempfile::tempdir_in(&dir)?;
    let mut times = vec![];
    let result = probe::inspect(place, 30, 30, r, |lease, deadline, cancel, r| {
        let mut b = Bridge::open(lease, deadline, cancel)?;
        probe::initialize(&mut b)?;
        let id = target(&mut b, place, true)?;
        r["studio_id"] = json!(id);
        let start = Instant::now();
        let duration = Duration::from_secs(seconds.unwrap_or(0));
        let mut total = 0;
        loop {
            let time = start.elapsed();
            if !times.is_empty() && time >= duration {
                break;
            }
            let data = frame(
                &mut b,
                &id,
                &format!("Capture_{}_{}", r["pid"], times.len()),
            )?;
            if target(&mut b, place, false)? != id {
                return Err("client changed".into());
            }
            total += data.len();
            if total > 256 * 1024 * 1024 {
                return Err("frame budget exceeded".into());
            }
            fs::write(tmp.path().join(format!("{}.img", times.len())), data)?;
            times.push(time);
            if start.elapsed() >= duration {
                break;
            }
            sleep(Duration::from_millis(100).saturating_sub(start.elapsed() - time));
        }
        Ok(0)
    });
    match result {
        Ok(0) => {}
        Ok(code) => return Ok(code),
        Err(e) => {
            r["error"] = json!(e.to_string());
            return Ok(3);
        }
    }
    let path = tmp.path();
    encode(path, &["-i", "0.img", "-frames:v", "1", "first.png"])?;
    let mut outputs = vec![("first", "png", "screenshot")];
    if let Some(n) = seconds {
        let last = format!("{}.img", times.len() - 1);
        encode(path, &["-i", &last, "-frames:v", "1", "last.png"])?;
        clip(path, &times, Duration::from_secs(n), "play.mp4")?;
        outputs.extend([("last", "png", "screenshot"), ("play", "mp4", "video")]);
    }
    r["frames"] = json!(times.len());
    for (index, (name, ext, kind)) in outputs.into_iter().enumerate() {
        let dest = dir.join(format!("{}.{index}.{ext}", r["job_id"].as_str().unwrap()));
        save(&fs::read(path.join(format!("{name}.{ext}")))?, &dest)?;
        r["artifacts"].as_array_mut().unwrap().push(json!({"scenario":"capture","checkpoint":name,"kind":kind,"status":"available","path":dest}));
    }
    r["evidence"] = json!("client_capture");
    Ok(0)
}

/// Keep media private and never replace an existing file.
pub(crate) fn save(data: &[u8], dest: &Path) -> Result<()> {
    ensure!(
        (1..=20 * 1024 * 1024).contains(&data.len()),
        "invalid output size"
    );
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dest)?
        .write_all(data)?;
    Ok(())
}

/// Encode the sampled `INDEX.img` frames in `dir` as a silent clip.
pub(crate) fn clip(dir: &Path, times: &[Duration], length: Duration, name: &str) -> Result<()> {
    ensure!(times.len() >= 2, "too few frames");
    let mut list = String::new();
    for (i, t) in times.iter().enumerate() {
        let end = times.get(i + 1).copied().unwrap_or(length);
        list += &format!(
            "file '{i}.img'\nduration {:.6}\n",
            end.saturating_sub(*t).as_secs_f64()
        );
    }
    list += &format!("file '{}.img'\n", times.len() - 1);
    fs::write(dir.join("frames.txt"), list)?;
    encode(
        dir,
        &[
            "-f",
            "concat",
            "-safe",
            "1",
            "-i",
            "frames.txt",
            "-t",
            &format!("{:.3}", length.as_secs_f64()),
            "-an",
            "-vf",
            "fps=10,scale=-2:trunc(min(720\\,ih)/2)*2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            name,
        ],
    )
}

pub(crate) fn encode(dir: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("ffmpeg")
        .current_dir(dir)
        .args(["-nostdin", "-v", "error"])
        .args(args)
        .output()
        .context("run ffmpeg")?;
    ensure!(
        output.status.success(),
        "ffmpeg: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
