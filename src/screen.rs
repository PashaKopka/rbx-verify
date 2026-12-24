//! Smooth clips of Studio's own window through Xwayland. Only that window is
//! read, never the desktop, and only the part the game marked as its viewport.
use anyhow::{Context, Result, ensure};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub const FPS: u32 = 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    window: String,
    /// Left, top, width, height in window pixels.
    rect: [usize; 4],
}

impl Area {
    /// Whether a viewport of this many pixels is visible in full.
    pub fn shows(&self, size: &serde_json::Value) -> bool {
        let side = |i: usize| size[i].as_f64().unwrap_or(0.0) - self.rect[i + 2] as f64;
        side(0) <= 2.0 && side(1) <= 2.0
    }
}

fn grab(window: &str) -> Result<Command> {
    let display = std::env::var("DISPLAY").context("no X display")?;
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-v", "error", "-f", "x11grab", "-framerate"])
        .arg(FPS.to_string())
        .args(["-draw_mouse", "0", "-window_id", window, "-i", &display]);
    Ok(cmd)
}

fn windows() -> Result<Vec<String>> {
    let prop = |args: &[&str]| -> Result<String> {
        let out = Command::new("xprop").args(args).output().context("xprop")?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let list = prop(&["-root", "_NET_CLIENT_LIST"])?;
    let ids = list.split(['#', ',']).skip(1).map(str::trim);
    let mut found = vec![];
    for id in ids.filter(|id| id.starts_with("0x")) {
        let class = prop(&["-id", id, "WM_CLASS"])?;
        if class.to_lowercase().contains("robloxstudio") {
            found.push(id.to_owned());
        }
    }
    Ok(found)
}

/// Bounds of the pure magenta area in a binary PPM. Roblox draws its own
/// buttons on top, so the area is not solid.
fn marked(ppm: &[u8]) -> Option<[usize; 4]> {
    let mut at = 0;
    let mut fields = [0; 3];
    if !ppm.starts_with(b"P6") {
        return None;
    }
    at += 2;
    for field in &mut fields {
        while ppm.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        while ppm.get(at)?.is_ascii_digit() {
            *field = *field * 10 + usize::from(ppm[at] - b'0');
            at += 1;
        }
    }
    let [width, height, 255] = fields else {
        return None;
    };
    let pixels = ppm.get(at + 1..)?;
    if width == 0 || pixels.len() != width * height * 3 {
        return None;
    }
    let mut columns = vec![0; width];
    let mut rows = vec![0; height];
    for (i, p) in pixels.as_chunks::<3>().0.iter().enumerate() {
        if p[0] > 240 && p[1] < 15 && p[2] > 240 {
            columns[i % width] += 1;
            rows[i / width] += 1;
        }
    }
    let total: usize = rows.iter().sum();
    let bounds = |counts: &[usize]| {
        let first = counts.iter().position(|n| *n >= 50)?;
        let last = counts.iter().rposition(|n| *n >= 50)?;
        Some((first, last + 1 - first))
    };
    let (x, w) = bounds(&columns)?;
    let (y, h) = bounds(&rows)?;
    // The encoder needs even sizes.
    (total * 10 >= w * h * 7).then_some([x, y, w & !1, h & !1])
}

/// Find the marked viewport. The mark also tells Studio windows apart.
pub fn locate() -> Result<Area> {
    let mut found = vec![];
    for window in windows()? {
        let out = grab(&window)?
            .args(["-frames:v", "1", "-f", "image2pipe", "-c:v", "ppm", "-"])
            .output()?;
        if let Some(rect) = marked(&out.stdout) {
            found.push(Area { window, rect });
        }
    }
    ensure!(found.len() == 1, "Studio's viewport is not recordable");
    Ok(found.remove(0))
}

pub struct Recorder(Child);

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Recorder {
    /// Returns once the first frame is recorded, so the action is never missed.
    pub fn start(area: &Area, file: &Path, limit: Duration) -> Result<Self> {
        let [x, y, w, h] = area.rect;
        let filter = format!("crop={w}:{h}:{x}:{y},scale=-2:trunc(min(720\\,ih)/2)*2");
        let mut cmd = grab(&area.window)?;
        cmd.args(["-t", &limit.as_secs().to_string(), "-an", "-vf", &filter])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-tune"])
            .args(["zerolatency", "-crf", "24", "-maxrate", "4M"])
            .args(["-bufsize", "8M", "-pix_fmt", "yuv420p"])
            .args(["-movflags", "+faststart", "-stats_period", "0.1"])
            .args(["-progress", "pipe:1"])
            .arg(file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().context("run ffmpeg")?;
        let output = child.stdout.take().unwrap();
        let recorder = Self(child);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let frames = line.strip_prefix("frame=");
                if frames.is_some_and(|n| n.trim() != "0") {
                    let _ = tx.send(());
                }
            }
        });
        rx.recv_timeout(Duration::from_secs(3))
            .context("the recorder did not start")?;
        Ok(recorder)
    }

    /// Let ffmpeg finish the file. A recorder that hangs is killed on drop.
    pub fn stop(mut self) -> Result<()> {
        // SAFETY: the child is not reaped yet, so its ID is still ours.
        unsafe { libc::kill(self.0.id() as i32, libc::SIGINT) };
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            if self.0.try_wait()?.is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        anyhow::bail!("the recorder did not finish")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn finds_the_marked_viewport() {
        let (w, h) = (300, 200);
        let mut image = format!("P6\n{w} {h}\n255\n").into_bytes();
        for y in 0..h {
            for x in 0..w {
                let inside = (20..241).contains(&x) && (30..151).contains(&y);
                let button = (30..60).contains(&x) && (35..60).contains(&y);
                let pixel = if inside && !button {
                    [255, 0, 255]
                } else {
                    [20, 20, 20]
                };
                image.write_all(&pixel).unwrap();
            }
        }
        assert_eq!(marked(&image), Some([20, 30, 220, 120]));
        let area = Area {
            window: String::new(),
            rect: [20, 30, 220, 120],
        };
        assert!(area.shows(&serde_json::json!([221, 121])));
        assert!(!area.shows(&serde_json::json!([1920, 1080])));
        assert!(area.shows(&serde_json::Value::Null));
        let header = format!("P6\n{w} {h}\n255\n").len();
        image[header..].fill(20);
        assert_eq!(marked(&image), None);
        assert_eq!(marked(b"P6\n9 9\n255\n"), None);
    }
}
