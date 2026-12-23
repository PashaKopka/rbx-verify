use anyhow::{Result, ensure};
use inotify::{Inotify, WatchDescriptor, WatchMask};
use std::{
    collections::HashMap,
    fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Default)]
pub struct Snapshot {
    watcher: Option<Inotify>,
    // A file input also needs its parent watched for atomic replacements.
    names: HashMap<WatchDescriptor, Vec<PathBuf>>,
    // Reading events consumes them, so a reverted edit must be remembered.
    dirty: bool,
}
impl Snapshot {
    pub fn start() -> Result<Self> {
        Ok(Self {
            watcher: Some(Inotify::init()?),
            ..Self::default()
        })
    }
    fn watch(&mut self, path: &Path, file: Option<PathBuf>) -> Result<()> {
        if let Some(w) = &self.watcher {
            let mask = WatchMask::MODIFY
                | WatchMask::CREATE
                | WatchMask::DELETE
                | WatchMask::MOVE
                | WatchMask::DELETE_SELF
                | WatchMask::MOVE_SELF
                | WatchMask::ATTRIB;
            let wd = w.watches().add(path, mask)?;
            let names = self.names.entry(wd).or_default();
            names.push(file.unwrap_or_default());
        }
        Ok(())
    }
    pub fn changed(&mut self) -> Result<bool> {
        let mut buf = [0; 16384];
        while !self.dirty {
            match self.watcher.as_mut().unwrap().read_events(&mut buf) {
                Ok(mut events) => {
                    if events.any(|e| {
                        self.names.get(&e.wd).is_none_or(|names| {
                            e.name.is_none_or(|name| {
                                names
                                    .iter()
                                    .any(|n| n.as_os_str().is_empty() || n == Path::new(name))
                            })
                        })
                    }) {
                        self.dirty = true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(true)
    }
    pub fn hash(&mut self, inputs: &[PathBuf]) -> Result<String> {
        let mut hash = blake3::Hasher::new();
        for path in inputs {
            ensure!(
                path.components().next().is_some()
                    && path.components().all(|c| matches!(c, Component::Normal(_))),
                "expected project-relative input: {}",
                path.display()
            );
            for p in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
                ensure!(!p.is_symlink(), "symlink input: {}", p.display());
            }
            if path.is_file() {
                let parent = path.parent().unwrap();
                self.watch(
                    if parent.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        parent
                    },
                    Some(path.file_name().unwrap().into()),
                )?;
            }
            self.visit(path, &mut hash)?;
        }
        Ok(hash.finalize().to_hex().to_string())
    }
    fn visit(&mut self, path: &Path, h: &mut blake3::Hasher) -> Result<()> {
        let kind = fs::symlink_metadata(path)?.file_type();
        let bytes = path.as_os_str().as_encoded_bytes();
        h.update(&(bytes.len() as u64).to_le_bytes()).update(bytes);
        if kind.is_dir() {
            self.watch(path, None)?;
            h.update(b"d");
            let mut entries = fs::read_dir(path)?
                .map(|e| e.map(|e| e.path()))
                .collect::<io::Result<Vec<_>>>()?;
            entries.sort();
            for entry in entries {
                self.visit(&entry, h)?
            }
        } else {
            ensure!(kind.is_file(), "unsupported input: {}", path.display());
            self.watch(path, None)?;
            h.update(b"f").update(
                blake3::Hasher::new()
                    .update_reader(fs::File::open(path)?)?
                    .finalize()
                    .as_bytes(),
            );
        }
        Ok(())
    }
}
