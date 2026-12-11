# Eviq

A coding agent for the command line.

The model reasons. Eviq keeps the workspace, the task, and the record of what actually ran. It is one static binary, it runs on your machine, and it sends nothing home. Apache-2.0. No account. No telemetry.

`v0.1.0` is the first public alpha. Expect breaking changes before stable. Review approvals. Use version control. Snapshots help you rewind; they are not a backup.

[Ten-minute tutorial](docs/TUTORIAL.md) · [Design](DESIGN.md) · [Security](SECURITY.md) · [Roadmap](ROADMAP.md)

## Why Eviq

Most coding agents ask the model to remember the task. Eviq does not.

| | |
|---|---|
| **The workspace is the truth** | Files on disk, checks that ran, and calls you declined are restated before each request. The transcript is not. |
| **History is append-only** | Nothing already sent is rewritten. A broken log is repaired before the next request. When the window is full, older turns fold into exact excerpts. `recall` can still search the original text. |
| **A claim needs evidence** | "Tests pass" is sent back if Eviq never saw a passing run. A named file that does not exist is sent back. A configured check can prove a fix by failing when the change is reverted in a private copy. |
| **Every change can be undone** | The whole workspace is snapshotted before each prompt and after each step: edits, commands, subagents, and your editor. |
| **Commands stay in a sandbox** | Writes are limited to the workspace, temp directories, and package caches. `.git` is read-only. There is no network unless the call asks for it. Linux uses Landlock. macOS uses Seatbelt. |

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh -s -- --version v0.1.0
```

The script downloads the release over HTTPS, checks its SHA-256, runs the binary once, and installs it into `~/.local/bin`. If any step fails, nothing is changed. `--prefix DIR` chooses another location. `--from-source` builds with Cargo:

```sh
cargo install --git https://github.com/byte271/Eviq --tag v0.1.0 --locked
```

## Start

```sh
export ANTHROPIC_API_KEY=...    # or OPENAI_API_KEY
cd your-project
eviq
```

`eviq doctor` checks the config, the endpoint, the sandbox, and the workspace.

A local model:

```sh
EVIQ_PROVIDER=openai \
EVIQ_BASE_URL=http://localhost:11434/v1 \
EVIQ_MODEL=qwen3-coder \
eviq
```

`eviq setup` chooses an endpoint. `eviq login` stores a key, or uses the official ChatGPT sign-in. `eviq login --list` shows which providers are configured, without printing secrets. Claude subscription plans cannot be used by third-party tools.

Built-in endpoints: `meta`, `tokenrouter`, `openrouter`, `gemini`, `deepseek`, `groq`, `mistral`, `xai`, `together`, `fireworks`, `cerebras`, `moonshot`, `qwen`, `zai`, `minimax`, `nvidia`, `huggingface`.

Eviq reads the model you actually connected and picks an execution contract: `native-full`, `native-compact`, `hybrid-compact`, or `plain-action`. The choice and its evidence are printed at startup. Your config still wins.

## Use

```sh
eviq "add a --verbose flag"
eviq -c                                          # continue the last session
eviq -p "explain src/lib.rs"                     # one prompt, answer on stdout
eviq -p --json --mode auto "fix the failing tests"
eviq -p --race 4 --check "cargo test -q" "fix the flaky test"
```

Inside a session:

| | |
|---|---|
| `/undo` `/redo` `/rewind` `/diff` | move through checkpoints |
| `/check` | command run after every change |
| `/review` | a fresh read-only reviewer |
| `/init` | write `EVIQ.md` from the repository |
| `/watch` | act on `eviq!` and `eviq?` comments |
| `/race` `/max` `/team` | parallel attempts, reviewed attempts, a writing team |
| `/tasks` | the persistent queue for this workspace |
| `/think` `/mode` `/model` | effort, permission mode, model |
| `/context` `/usage` | window pressure, token use |
| `!cmd` `@path` | run a command, mention a file |

Enter while it works queues a message. `ctrl+s` sends it after the current step. `ctrl+o` opens a collapsed tool call, thought, or diff. `/help` is the short map. `/help COMMAND` explains one feature.

Permission modes are `plan` (read-only), `ask`, `guarded` (the default), `go`, `auto`, and `full` (no sandbox and no approvals). `go` keeps the sandbox and runs ordinary commands. It still asks before a delete, a push, an install, or the network.

## What the model can call

**Files.** `search`, `read`, `find`, `grep`, `outline`, `edit`, `write`, `shell`, `jobs`, `diagnostics`. GPT models get `apply_patch`.

**The task.** `plan`, `note`, `focus`, `check`, `changes`, `revert`, `recall`. `recall` searches exact session records, including tool input that compression has folded away.

**The web.** `fetch` returns Markdown. `web_search` returns short cited passages. `browser` drives Eviq's own Chrome. Saved logins are filled in only when you approve, and the model never sees the password.

**Delegation.** `task` starts a subagent. Writing subagents work in a private copy and a private `HOME`. Disjoint edits merge one at a time. Overlapping edits conflict. They are not guessed.

**Yours.** MCP tools are named `mcp__<server>__<tool>`. `skill` loads a guide when the task needs it. `computer` is off until `/computer on`.

## Work that outlives one reply

**Editor.** A comment you just saved that ends in `eviq!` is carried out, then deleted. `eviq?` is answered. Comments already in the file, committed comments, and comments Eviq wrote are ignored.

**Queue.** `eviq task` and `/tasks` keep work across sessions. `/tasks plan` proposes a graph of briefs, write scopes, and checks. Nothing is queued until you approve it. `eviq task run --parallel N` runs independent tasks in private copies and merges only disjoint changes. The details of proof, rollback, and retries are in [DESIGN.md](DESIGN.md).

**Skills.** Thirteen skills ship inside the binary, including `toolkit` for documents, data, media, and the machine around the code. Guides load only when needed. `eviq skill add` audits a skill before copying it. `eviq skill enable claude`, `codex`, or `agents` reads skills you already have, in place, after the same audit. A built-in or installed skill keeps its name.

## Configure

Everything is optional. `~/.config/eviq/config.toml`:

```toml
model = "claude-opus-5-5"
effort = "high"             # low | medium | high | xhigh | max
scout = "claude-haiku-5-5"  # optional cheap model for simple questions
mode = "guarded"
check = "cargo test -q"     # failures go back to the model
allow = ["cargo test", "npm run"]

