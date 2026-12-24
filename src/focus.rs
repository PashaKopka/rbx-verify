//! Keep Studio from taking the keyboard focus while a run uses it. Studio asks
//! for focus when it opens and when Play starts, and Hyprland may grant that.
//! On other desktops, or if Hyprland refuses, nothing changes.
use std::process::{Command, Stdio};

const RULE: &str = "name='rbx-verify'";

pub struct Background {
    active: bool,
}

impl Background {
    /// The rule covers open Studio windows and those that open later. Clicking
    /// on Studio still focuses it.
    pub fn start() -> Self {
        let active = hyprland(&format!(
            "hl.window_rule({{{RULE},enabled=true,match={{class='(?i)^robloxstudio.*'}},\
             no_initial_focus=true,focus_on_activate=false}})"
        ));
        Self { active }
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        if self.active {
            hyprland(&format!("hl.window_rule({{{RULE},enabled=false}})"));
        }
    }
}

fn hyprland(code: &str) -> bool {
    // Agents started as a service do not have the variable.
    let instance = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_else(|_| "0".into());
    Command::new("hyprctl")
        .args(["-i", &instance, "eval", code])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
