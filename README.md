# rbx-verify

Lets coding agents test their own changes to a Roblox game. The agent runs one
command, which plays the game in Roblox Studio with real clicks, taps and
controller input, and gets back a verdict with screenshots and video to show you.

It works with Claude, Codex and any other agent that can run commands.

## Set it up

Give your agent this, from inside your Roblox project:

> Set up https://github.com/PashaKopka/rbx-verify for this project. Use it to
> check every change you make, and show me a screenshot or video.

The agent finds its instructions in [AGENTS.md](AGENTS.md). To do it by hand:

```sh
git clone https://github.com/PashaKopka/rbx-verify ~/coding/rbx-verify
~/coding/rbx-verify/install.sh

cd ~/my-roblox-game
rbx-verify doctor                    # lists what is missing, with the fix
rbx-verify init --place 123456789    # creates rbx-verify.toml
```

`install.sh` only writes to your home folder:

| What | Where |
| --- | --- |
| The command and the Studio bridge launcher | `~/.local/bin` |
| The manual | `~/.local/share/man/man1` |
| The skill for Codex and other agents | `~/.agents/skills/rbx-verify` |
| A link to it for Claude | `~/.claude/skills/rbx-verify` |

### What you need

- Linux with Roblox Studio in [Vinegar](https://vinegarhq.org), signed in, with
  MCP servers allowed in Studio's Assistant settings
- Rust, to build the command
- `ffmpeg` and `xprop` for smooth video
- A game whose server can run with memory-only data during these playtests. The
  agent sets this up, and [SAVED DATA in the manual](man/rbx-verify.1) explains it

## Use it

```sh
rbx-verify verify shop --screenshots                    # check a change
rbx-verify verify shop --video --device phone,tablet    # on phones and tablets
rbx-verify verify menu --video --device console         # with a controller
```

You don't need to open Studio or press Play. The command opens Studio and the
place when they are closed, starts its own playtest and ends it. It never ends a
playtest you started and never saves or publishes your game. If Studio freezes or
turns black, agents can replace it with `rbx-verify restart`.
On Hyprland, Studio stays in the background and does not take the keyboard focus.

| Command | What it does |
| --- | --- |
| `verify` | Local checks, then a playtest with evidence. Use it after every change |
| `test` | The playtest without the local checks |
| `check` | Only the local checks, without Studio |
| `verify-sources` | Lists scripts that differ between Studio and the disk |
| `doctor`, `init` | Help with the setup |
| `screenshot`, `logs`, `status` | Look at earlier results |
| `capture` | A picture of a playtest you are running yourself |
| `cloud run` | Optional server checks on Roblox's servers |

A test is a small Luau file that says what a player does and should see:

```luau
-- verification/shop.luau
return {
    client = function(t)
        local gui = game:GetService("Players").LocalPlayer.PlayerGui
        local open = t:await("shop button", function()
            return gui:FindFirstChild("OpenShop", true)
        end)
        t.fixture.click(open)
        t:await("shop open", function() return gui.Shop.Panel.Visible end)
        t:expect("panel visible", gui.Shop.Panel.Visible, true)
        t:checkpoint("shop-open", "The open shop")
    end,
}
```

## Limits

- Linux with Vinegar only
- One player per test
- Simulated devices show size, notch and input, not how fast the game runs
- Screenshots and videos stay on your computer and are removed after seven days

## Documentation

- `rbx-verify --help` and `rbx-verify help verify` for commands and options
- `man rbx-verify` for the configuration, writing tests, exit codes and the report
- [skills/rbx-verify/SKILL.md](skills/rbx-verify/SKILL.md), what agents follow
- [docs/reference.md](docs/reference.md), how each part works in detail
- [AGENTS.md](AGENTS.md), for agents that set up or change this tool
