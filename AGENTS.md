# rbx-verify

A command that lets coding agents test Roblox changes in a real Studio playtest
and show the user a screenshot or video.

## The user gave you this repository to set it up

1. Clone it to a permanent folder, such as `~/coding/rbx-verify`, unless it is
   already on this computer. Then run `./install.sh`. It installs the command,
   `man rbx-verify` and the skill for Claude and Codex, all in the user's home
   folder.
2. Go to the user's Roblox project and run `rbx-verify doctor`. It lists what is
   missing and how to fix it. Ask the user to do what only they can, such as
   signing in to Studio.
3. Follow "Set up a project" in
   [skills/rbx-verify/SKILL.md](skills/rbx-verify/SKILL.md). Protecting saved
   data is the part that must not be skipped or guessed.
4. Prove that it works. Run `rbx-verify verify startup --screenshots --json` and
   show the user the picture.
5. From then on, follow the skill after every change you make to the game.

Do not commit or push in the user's project unless they asked.

## You are changing this tool

- `./tests/all.sh` runs formatting, lints and every offline test in about 20
  seconds. Tests use a fake Studio and must never open or contact the real one.
- `src/live.rs` runs playtests, `src/session.luau` is the part inside the game,
  `src/open.rs` opens Studio, `src/probe.rs` talks to the bridge.
- Never end a playtest this tool did not start. Never save, sync or publish a
  place. Only `src/restart.rs` may close Studio, and only this project's.
- When a command or option changes, update its help text in `src/main.rs`,
  `man/rbx-verify.1` and the skill. A test compares the manual with the options.
- Live checks need Studio. Ask before you use it if the user may be working in it.
