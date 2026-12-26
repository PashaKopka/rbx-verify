---
name: rbx-verify
description: Check a Roblox change in a real Studio playtest and show the user a screenshot or gameplay video in the thread. Use after finishing any feature, fix or UI change in a Roblox project (Luau, Studio, Script Sync, an rbx-verify.toml), when asked to test, verify, record or screenshot a Roblox game, to check it on a phone, tablet, console or controller, and to set a Roblox project up for rbx-verify.
---

# Verify Roblox work with rbx-verify

After you finish a change in a Roblox project, verify it yourself and show the
result. Do not ask the user to playtest for you.

## Find the command

Run `rbx-verify` from the project root. If it is not installed, look for a clone
of https://github.com/PashaKopka/rbx-verify on this computer, such as
`~/coding/rbx-verify`, or clone it there, and run its `install.sh`.

- `rbx-verify doctor` lists what this computer and project still need.
- `rbx-verify help verify` explains the options of a command.
- `man rbx-verify` is the full manual, with the configuration, all scenario
  functions, exit codes and the JSON report.

## What must be running

Nothing. The tool opens Studio and the place when they are closed, starts its own
playtest and ends it. Nobody should press Play.

- Opening can take a few minutes. If it fails, `error` says what the user must
  do, such as signing in to Studio.
- On Hyprland, Studio does not take the keyboard focus during a run.
- Studio stays open afterwards. Leave it open. If it is broken, use
  `rbx-verify restart`, and never close or kill it in another way.
- A Studio with another project open is left alone. A second one is started.
- If the run is blocked because someone is playing, leave that playtest alone.
  Tell the user and try again later. Never stop it.
- If Studio cannot be opened, `rbx-verify check` still runs the local checks. Say clearly
  that the change was not tested in the game.

## After every change

1. Sync the scripts to Studio the way the project's own instructions say. The
   tool compares Studio with the disk and refuses to test old code.
2. Make sure a scenario covers the change. Add or update
   `verification/<name>.luau` when none does.
3. Run it.

   ```sh
   rbx-verify verify <scenario> --screenshots --json           # logic
   rbx-verify verify <scenario> --screenshots --video --json   # anything visible
   ```

   If the project has no `[checks]`, use `test` in place of `verify`.
4. Read the result. Fix failures and run it again.
5. For anything a player can see, open the screenshot and look at it. A passing
   scenario can still look wrong.
6. Post the evidence in your reply. `verify` returns ready `markdown`. With
   `test`, embed each `artifacts[].path` whose `status` is `available`:

   ```md
   ![Opening the shop](/absolute/path/from/the/report.mp4)
   ```

   Say what the picture shows, what passed, and what was not tested.

Use a timeout of several minutes, because the command waits in a queue shared
by all agents. Never run around the queue with your own Studio playtest.

| Exit | Meaning | What to do |
| --- | --- | --- |
| 0 | Passed | Post the evidence |
| 1 | Failed, or Studio's scripts differ from disk | Fix or sync, then rerun |
| 2 | Bad configuration or missing tool | Read `error` |
| 3 | Blocked, nothing proven | Report the reason. Not a pass |
| 4 | Files changed during the run | Rerun |
| 5 | Timeout | Check the failure screenshot |
| 6 | Studio or the tool broke, or Studio did not open | Rerun once, then see below |

## When Studio is frozen or black

Do not keep retrying against a broken Studio. Restart it yourself, without asking:

1. When a second run in a row says that Studio is not answering, run
   `rbx-verify restart --json`. It waits for other agents, closes only this
   project's Studio, and only if it is frozen. Then it opens the place again.
2. Use `rbx-verify restart --force --json` when Studio still runs but is broken.
   Signs are a black screenshot although the game should show something, or
   exit 3 from step 1 that names `--force`. Look at the screenshot first. A
   failed test or a script error is not a reason. Force loses unsaved changes in
   a place without Team Create, so ask the user first if the place has none or
   you do not know.
3. Run the check again. If Studio breaks again after one restart, stop and tell
   the user what you saw.

A running playtest that answers is never closed, even with `--force`.

## Phones, tablets and controllers

Add `--device` with one or more names. Each gets its own playtest, reported as
`shop@phone`.

| Name | What the game sees |
| --- | --- |
| `phone`, `tablet` | Touch only, real notch and size. Add `-portrait` to rotate |
| `controller` | A desktop with a gamepad |
| `console` | An Xbox with a gamepad and no mouse |
| `desktop` | No simulation |
| `iphone_16_pro`, `ipad_a16`, ... | Studio's own device ID. A wrong one lists them all |