[mcp.github]
command = "github-mcp-server"
args = ["stdio"]

[keys]
send_now = "ctrl+s"

[[hooks]]
on = "after_edit"           # before_tool | after_edit | prompt | done
run = "cargo fmt"
```

`before_tool` can block a call by exiting 2. `after_edit` sees the files that changed. `done` can send a finished task back. Project instructions are read from `EVIQ.md`, then `AGENTS.md`, then `CLAUDE.md`. Project skills and roles load only after `eviq trust add`.

`eviq prompt` prints the exact system prompt. `eviq api serve` exposes a loopback-only broker at `127.0.0.1:8787` for credentials you stored with `eviq login`. It never listens on another address, and it never writes provider keys to its logs.

## Privacy

Three things can leave the machine: requests to the model endpoint you configured, calls you approve, and MCP servers you configured. Sessions and snapshots stay in `~/.local/share/eviq`. `eviq session rm` deletes them.

Windows has no filesystem sandbox yet. Browser and desktop control run as you, outside the sandbox. The limits are listed in [SECURITY.md](SECURITY.md).

## Docs

[Tutorial](docs/TUTORIAL.md) · [Alpha notes](docs/RELEASE-v0.1.0.md) · [Design](DESIGN.md) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md)

Apache-2.0. [LICENSE](LICENSE) · [NOTICE](NOTICE)

**Eviq by Eusophic**
