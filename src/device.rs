//! Simulated devices a scenario can run on.
use anyhow::{Result, ensure};
use serde_json::{Value, json};

#[derive(Clone)]
pub struct Device {
    /// The name given on the command line. It is part of the scenario's label.
    pub name: String,
    /// Studio's own ID. "default" means no simulation.
    pub id: String,
    pub portrait: bool,
    /// Needs Studio's Controller Emulator.
    pub gamepad: bool,
}

impl Device {
    pub fn parse(name: &str) -> Result<Self> {
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+')),
            "invalid device name {name}"
        );
        let base = name.strip_suffix("-portrait");
        let id = match base.unwrap_or(name) {
            "desktop" | "controller" => "default",
            "phone" => "iphone_16",
            "tablet" => "ipad_10th_generation",
            "console" => "xbox",
            other => other,
        };
        ensure!(
            base.is_none() || !matches!(id, "default" | "xbox"),
            "only phones and tablets have a portrait mode"
        );
        Ok(Self {
            name: name.into(),
            id: id.into(),
            portrait: base.is_some(),
            gamepad: matches!(name, "controller" | "console"),
        })
    }

    /// What the game side needs to know.
    pub fn plan(&self) -> Value {
        json!({"name":self.name,"id":self.id,"gamepad":self.gamepad})
    }
}

/// A scenario on a device is reported and looked up as `shop@phone`.
pub fn label(scenario: &str, device: Option<&str>) -> String {
    match device {
        Some(device) => format!("{scenario}@{device}"),
        None => scenario.into(),
    }
}