For UI work run `--device desktop,phone`. Add `tablet` when the layout adapts to
size, and `controller` when input or menus changed.

## Write a scenario

```lua
return {
	client = function(t)
		local gui = game:GetService("Players").LocalPlayer:WaitForChild("PlayerGui")
		local open = t:await("shop button", function()
			local shop = gui:FindFirstChild("Shop")
			return shop and shop:FindFirstChild("Open", true)
		end)
		t:video("open-shop", function()
			task.wait(0.5)
			t.fixture.click(open)
			t:await("shop opened", function() return gui.Shop.Panel.Visible end)
			task.wait(1)
		end, "Opening the shop")
		t:expect("panel visible", gui.Shop.Panel.Visible, true)
		t:checkpoint("shop-open", "The open shop")
	end,
}
```

- `t:await(label, probe, seconds)` waits. Never write a loop without a yield.
- `t:expect(label, actual, expected)` records a result. At least one is needed.
- `t:checkpoint(name, caption)` takes a screenshot. `t:video(name, action,
  caption)` records the action, up to 30 seconds at 30 frames per second.
  Leave short pauses so a person can follow it.
- Games often rebuild a screen just after it opens. Look a control up right
  before you use it, not once at the start.
- `t.fixture.click(gui)` presses a control. On phones and tablets it taps.
- `t.fixture.tap(gui, seconds)` and `t.fixture.drag(gui, Vector2, seconds)` are
  touch only. Drag scrolls lists and moves the touch joystick.
- `t.fixture.button("ButtonA", seconds)` and `t.fixture.stick("left", "up",
  seconds)` need `controller` or `console`. ButtonStart is not available.
- `t.fixture.key(Enum.KeyCode.E)` presses a key, except with a gamepad.
- `t.fixture.device` and `t.fixture.form` tell a scenario where it runs.
- A `server` function can check server state. It runs before `client`.

Test what the player should experience, not that the code ran. Add the name to
`[live] scenarios` in `rbx-verify.toml`.

## Set up a project

Do this when `rbx-verify doctor` reports something missing for the project.

1. Run `rbx-verify init --place ID` in the project root. If you do not know the
   place ID, ask the user. Then complete the file. Use the real folders, the real place ID
   and checks the project already has.

   ```toml
   inputs = ["src", "tests", "verification"]
   defaults = ["analyze"]

   [checks.analyze]
   command = ["luau-analyze", "src"]

   [studio]
   place_id = 123456789

   [studio.mappings]
   ReplicatedStorage = "src/ReplicatedStorage"
   ServerScriptService = "src/ServerScriptService"
   "StarterPlayer/StarterPlayerScripts" = "src/StarterPlayerScripts"

   [live]
   scenarios = ["startup"]
   isolated_startup = true
   timeout_secs = 90
   ```

2. Protect saved data. Playtests run in the real place, so the server must use
   memory-only stores and send no analytics or purchases during them. Do this
   at the very start, before any service loads data.

   ```lua
   local ok, args = pcall(function()
   	return game:GetService("StudioTestService"):GetTestArgs()
   end)
   if ok and type(args) == "table" and args.tag == "rbx-verify/1" then
   	-- Replace every service that saves, reports or charges here.
   	game:GetService("ServerScriptService"):SetAttribute("RbxVerifyIsolated", args.id)
   end
   ```

   Never set the attribute before the replacement is real. The tool cannot
   check it, and a false claim can damage players' data. Cover it with a test.
3. Write `verification/startup.luau` that waits for the first screen, checks it
   and takes a screenshot.
4. Run `rbx-verify doctor`, `rbx-verify check`, `rbx-verify verify-sources`, then
   `rbx-verify verify startup --screenshots --json`.
5. Add a short "Live verification" section to the project's `AGENTS.md` that
   names the scenarios and says to run `rbx-verify verify` after every change and
   to show the user the screenshot or video. Claude reads `CLAUDE.md`, so make sure
   that file includes or links to `AGENTS.md`.

Layout rules, pixel baselines and Open Cloud checks are optional. They are
explained in
[docs/reference.md](https://github.com/PashaKopka/rbx-verify/blob/main/docs/reference.md).

## Limits

- One player only. Scenarios that need two players are reported as blocked.
- Simulated devices show size, notch and input, not real speed or heat.
- The tool never saves, syncs or publishes the place.
- Screenshots and videos stay on this computer and expire after seven days.
  Do not upload or commit them.
