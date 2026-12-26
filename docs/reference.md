# Reference

How each part of rbx-verify works, in detail. Start with the
[README](../README.md). `man rbx-verify` is the shorter manual.

- [Local checks](#local-checks)
- [Shared Studio access](#shared-studio-access)
- [Opening Studio](#opening-studio)
- [Restarting a broken Studio](#restarting-a-broken-studio)
- [Verify Studio sources](#verify-studio-sources)
- [Live scenarios](#live-scenarios)
- [Devices and controllers](#devices-and-controllers)
- [Verify an edit with one command](#verify-an-edit-with-one-command)
- [Checkpoint evidence](#checkpoint-evidence)
- [Visual regression checks](#visual-regression-checks)
- [Capture an existing playtest](#capture-an-existing-playtest)
- [Optional Open Cloud checks](#optional-open-cloud-checks)
- [Why the bridge's own Start and Stop are not used](#why-the-bridges-own-start-and-stop-are-not-used)

## Local checks

Run `rbx-verify` from a trusted project root. `rbx-verify init` creates a starter
`rbx-verify.toml` without overwriting an existing file. For example, a project
with a smoke test can use

```toml
inputs = ["src", "tests"]
defaults = ["analyze", "smoke"]
timeout_secs = 120

[checks.analyze]
command = ["luau-analyze", "src", "tests"]

[checks.smoke]
command = ["lune", "run", "tests/smoke.luau"]
timeout_secs = 30
```

- `rbx-verify` and `rbx-verify check` run defaults in order, or all checks in
  alphabetical order if defaults are omitted. Use `rbx-verify check smoke`
  to select a check. Commands run directly with inherited environment and no
  shell expansion. They have your permissions. Only run trusted configurations.
- Include all relevant existing source, scenario and dependency paths in
  `inputs`. Use project-relative files or directories without symlinks.
  BLAKE3 covers paths and contents including untracked files and the config.
  Keep generated outputs outside inputs. Linux inotify also flags transient
  edits during a run. Results describe the shared working directory.
- Each invocation runs one check at a time. Two advisory locks under
  `$XDG_RUNTIME_DIR/rbx-verify` (fallback `/tmp/rbx-verify-UID`) limit
  concurrent checks across callers sharing that runtime directory. The timeout
  starts after acquiring a slot. SIGINT, SIGTERM and timeouts kill the check's
  process group. Checks must not daemonize or escape the group.
- `rbx-verify status` rechecks the fingerprint of the latest completed job
  by start time in this project. `rbx-verify logs JOB_ID` reads the original
  report. Reports remain in `$XDG_STATE_HOME/rbx-verify` (default
  `~/.local/state/rbx-verify`) until manually removed. Treat them as private.
  Each check retains the first 64 KiB of each stream and its argument array.
- Add `--json` for one version 1 JSON object on stdout. Progress goes to
  stderr. Local evidence includes process exit expectations and observed
  codes, plus file and line diagnostics when recognized. The empty
  `artifacts` list reserves screenshot and video records with scenario,
  checkpoint and either an available absolute local path or an unavailable
  reason. Local commands never initiate Studio calls or capture media.

Check exit codes are 0 passed, 1 failed, 2 configuration or missing tool,
3 reserved for blocked, 4 stale, 5 timeout, 6 infrastructure and 130 cancelled.
Cancellation takes priority, followed by stale inputs, then the highest
remaining check code. Reading a historical report succeeds independently of
the original outcome. A changed fingerprint makes `status` exit 4.

## Shared Studio access

Every `probe` joins one FIFO queue across projects using the same user runtime
directory. Local checks use separate slots. For a shorter wait, run
`rbx-verify probe 77422247968820 --wait-secs 30 --timeout-secs 10`.
The defaults are 120 seconds to acquire access and 15 seconds for the entire
read-only inspection. JSON includes `job_id`, `queue_ms`, `acquired` and
`exit_code`. Exit 5 indicates a timeout, 6 a coordination error and 130
cancellation by SIGINT or SIGTERM. The diagnostic retains its original
exit codes 1 and 2 for a completed no-go and a failed inspection.

Tickets are ordered at registration under the queue lock. The kernel releases
locks on process exit. The next caller removes abandoned tickets and inspects
Studio afresh. A suspended process retains its place until it resumes or exits.
The last holder's metadata in `studio.lock` may be stale. Leave the lock files
in place and use the same XDG runtime directory for all agents.

The lease only coordinates CLI processes. Manual Play, a changed target or an
unconfirmed Edit state ends inspection without intervention.

## Opening Studio

`verify`, `test` and `verify-sources` open what is missing. `--no-open` turns
this off, and the run is then blocked (3).

- **Studio is closed.** It is started with `flatpak run org.vinegarhq.Vinegar`
  before the bridge, so both share one Wine server. The place is then opened from
  the start page with the bridge's `open_place`.
- **Studio is on its start page.** The place is opened there.
- **Studio has another place open.** That window is never closed or changed. A
  second Studio is started, which needs a few GB of memory.
- **Studio closes while opening.** It is started once more. A second crash ends
  the run with exit code 6.

Opening may add up to 240 seconds. Others wait in the queue meanwhile. Studio is
left open for the next run, and nothing is saved or published. `studio_opened`
in the report is `studio` or `place`. The user must be signed in to Studio and
allow MCP servers in its Assistant settings.

Studio opens like any other window, so your window manager decides where it
appears and whether it takes the keyboard.

## Restarting a broken Studio

`rbx-verify restart` closes the Studio that has the project's place open and
opens the place again. It holds the queue, so no other job is interrupted.

- **Which Studio.** The process whose log (found through `/proc/PID/fd`) names
  the place as the last one opened. If no Studio answers, also a signed-in one
  that never opened anything. Others are left alone.
- **When.** Without `--force` only if the bridge gets no answer for 23 seconds
  and the log has had no heartbeat for 60. A working Studio logs one about every
  20 seconds, and a frozen one stops.
- **`--force`** skips the log check and also closes a Studio that answers in
  Edit. One that answers during a playtest is never closed.
- **How.** SIGTERM, then SIGKILL after 5 seconds. Nothing is saved.

Exit code 3 means nothing was closed. `closed` lists the ended processes.

## Verify Studio sources

Run `rbx-verify verify-sources --json` from the consumer project. Add a
published place ID and a table mapping slash-separated Studio roots to
existing project-relative directories. For example, a synthetic project
could use the following configuration without any local checks.

```toml
inputs = ["src"]
[studio]
place_id = 42
[studio.mappings]
ReplicatedStorage = "src/shared"
ServerScriptService = "src/server"
"StarterPlayer/StarterPlayerScripts" = "src/player"
"StarterPlayer/StarterCharacterScripts" = "src/character"
```

The verifier joins the same queue as `probe` (default `--wait-secs 120`).
Within `--timeout-secs 30` it confirms that a single Studio has the place open
in Edit mode, runs a
fixed read-only Luau reader in Edit and confirms the same Studio and place
again. Initial discovery allows up to five seconds for Studio to reconnect
to the bridge. The reader receives disk text as JSON data and returns
compact differences to avoid bridge truncation. It never requires project modules, repairs scripts, publishes or
controls Play. A pass describes that snapshot only. It grants no Play
ownership. `status` rechecks disk inputs only.

- Map entire, nonoverlapping Studio subtrees. Root segments accept ASCII
  letters, digits and underscores. Even an empty directory checks for extra
  scripts. Plain `.luau` maps to ModuleScript, `.local.luau` to LocalScript (Legacy),
  and `.client.luau` and `.server.luau` to Script with Client and Server
  RunContext respectively. Nested init scripts name their containing folder.
- Editor text must agree with Source. Disk comparison normalizes CRLF to LF.
  Trailing whitespace differences still fail and are labeled explicitly.
  Reports retain paths and mismatch diagnostics without script bodies.
  The bridge has a 4 MiB total response budget. Truncated or incomplete
  snapshots cannot pass.
- Source verification fingerprints mapped directories, config and all
  declared inputs. Include tests, scenarios and dependencies in inputs.
  A change while queued or inspecting invalidates the run even if reverted.
- Exit 0 means matching sources, 1 differences, 2 configuration or dependency
  error, 3 blocked target or unsupported reader, 4 stale, 5 timeout,
  6 infrastructure failure and 130 cancellation.

## Live scenarios

`rbx-verify test [scenario] --json` starts a playtest in Studio, runs the
scenarios with real input, and ends that playtest.

```toml
[live]
scenarios = ["startup", "inventory", "duel"]
isolated_startup = true          # required, see below
timeout_secs = 90                # per server or client function, 1..600
settle_secs = 8                  # pause between playtests, 0..60
players = { duel = 2 }           # needs more than one client, reported as blocked
ignore_errors = ["Known noise"]  # plain text, matching errors are counted
```

Each name selects a trusted `verification/<name>.luau` file. Omit the
argument to run all of them in order, each in a fresh playtest.

1. Join the shared Studio queue (`--wait-secs`, default 120).
2. Open Studio and the place if needed. Confirm that exactly one Studio has the
   place open, in Edit, and compare its scripts with disk. Differences stop the run, except trailing whitespace.
3. Start Play with a unique run ID and wait for the server and the player.
4. Run the server function, then the client function.
5. End that playtest and confirm Edit.

### Ownership

Play starts with `StudioTestService:ExecutePlayModeAsync`, which refuses to
start beside another playtest. The run ID is stored in the Play server and
read back with `GetTestArgs`. Every command, including the one that ends
Play, first checks the ID inside that same server. Manual Play has no ID,
so it is never driven or ended. The generic Start/Stop tool is never called.

Studio sometimes drops its bridge connection for a few seconds, for example
when another agent closes its own bridge. The run waits for the reconnect and
repeats only commands that are safe to repeat. Play is never started twice.

If the CLI dies, a timer inside the playtest ends it. A playtest started by
a CLI killed before it could attach has no timer yet and must be stopped by
hand. `EndTest` is asynchronous and Roblox does not document what happens if
you stop a test and press Play in the same instant as it is called.

`cleanup` per scenario is `ended`, `left_alone` (you took over),
`not_required` (nothing started) or `unconfirmed` (Studio stopped answering).
Anything but `ended` stops the remaining scenarios.

### Isolated startup

Automated Play runs in your real place, so the project must keep it away from
saved data. When `StudioTestService:GetTestArgs()` returns a table with
`tag == "rbx-verify/1"`, the server must use memory-only services and then set
`RbxVerifyIsolated` on ServerScriptService to `args.id`. Set
`isolated_startup = true` once it does. Without the setting nothing contacts
Studio. Without the attribute the playtest is ended before any scenario runs.
The CLI checks this promise, it cannot enforce it. Test it offline too.

### Writing scenarios

A scenario returns a table with a server and/or client function and optional
setup. For example, a client-only scenario could use

```luau
return {
    client = function(t)
        local player = t:await("local player", function()
            return game:GetService("Players").LocalPlayer
        end)
        t:expect("player joined", player:IsA("Player"), true)
        t:checkpoint("joined")
    end,
}
```

- `t:await(label, probe, seconds)` polls until the probe is truthy. The
  default limit is 20 seconds.
- `t:expect(label, actual, expected)` compares and records. A function with
  no assertion fails.
- `t.fixture.click(guiObject)` and `t.fixture.key(Enum.KeyCode.E)` send real
  input from the client. A hidden or off-screen control is an error. Touch and
  gamepad input are described under Devices and controllers.
- `t:defer(fn)` registers cleanup, run in reverse order.
- Console errors since this playtest started fail the scenario.
- A failed client step adds a `failure` screenshot with `--screenshots`.
- Never yield-free loop. It freezes Studio, and no timeout can stop it.

Exit codes follow the local checks, with one change for mixed results.
A failure (1) or timeout (5) outranks a blocked scenario (3).

Offline tests need Luau and Lune on PATH.

```sh
cargo test --locked -- --include-ignored
luau tests/harness.luau
lune run tests/session.luau
```

## Devices and controllers

`--device` works with `test` and `verify`. Each name gets its own playtest and
is reported as `shop@phone`. Use that label with `screenshot --scenario`.

```sh
rbx-verify verify shop --device phone,tablet-portrait,console --video --json
```

| Name | Studio setup |
| --- | --- |
| `phone`, `tablet` | `iphone_16` and `ipad_10th_generation`, landscape |
| `controller` | No simulated device, Controller Emulator open |
| `console` | `xbox`, Controller Emulator open |
| `desktop` | No simulated device |
| Any Studio device ID | That device. An unknown ID lists all of them |

Phones and tablets accept the suffix `-portrait`. Without `--device`, Studio
stays as you left it.

- The device is chosen in Edit through `StudioDeviceSimulatorService`, so the
  game starts on it. Your own device, orientation and emulator window are put
  back afterwards. If that fails, `device.restore_error` says so. A CLI that is
  killed cannot restore them.
- On phones and tablets `t.fixture.click` taps. `t.fixture.tap(gui, seconds)`
  holds and `t.fixture.drag(gui, offset, seconds)` moves a finger. All three
  use Roblox's `VirtualInput`.
- `t.fixture.button("ButtonA", seconds)` and `t.fixture.stick("left", "up",
  seconds)` press keys that the Controller Emulator turns into `Gamepad1`
  input, for at most 4 seconds. The tool checks that the game received the
  button and presses once more if nothing arrived. It expects the emulator's
  default mappings. ButtonStart opens Roblox's own menu and is not offered.
- Screenshots have the device's exact resolution, including the notch.
- Simulation covers size, notch and input. It says nothing about real speed.

## Verify an edit with one command

After editing, an agent runs one command from the project root.

```sh
rbx-verify verify shop --screenshots --json
rbx-verify verify shop --screenshots --video --visual --viewport desktop --json
```

The project needs `[checks]`, `[studio]` and an isolated `[live]` section.
`--visual` also needs `[visual]`. Without a scenario name every live scenario
runs, and a two-player scenario then blocks the verdict.

1. Run the default local checks. If one fails, stop without contacting Studio.
2. Wait in the shared queue once, for at most `--wait-secs` (default 120).
3. Confirm the place, Edit mode and that Studio's scripts match the disk.
   Different scripts are a failure. The command never syncs or publishes them.
4. Run the scenarios in playtests it owns, end them, and release the queue.
5. Apply the visual rules to what this job captured and write one report.

One file watcher covers the whole run. An edit, even a reverted one, ends the
playtest early and exits 4. A manual or taken-over playtest is left alone and
the run is blocked. Cleanup that cannot be confirmed never passes.

A missing requested screenshot or visual measurement blocks the verdict (3). A
missing clip, or a checkpoint on the server, is listed in `warnings`. Neither
changes the scenario's own result in `checks`.

**Reporting.** Post the returned `markdown` in your own thread. It holds the
verdict, expected and observed values, private evidence paths and the job ID.
Without `--json` the command prints only that text. Look the job up later by
its `job_id`, never by the latest job, which may belong to another agent.
`local` lists the local checks, `queue_ms` the wait, and each entry of
`checks` its `sources` and `cleanup`.

## Checkpoint evidence

`rbx-verify test shop --screenshots --json` requests named frames.
`--video` requests short silent clips and also enables screenshots at
explicit checkpoints. Frames come from the client viewport of the playtest
this command started. Without `isolated_startup` nothing runs, and the report
records an unavailable `media_request`.

In a client scenario, wrap an action in a named video and place checkpoints
after the assertions they illustrate. Use unique names per kind and scenario.

```luau
t:video("purchase", function()
    t:expect("initial balance", t.fixture.balance(), 100)
    t:checkpoint("before", "Shop before purchase")
    t.fixture.buy()
    t:await("purchase reflected", function() return t.fixture.balance() == 90 end)
    t:expect("remaining balance", t.fixture.balance(), 90)
    t:checkpoint("after", "Shop after purchase")
end)
```

The action runs even without a recorder. A frame references the latest
assertion and a clip references all assertions inside the action, including
a failing assertion. Media errors do not change the assertion verdict.
The live runner must supply only requested callbacks. `capture(name)` and
`endVideo(token, discard)` return opaque media IDs. `beginVideo(name)` returns
a recording token. The host must independently stop and discard on takeover
or timeout, including when Luau never returns. Never trust scenario paths.

For retained evidence, run these from the original project root.

```sh
rbx-verify screenshot JOB_ID after --scenario shop --json
rbx-verify screenshot JOB_ID purchase --scenario shop --video --json
```

Use the returned `markdown` in T3 with the plain-text `caption` and its
expected/observed results. Link the absolute `path` if inline rendering
fails. Exit 3 means unavailable evidence. A failed assertion can still
have available media. Historical lookup does not rerun checks.

The host must write private (0600) files named `JOB_ID.INDEX.png` or
`JOB_ID.INDEX.mp4` beside the report before committing it. INDEX is the
zero-based artifact position. Records can include caption, assertion
snapshots and metadata (timestamp_ms, width, height, bytes, duration_ms).
Lookup rejects links, unexpected paths, expired files and files over
20 MiB. Media-requesting runs prune completed, report-listed media after
seven days or above 500 MiB total, oldest first. Cleanup is opportunistic.
Reports remain intact. Never upload media or store it in Git.

Clips record Studio's own window at 30 frames per second for up to 30 seconds,
even while the window is on another workspace. This needs `ffmpeg` with x11grab
and `xprop`. Before recording, the viewport turns magenta for a moment so the
host can find and crop it. No other window is read. A device larger than
Studio's viewport, such as `console`, is scaled down while recording, which can
change its viewport by a pixel. Without these tools the clip
falls back to a few frames per second from the bridge. The artifact's `source`
is `studio_window` or `studio_bridge`.

Studio's own `video_capture` tool answers `NoDeviceSupport` under Wine.

## Visual regression checks

Add a rule per scenario, checkpoint and profile to the live configuration.
This example uses Spinner's startup scenario and the dimensions measured
in one Studio session. Set the profile to the client size you want to test.
Selectors are slash-separated child names relative to PlayerGui. Each
component must be unique among siblings. Rectangles use viewport pixels
in the order `[left, top, width, height]`.

```toml
[visual.profiles]
desktop = [1897, 853]

[[visual.checks]]
scenario = "startup"
checkpoint = "lobby"
profile = "desktop"
required = ["SpinnerLobby/DeskFinder/FindDesk", "SpinnerLobby/DeskFinder/InviteFriends"]
separate = [["SpinnerLobby/DeskFinder/FindDesk", "SpinnerLobby/DeskFinder/InviteFriends"]]
# Optional pixel comparison settings
# baseline = "<approved lowercase BLAKE3 digest of PNG bytes>"
# masks = [[0, 0, 40, 20]]
# tolerance = 2
# max_changed = 10

# Optional offline inputs used only by --simulate
[visual.checks.fixture]
"SpinnerLobby/DeskFinder/FindDesk" = { rect = [837, 767, 224, 58], visible = true }
"SpinnerLobby/DeskFinder/InviteFriends" = { rect = [1073, 767, 224, 58], visible = true }
```

```sh
rbx-verify test startup --visual --viewport desktop --json
rbx-verify test startup --visual --viewport desktop --from-job JOB_ID --json
rbx-verify test startup --visual --viewport desktop --simulate --json
```

- **Live** runs the selected scenarios under the normal isolation and
  ownership checks. At each named client checkpoint it waits up to eight
  samples for stable geometry and checks again after the screenshot.
  It records the viewport, requested profiles, rectangles, visibility and
  ancestor clips with the frame. Missing controls, hidden ancestors, out-of-bounds
  rectangles, clipping and overlaps in listed pairs fail. Touching edges pass.
  Geometry uses axis-aligned rectangles and cannot prove that a different
  layer isn't covering a control.
- **Replay** reads a retained visual job with the same project, place and
  source fingerprint without opening Studio. It checks the original observations
  against the PNG and reports the source verdict separately. Ordinary captures
  lack geometry and cannot substitute for visual jobs.
- **Simulation** uses only the supplied fixtures. Set `visible` to effective
  visibility and supply `clips` as a list of clipping ancestor rectangles.

A rule with `device = "phone"` applies only to runs with `--device phone`, and
the other way round. Set its profile to the device's resolution, such as
`[852, 393]` for `phone` and `[1180, 820]` for `tablet`.

Each selected scenario needs a rule. Omit `--viewport` to check all selected
profiles against the same active client. Without `--device` the CLI does not
resize Studio. A size mismatch, unstable layout or missing screenshot
blocks coverage. Set `require_emulator = true` to demand that Studio itself
reported the simulated device at the checkpoint. Without `--device` that
requirement stays blocked even at matching dimensions. Exit 1 for a failed assertion takes
precedence over 3 for missing coverage. Inspect individual checks for both.

To enable pixel comparisons, place an explicitly approved private RGB/RGBA
PNG beside the job reports as `baseline-DIGEST.png` with mode 0600. Set
`baseline` to its digest before collecting the source job. The CLI never
updates baselines. Images must match the viewport exactly, up to 16,777,216
pixels and 20 MiB. A pixel changes when any channel differs by more than
`tolerance`. Fail above `max_changed` changed pixels. Both default to zero.
Diff PNGs show changes in white, masks in gray and matches in black.
Diffs follow the retention rules above. Approved baselines remain private until
removed by their owner.

## Capture an existing playtest

With one Studio connected, leave Play running with the Client viewport visible.
Use the intended positive place ID. The command needs `roblox-studio-mcp`
and FFmpeg with libx264 on PATH.

```sh
rbx-verify capture 77422247968820
rbx-verify capture 77422247968820 --seconds 6 --json
rbx-verify screenshot JOB_ID first
rbx-verify screenshot JOB_ID last
rbx-verify screenshot JOB_ID play --video
```

The default takes one PNG. With `--seconds 1..10`, the CLI also saves the
last PNG and a silent H.264 MP4 up to 720 pixels tall. It samples Studio's
Client-only screen_capture tool and uses elapsed times to encode at 10 fps.
Slow bridge replies mean repeated video frames. The report's `frames` is
the number of source samples. Use the release build for lower overhead.

The observer uses the shared queue, checks the place, Studio ID and focused
client after each frame, and discards the sequence on a detected change.
It never sends input, changes the camera, starts or stops Play, or reads
the desktop. The bridge cannot distinguish a restart between samples with
identical IDs. This is manual `client_capture` evidence only. It cannot
establish source freshness, emulator identity or scenario results. The
private media lookup and retention rules above apply.

## Optional Open Cloud checks

`cloud run` tests server code in a place version you have already saved to a
private test experience. It runs only when you ask for it. No other command
uses it, and it never opens Studio or publishes a place.

```toml
[cloud]
universe_id = 111                # a dedicated private test experience
place_id = 222
production_universes = [333]     # always refused. Write [] if you have none
key_file = "/path/to/cloud.key"  # optional, your own file with mode 0600
timeout_secs = 60                # scenario time, 1..285
```

```sh
RBX_VERIFY_CLOUD_KEY="$(secret-tool lookup service rbx-verify)" \
  rbx-verify cloud run rules --version 17 --allow-cloud --json
```

Cloud tasks load the place without running its scripts, physics or players.
Scenarios for `rbx-verify test` wait for those, so write separate ones with a
`cloud` function that requires modules and checks them directly.

```luau
return {
    cloud = function(t)
        local rules = require(game:GetService("ReplicatedStorage").Rules)
        t:expect("starting balance", rules.startingBalance, 100)
    end,
}
```

- **Authorization.** `--allow-cloud` is needed on every run. The `rerun`
  field in the report leaves it out.
- **Target.** Before sending code, the CLI asks Roblox whether the universe is
  `PRIVATE` and contains the place. Anything else is blocked. It cannot tell
  whether you listed every production universe, and a private game can still
  hold real saved data.
- **Saved data.** The scenario can call DataStores and other services of that
  test experience, and those writes are real. Keep scenarios read-only.
- **Key.** Use a key limited to the test experience with the
  `universe.place.luau-execution-session:write` scope and no DataStore scopes.
  The CLI reads it from `key_file`, or from `RBX_VERIFY_CLOUD_KEY` if no file
  is set. Keep the file out of Git and out of `inputs`. The key is sent only to
  `apis.roblox.com` and removed from reports. Its scopes are not checked.
- **Provenance.** `cloud` in the report holds the universe, place, version,
  task path and Roblox's timestamps. The task also reports which place and
  version it loaded. A mismatch is blocked. If the server gives version 0,
  `version_confirmed_by` is `endpoint` only.
- **Retries.** Only a 429 answer is submitted again. After any other failure
  `submission` is `unknown`, because a task may exist and Roblox documents no
  way to avoid a duplicate. Reads are retried up to 8 times in a row.
- **Cancelling.** Roblox documents no cancel call. After Ctrl+C or a timeout a
  submitted task runs until its own time limit.
- **Waiting.** `--wait-secs` (default 120) covers other cloud runs by you and
  throttling, and then applies again to Roblox's queue.

A pass has `evidence` set to `cloud_headless_server`. It says nothing about
local edits, the client, rendered UI or how anything looks.

Exit codes follow the local checks. Missing authorization, a refused target or
key, throttling and mismatched provenance are blocked (3).

[Roblox's documentation](https://create.roblox.com/docs/cloud/reference/features/luau-execution)
on 2026-12-23 listed 10 unfinished tasks per place, 5 minutes per task,
5 submissions and 200 task reads per minute, 4 MB scripts and results, and
task data kept for 24 hours. One live run on that date passed, and its server
reported the requested version. Throttling, failures and timeouts have been
tested against a mock only.

The offline test of the in-game part needs Lune. Run `lune run tests/cloud.luau`.

## Why the bridge's own Start and Stop are not used

**No-go for the bridge's own Start/Stop.** Live scenarios use a different
mechanism, described under Live scenarios. The Linux/Vinegar probe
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
Verify viewport-only capture separately. None of these live trials ran. No plugin is installed or required by this diagnostic.
