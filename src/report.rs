use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    env, fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Screenshot,
    Diff,
    Video,
}
#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Availability {
    Available {
        #[serde(deserialize_with = "absolute")]
        path: PathBuf,
    },
    Unavailable {
        reason: String,
    },
}
fn absolute<'de, D: serde::Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
    let p = PathBuf::deserialize(d)?;
    if !p.is_absolute() {
        return Err(serde::de::Error::custom("expected absolute local path"));
    }
    Ok(p)
}
#[derive(Serialize, Deserialize, PartialEq, Debug)]
pub struct Artifact {
    pub kind: Kind,
    pub scenario: String,
    pub checkpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub caption: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assertions: Vec<Assertion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MediaMetadata>,
    #[serde(flatten)]
    pub availability: Availability,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
pub struct Assertion {
    pub name: String,
    pub expected: Value,
    pub actual: Value,
    pub passed: bool,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
pub struct MediaMetadata {
    pub timestamp_ms: u64,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub duration_ms: Option<u64>,
}

pub fn private_dir(runtime: bool) -> Result<PathBuf> {
    let uid = unsafe { libc::geteuid() };
    let key = if runtime {
        "XDG_RUNTIME_DIR"
    } else {
        "XDG_STATE_HOME"
    };
    let base = env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let dir = if let Some(base) = base {
        base.join("rbx-verify")
    } else if runtime {
        PathBuf::from(format!("/tmp/rbx-verify-{uid}"))
    } else {
        env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .context("set HOME or XDG_STATE_HOME")?
            .join(".local/state/rbx-verify")
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let m = fs::symlink_metadata(&dir)?;
    ensure!(
        m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0,
        "unsafe directory {}",
        dir.display()
    );
    Ok(dir)
}
pub fn save(path: &Path, report: &Value) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let file = fs::File::create_new(&tmp)?;
    serde_json::to_writer(&file, report)?;
    fs::rename(tmp, path)?;
    Ok(())
}
pub fn read(dir: &Path, id: Option<&str>) -> Result<Value> {
    if let Some(id) = id {
        ensure!(
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit() || b == b'-'),
            "invalid job ID"
        );
        return Ok(serde_json::from_slice(&fs::read(
            dir.join(format!("{id}.json")),
        )?)?);
    }
    let project = env::current_dir()?;
    let mut files = fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    for file in files
        .into_iter()
        .rev()
        .filter(|p| p.extension().is_some_and(|s| s == "json"))
    {
        let report: Value = serde_json::from_slice(&fs::read(file)?)?;
        if report["project"] == serde_json::json!(project) {
            return Ok(report);
        }
    }
    anyhow::bail!("no completed jobs for this project")
}

#[test]
fn media_contract() {
    for record in [
        serde_json::json!({"kind":"video","scenario":"shop","checkpoint":"buy","status":"available","path":"/tmp/test.mp4"}),
        serde_json::json!({"kind":"screenshot","scenario":"shop","checkpoint":"buy","status":"unavailable","reason":"disabled"}),
    ] {
        let artifact: Artifact = serde_json::from_value(record.clone()).unwrap();
        assert_eq!(serde_json::to_value(artifact).unwrap(), record);
    }
    assert!(serde_json::from_str::<Artifact>(r#"{"kind":"video","scenario":"shop","checkpoint":"buy","status":"available","path":"relative"}"#).is_err());
}
