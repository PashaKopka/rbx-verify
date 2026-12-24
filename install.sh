#!/usr/bin/env bash
# Installs rbx-verify for the current user: the command, its manual, the Studio
# bridge launcher and the skill for Claude and Codex. Safe to run again, and no
# root access is needed.
set -euo pipefail
cd "$(dirname "$0")"
if ! command -v cargo >/dev/null; then
    echo "Rust is missing. Install it from https://rustup.rs and run this again." >&2
    exit 1
fi
cargo build --release --locked
bin="$HOME/.local/bin"
install -Dm755 target/release/rbx-verify "$bin/rbx-verify"
install -Dm644 man/rbx-verify.1 "$HOME/.local/share/man/man1/rbx-verify.1"

if command -v roblox-studio-mcp >/dev/null; then
    echo "Kept the existing $(command -v roblox-studio-mcp)"
else
    install -Dm755 scripts/roblox-studio-mcp "$bin/roblox-studio-mcp"
fi

# Codex and other agents read ~/.agents/skills. Claude reads ~/.claude/skills.
skill="$HOME/.agents/skills/rbx-verify"
if [ -L "$skill" ]; then
    echo "Kept the linked skill $skill -> $(readlink "$skill")"
else
    install -Dm644 skills/rbx-verify/SKILL.md "$skill/SKILL.md"
fi
claude="$HOME/.claude/skills/rbx-verify"
if [ ! -e "$claude" ] && [ ! -L "$claude" ]; then
    mkdir -p "${claude%/*}"
    ln -s ../../.agents/skills/rbx-verify "$claude"
fi

echo "Installed $("$bin/rbx-verify" --version) in $bin"
case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "Add $bin to PATH, then open a new shell." ;;
esac
echo "Next, in your Roblox project: rbx-verify doctor"
