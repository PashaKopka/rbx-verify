# Task 00 · StudioTestService on Linux/Vinegar

**No-go for unattended control.** The Rust CLI and queue remain read-only
toward Studio. The synthetic fixture has no dependency on Spinner.

## Live trial · 2026-12-23

Studio 0.751.0.7511598 ran under Vinegar 1.9.4. Offline startup failed, so
the trial used normal Studio sign-in with an unpublished local file, zero
place and universe IDs and HTTP disabled. The DataModel marker did not
survive loading the file. The fixture now carries it on its server script.

The temporary plugin did not report a launch and was removed. The live
runs used MCP Edit execution of the launcher logic with the protocol inlined,
a per-file marker and fresh GUIDs. Each server used GetTestArgs and returned
both flags via EndTest. Only the server fixture issued EndTest. No generic
Stop was sent. The Edit task continued after the MCP caller disconnected.

With two seconds before each start, the first four runs correctly reported
pass, server failure, client failure and pass. Studio crashed while creating
the fifth Play session, before a result. The crash cause is unknown.

After a fresh launch with eight seconds before each start, five consecutive
cycles completed without restarting. All five result IDs matched their
respective starts. Server/client flags were true/true, false/true, true/false,
true/true and true/true, as expected. MCP confirmed Edit afterward. One
successful retry does not establish a safe delay. No manual takeover or
delayed teardown race was induced. A disconnected launcher continuing to
start tests is unsuitable for unattended use without a fresh ownership check.

## Manual Play check · 2026-12-23

After the five-cycle retry, the first manual F5 crashed Studio while it was
creating the server tab, before any guard checks ran. Cause unknown.
In fresh Studio with no trial plugin, the user started Play in the same
unpublished file. Two checks across a bridge disconnect and reconnect
observed the same PlayClient DataModel (4), with server time advancing
from 21.89 to 34.22 seconds. EditModeActive was false, GetTestArgs returned
nil and the fixture created no reply channel.

The protocol used real Studio state with Start and EndTest replaced by
counters. Each check blocked launch and rejected five synthetic callbacks
(expired, cancelled, disconnected, detached, late). Both counters stayed
zero. This covers an already-running manual session. It does not test a
real EndTest already pending when a replacement starts.

## Evidence

Roblox's [API reference](https://create.roblox.com/docs/reference/engine/classes/StudioTestService)
and [official source descriptions](https://github.com/Roblox/creator-docs/blob/main/content/en-us/reference/engine/classes/StudioTestService.yaml)
describe a yielding plugin call, ExecutePlayModeAsync, which errors on an
existing test. External termination returns nil. GetTestArgs normally yields
nil for manual Play and has a documented client limitation. Only the server
reads it here. A fresh RemoteEvent carries the case and run ID to one client.
The server returns both assertion flags through EndTest. Only this structured
result is scoped. No general console isolation or viewport evidence is claimed.

EndTest can end manual tests and completes asynchronously. Server-only access
and the current DataModel checks narrow the risk. The reference does not
specify what happens to pending teardown across replacement. A run ID
correlates replies but cannot constrain the engine's eventual target.

[Studio requirements](https://create.roblox.com/docs/studio/setup) list Windows
and macOS. [Vinegar](https://github.com/vinegarhq/vinegar) provides a third-party
Linux path. Local Flatpak 1.9.4 has Studio version-f4c79f07a7ec40d0. Its
executable contains all four API names including EditModeActive. This verifies
neither availability at runtime nor behavior under Wine.

## Reproduce offline

From this directory with Luau, Lune and Rojo on PATH, run

```sh
set -eu
luau-compile --null *.luau
luau-analyze Protocol.luau Test.luau
luau Test.luau
lune run Wiring.luau
out=$(mktemp -d)
rojo build plugin.project.json -o "$out/plugin.rbxm"
rojo build fixture.project.json -o "$out/fixture.rbxl"
```

Wiring runs the disabled launcher first, then arms only an in-memory copy
against fake services. It checks five sequential cycles including both
planted failures. Test exercises the protocol and contrasts two hypothetical
async dispatch implementations. One can end a replacement despite identical
pre-call checks. This is a counterexample to the proposed proof, not evidence
of an engine defect.

The server expires its result after 15 seconds. Timeout, player removal and
script destruction only abandon the callback. A lost external runner has
no control channel or recovery Stop. No CLI cancellation is wired. A stalled
test may remain open indefinitely and a disconnected runner may miss a
normal completion. Never retry or clean up an unknown session.

## Gate to reopen

Require explicit approval for a disposable local fixture and plugin trial
with production/API access disabled and no manual session in use. Establish
engine-level session binding or exclusion of replacement until teardown
completes before relying on EndTest. Do not risk a user's manual session.
Use sacrificial sessions to check takeover before and after the completion
request, stale deadlines, cancellation, client loss, plugin unload and
runner crash. Confirm replacement survival and no delayed cross-session
results. Require five consecutive cycles without restarting Studio, fresh
IDs, both contexts passing and independently failing as planted, and
verified isolation. Keep live control disabled if any guarantee is missing.
