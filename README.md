# rbx-verify

## Task 00 — Studio bridge feasibility

**No-go for automated Play on the observed bridge.** The Linux/Vinegar probe
found RobloxStudio 1.0.0 (MCP 2025-06-18) and one connected Spinner place
(77422247968820) in Play. It left that session alone.

With an existing Studio and `roblox-studio-mcp` on PATH, run the read-only
diagnostic with a positive published place ID. For Spinner, run

```sh
cargo run -- probe 77422247968820
```

The diagnostic emits JSON. Exit 1 means the spike completed with a no-go.
Exit 2 means invalid usage or a failed inspection. This spike never grants
permission to run Play. Run `cargo test` for offline fake-bridge scenarios.

| Capability | Evidence and decision |
| --- | --- |
| Identity | The list supplied a Studio ID, place ID and mode. An active session blocked the Edit recheck. Unpublished files lack a verified identity policy. |
| Ownership and Stop | `start_stop_play` accepts only `studio_id` and `is_start`. No session condition is exposed. A replacement Play session could start between a state check and Stop, even with a CLI lock. |
| Readiness | `execute_luau` exposes a DataModel selector and timeout. Server and Client availability in the list does not prove execution readiness. |
| Log isolation | `get_console_output` accepts only `studio_id`. No cursor or run filter was advertised. Output scoping remains unverified. |
| Viewport | `screen_capture` describes the currently visible Edit or Client viewport. No capture was requested. Visual evidence remains disabled. |

### Reopening the gate

First evaluate whether a Studio-side plugin can bind Start to a unique session
and atomically reject Stop after takeover. Require the same protection on
cancellation and timeout. On lost ownership or disconnection, leave Play alone.
A new schema field alone cannot establish these semantics.

Only after that proof, use an approved isolated place with production access
disabled. Reject stale sources before Start. Require five consecutive cycles
without restarting Studio, valid and deliberately failing assertions in both
contexts, exclusion of prior and unrelated logs, and safe takeover handling.
Verify viewport-only capture separately. None of these live trials ran in
task 00. No plugin is installed or required by this diagnostic.
