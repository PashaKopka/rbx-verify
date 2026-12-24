//! Help for setting up a computer and a project. Nothing here contacts Studio.
use crate::{CONFIG, Config};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const SERVICES: [&str; 8] = [
    "ReplicatedFirst",
    "ReplicatedStorage",
    "ServerScriptService",
    "ServerStorage",
    "StarterGui",
    "StarterPack",
    "StarterPlayer/StarterCharacterScripts",
    "StarterPlayer/StarterPlayerScripts",
];

/// Folders that carry the name of the Roblox service they belong to.
fn mappings(root: &Path) -> Vec<(&'static str, String)> {
    let mut found = vec![];
    for service in SERVICES {
        let short = service.rsplit('/').next().unwrap();
        let places = ["src/", ""].map(|base| [service, short].map(|name| format!("{base}{name}")));
        let folder = places.into_iter().flatten().find(|p| root.join(p).is_dir());
        found.extend(folder.map(|folder| (service, folder)));
    }
    found
}

pub fn template(root: &Path, place: Option<u64>) -> String {
    let found = mappings(root);
    let mut inputs: Vec<String> = vec![];
    if root.join("src").is_dir() || found.is_empty() {
        inputs.push("src".into());
    }
    let others = found.iter().map(|(_, folder)| folder.as_str());
    for folder in others.chain(["tests"].into_iter().filter(|f| root.join(f).is_dir())) {
        if !folder.starts_with("src/") {
            inputs.push(folder.into());
        }
    }
    let scripts = if inputs[0] == "src" {
        vec!["src".to_owned()]
    } else {
        found.iter().map(|(_, folder)| folder.clone()).collect()
    };
    let list = |items: &[String]| json!(items).to_string().replace("\",\"", "\", \"");
    let command = [vec!["luau-analyze".to_owned()], scripts].concat();
    let mut out = format!(
        "# Every file that can change a result. `man rbx-verify` explains each setting.\n\
         inputs = {}\ntimeout_secs = 120\ndefaults = [\"analyze\"]\n\n\
         # Add the checks this project already has, such as its unit tests.\n\
         [checks.analyze]\ncommand = {}\n\n",
        list(&inputs),
        list(&command)
    );
    // Without real values these sections would only produce confusing errors.
    let ready = place.is_some() && !found.is_empty();
    let mark = if ready { "" } else { "# " };
    if !ready {
        out += "# Fill in the place ID and the folders, then remove the \"# \" below.\n";
    }
    out += &format!("{mark}[studio]\n{mark}place_id = {}\n", place.unwrap_or(0));
    out += &format!(
        "\n# Studio folders and the project folders they are synced with.\n{mark}[studio.mappings]\n"
    );
    let sample = [("ReplicatedStorage", "src/ReplicatedStorage".to_owned())];
    for (service, folder) in if found.is_empty() {
        &sample[..]
    } else {
        &found
    } {
        out += &format!("{mark}\"{service}\" = \"{folder}\"\n");
    }
    out += "\n# Each name is a file in verification/. Set isolated_startup to true only after\n\
        # the server uses memory-only data during these playtests.\n\
        # See SAVED DATA in `man rbx-verify`.\n\
        # [live]\n# scenarios = [\"startup\"]\n# isolated_startup = true\n# timeout_secs = 90\n";
    out
}

struct Checkup {
    items: Vec<Value>,
}
impl Checkup {
    fn add(&mut self, name: &str, ok: bool, required: bool, fix: &str) {
        let status = match (ok, required) {
            (true, _) => "ok",
            (false, true) => "missing",
            (false, false) => "optional",
        };
        let mut item = json!({"name":name,"status":status});
        if !ok {
            item["fix"] = json!(fix);
        }
        self.items.push(item);
    }
}

fn mentions(dir: &Path, word: &str) -> bool {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|e| e.path()).any(|path| match path.is_dir() {
        true => !path.is_symlink() && mentions(&path, word),
        false => fs::read_to_string(&path).is_ok_and(|text| text.contains(word)),
    })
}

