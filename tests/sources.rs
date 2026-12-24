use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

fn run(case: &str, exit: i32) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for path in ["src/Client", "server", "player", "character"] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    fs::write(
        root.join("rbx-verify.toml"),
        r#"inputs = ["src"]
[studio]
place_id = 42
[studio.mappings]
ReplicatedStorage = "src"
ServerScriptService = "server"
"StarterPlayer/StarterPlayerScripts" = "player"
"StarterPlayer/StarterCharacterScripts" = "character"
"#,
    )
    .unwrap();
    for file in [
        "src/Client/init.client.luau",
        "src/Shared.luau",
        "server/Start.server.luau",
        "player/Input.local.luau",
    ] {
        fs::write(root.join(file), "private").unwrap();
    }
    if case == "collision" {
        fs::write(root.join("src/Client.luau"), "").unwrap()
    }
    let exe = root.join("roblox-studio-mcp");
    fs::write(&exe, include_str!("bridge.sh")).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let mut scripts = json!([
        {"path":"ReplicatedStorage/Client","class":"Script","context":"Client","matches":true},
        {"path":"ReplicatedStorage/Shared","class":"ModuleScript","matches":true},
        {"path":"ServerScriptService/Start","class":"Script","context":"Server","matches":true},
        {"path":"StarterPlayer/StarterPlayerScripts/Input","class":"LocalScript","context":"Legacy","matches":true}
    ]);
    if case == "diff" {
        scripts[0]["context"] = json!("Server");
        scripts[1]["matches"] = json!(false);
        scripts[1]["line"] = json!(1);
        scripts[2]["issue"] = json!("unreadable");
        scripts[3]["path"] = json!("StarterPlayer/StarterCharacterScripts/Extra");
        let dupe = scripts[0].clone();
        scripts.as_array_mut().unwrap().push(dupe);
    }
    if case == "unsaved" {
        scripts[1]["issue"] = json!("editor_differs_from_source")
    }
    let mut edit = json!({"place":42,"roots":["ReplicatedStorage","ServerScriptService","StarterPlayer/StarterCharacterScripts","StarterPlayer/StarterPlayerScripts"],"count":scripts.as_array().unwrap().len(),"scripts":scripts});
    if case == "partial" {
        edit["count"] = json!(5)
    }
    if case == "other" {
        edit["place"] = json!(99)
    }
    let reply = json!({"jsonrpc":"2.0","id":if case=="delayed" {7} else {6},"result":{"content":[{"type":"text","text":edit.to_string()}]}});
    fs::write(root.join("edit-reply"), format!("{reply}\n")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rbx-verify"))
        .current_dir(root)
        .env("PATH", root)
        .env("XDG_RUNTIME_DIR", root)
        .env("XDG_STATE_HOME", root)
        .env_remove("QUEUE_TRACE")
        .env("CASE", case)
        .args(["verify-sources", "--no-open", "--json"])
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(exit), "{case}: {result}");
    assert!(!result.to_string().contains("private"));
    let calls = fs::read_to_string(root.join("calls")).unwrap_or_default();
    let mut reads = 0;
    for line in calls.lines().skip(3) {
        let msg: Value = serde_json::from_str(line).unwrap();
        match msg["params"]["name"].as_str().unwrap() {
            "list_roblox_studios" | "get_studio_state" => (),
            "execute_luau" => {
                reads += 1;
                let args = &msg["params"]["arguments"];
                assert_eq!(args["studio_id"], "a");
                assert_eq!(args["datamodel_type"], "Edit");
                assert!(
                    args["code"]
                        .as_str()
                        .unwrap()
                        .ends_with(include_str!("../src/read_sources.luau"))
                );
            }
            other => panic!("unexpected call {other}"),
        }
    }
    assert_eq!(
        reads,
        usize::from(!matches!(
            case,
            "collision" | "wrong" | "play" | "unpublished" | "ambiguous" | "takeover"
        ))
    );
    result
}

#[test]
fn matches_all_roots_and_reports_differences() {
    run("delayed", 0);
    assert_eq!(run("ok", 0)["script_count"], 4);
    let diff = run("diff", 1);
    for kind in [
        "extra",
        "missing",
        "changed",
        "wrong_class",
        "unreadable",
        "duplicate",
    ] {
        assert!(
            diff["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["kind"] == kind)
        );
    }
    assert_eq!(
        run("unsaved", 1)["issues"][0]["kind"],
        "editor_differs_from_source"
    );
    run("collision", 2);
}
#[test]
fn rejects_unverified_targets_and_partial_snapshots() {
    for case in [
        "wrong",
        "play",
        "unpublished",
        "ambiguous",
        "takeover",
        "post_play",
        "post_replace",
        "other",
    ] {
        run(case, 3);
    }
    for case in ["partial", "broken"] {
        run(case, 6);
    }
}
#[test]
fn detects_changes_including_reverted_edits() {
    for case in ["transient", "added", "deleted", "changed"] {
        assert_eq!(run(case, 4)["stale"], true);
    }
}