fn computer(all: &mut Checkup) {
    let has = |tool: &str| which::which(tool).is_ok();
    let vinegar = Command::new("flatpak")
        .args(["info", "org.vinegarhq.Vinegar"])
        .output()
        .is_ok_and(|out| out.status.success());
    all.add(
        "Roblox Studio (Vinegar)",
        vinegar,
        true,
        "flatpak install flathub org.vinegarhq.Vinegar, start it once and sign in",
    );
    all.add(
        "roblox-studio-mcp",
        has("roblox-studio-mcp"),
        true,
        "run install.sh from the rbx-verify repository",
    );
    all.add("pgrep", has("pgrep"), true, "install the procps package");
    for tool in ["ffmpeg", "xprop"] {
        all.add(tool, has(tool), false, "needed for smooth video. Install ffmpeg and xprop (xorg-xprop on Arch, x11-utils on Debian)");
    }
    for tool in ["luau-analyze", "lune"] {
        all.add(
            tool,
            has(tool),
            false,
            "only needed if the project's own checks use it",
        );
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let skill = Path::new(&home).join(".agents/skills/rbx-verify/SKILL.md");
    all.add(
        "agent skill",
        skill.is_file(),
        false,
        "run install.sh from the rbx-verify repository",
    );
}

fn project(all: &mut Checkup) {
    let raw = fs::read_to_string(CONFIG);
    let fix = "run `rbx-verify init --place ID` in the project root";
    all.add(CONFIG, raw.is_ok(), true, fix);
    let Ok(raw) = raw else { return };
    let config: Config = match toml::from_str(&raw) {
        Ok(config) => config,
        Err(e) => return all.add("valid configuration", false, true, &e.to_string()),
    };
    all.add(
        "[checks]",
        !config.checks.is_empty(),
        false,
        "add the project's own checks. Without them use `test` in place of `verify`",
    );
    let folders: Vec<_> = config
        .studio
        .iter()
        .flat_map(|studio| studio.folders().cloned())
        .collect();
    all.add(
        "[studio]",
        config.studio.is_some(),
        true,
        "add place_id and [studio.mappings]",
    );
    let Some(live) = config.live else {
        return all.add("[live]", false, true, "add scenarios. See `man rbx-verify`");
    };
    for name in live.names() {
        let file = format!("verification/{name}.luau");
        let exists = Path::new(&file).is_file();
        all.add(&file, exists, true, "write this scenario");
    }
    let marked = folders.iter().any(|f| mentions(f, "RbxVerifyIsolated"));
    all.add(
        "saved data is protected",
        live.isolated() && marked,
        true,
        "follow SAVED DATA in `man rbx-verify`, then set isolated_startup = true",
    );
    let told = ["AGENTS.md", "CLAUDE.md"]
        .iter()
        .any(|f| fs::read_to_string(f).is_ok_and(|text| text.contains("rbx-verify")));
    all.add(
        "instructions for agents",
        told,
        false,
        "add a \"Live verification\" section to AGENTS.md that names rbx-verify",
    );
}

pub fn doctor() -> (u8, Value) {
    let mut sections = json!({"version":1});
    let mut code = 0;
    for (name, look) in [
        ("computer", computer as fn(&mut Checkup)),
        ("project", project),
    ] {
        let mut all = Checkup { items: vec![] };
        look(&mut all);
        if all.items.iter().any(|i| i["status"] == "missing") {
            code = 2;
        }
        sections[name] = json!(all.items);
    }
    sections["status"] = json!(if code == 0 { "ready" } else { "incomplete" });
    sections["exit_code"] = json!(code);
    (code, sections)
}

pub fn print(report: &Value) {
    for section in ["computer", "project"] {
        println!("{section}");
        for item in report[section].as_array().into_iter().flatten() {
            let text = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
            println!("  {:<9} {}", text("status"), text("name"));
            if item["fix"].is_string() {
                println!("            {}", text("fix"));
            }
        }
    }
    println!("{}", report["status"].as_str().unwrap_or_default());
}
