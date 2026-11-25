# Eviq

**Eviq by Eusophic** · open source CLI and desktop app


A terminal coding agent built from first principles: it can rewind **anything**, it never reasons
from stale file contents, and its context never gets "compacted" by a lossy summary call.
One static Rust binary. Open source (Apache-2.0). **No telemetry, ever.**

```
$ eviq
eviq 0.1.0 · anthropic/claude-sonnet-4-5 · guarded
› the add() function returns wrong results, fix it and prove it
● read calc.py
● grep return
  ⎿ read calc.py (1-2 of 2 lines)
  ⎿ grep /return/ (1 matches in 1 files)
● edit calc.py
  ⎿ (+1 -1)
       2 -     return a - b
       2 +     return a + b
  ◆ checkpoint #2 · 1 file changed · /undo reverts the whole prompt
● $ python3 -c 'import calc; assert calc.add(2,3)==5'
  ⎿ exit 0 (0 lines, 0.1s)
Fixed `add` in calc.py: it subtracted instead of adding.
```

## What is different

| Problem in today's agents | What Eviq does |
|---|---|
| Checkpoints only cover the agent's own edit tool; `npm install`, codegen, `sed -i` and subagents escape rewind | **Whole-tree time machine.** A content-addressed (BLAKE3) snapshot of the workspace is taken before every prompt and after every mutating step. `/undo` and `/rewind` restore files, executable bits, symlinks and deletions exactly, no matter what changed them. Rewinds are themselves checkpointed, so they can be undone. |
| Edits target text the model remembers; if the file changed, the patch lands in the wrong place or fails confusingly | **Anchored edits.** Every line the model reads carries a content hash (`12:a3f|text`). Edits cite anchors; a stale anchor is rejected with fresh context instead of corrupting the file. Multi-edit calls are atomic. CRLF and missing final newlines are preserved. |
| The model reasons over old tool output after files changed | **Fresh views.** Files in the *focus set* are re-read from disk for every request and appended after the cached history. Changes you make in your editor between prompts are detected from the snapshot and reported to the model. |
| "Compaction" asks the model to summarize itself, loses instructions, and costs a full extra call | **Deterministic context compiler.** History is a projection of an append-only log: old tool output folds to one-line summaries, then old turns condense into a ledger. Your prompts are never summarized. Boundaries move in halving epochs, so the request prefix stays byte-identical and the provider cache keeps hitting. Zero extra model calls. |
| Permission prompts for everything, or nothing | **Effects-based policy.** Every tool declares `read`, `write` or `exec`. In the default `guarded` mode, reads and (rewindable) edits run freely; shell commands ask unless they are provably read-only (`git status`, `ls`, `rg` … with no redirection or substitution). "Always" approvals remember a command *prefix* (`cargo test`), never an interpreter (`python3 …`). Five modes: `plan` (read-only), `ask`, `guarded`, `auto`, `full` (no approvals, no sandbox). Package installs (`pip install`, `npm i`, `curl … \| sh`, …) ask in every mode but `full`. |
| Subagents bloat the main context or edit behind your back | **Read-only `task` subagents** run in parallel with a fresh context and return only their report. |
| One sample per task: if the model takes a wrong turn, you pay for it and clean up | **`/race N`.** N attempts at the same prompt run concurrently, each in a private copy of the workspace, ranked by your `check` command. Inspect any attempt's diff, adopt one, and it lands as a single step that `/undo` reverts. The real workspace is untouched until you choose. |
| Long-running commands block the agent or get killed by a timeout | **Background jobs.** `shell` with `background: true` starts dev servers, watchers and long test runs in their own process group; `jobs` reads new output, waits, or kills them. Changes they make are still checkpointed. |
| "Done!" with a broken build | **Auto-verify.** A `check` command (`cargo check -q`, `tsc --noEmit`, `pytest -q`) runs after every step that changed files; failures go straight back to the model in the same turn. |
| Small and local models emit tool calls as plain text, and the agent stalls | **Tolerant tool calls.** `<tool_call>` tags, fenced JSON and bare JSON naming a known tool are recovered as real calls, so local models via Ollama or llama.cpp actually work. |
| Heavy runtimes, SDKs, background services | One native binary. Raw HTTPS + SSE; no vendor SDKs, no Node, no daemon. |

The research behind these choices is in [DESIGN.md](DESIGN.md).

## Privacy

Eviq sends network requests to exactly one place: the model endpoint you configure. There is no
telemetry, analytics, crash reporting, update check, account, or remote logging. Sessions, history
and snapshots stay on your disk:

- `~/.local/share/eviq/projects/<hash>/` — snapshots and session logs (JSONL) per workspace
- `~/.config/eviq/` — your configuration

Configuration is read only from your own config directory and environment, never from the
workspace, so a cloned repository cannot redirect your API traffic or loosen permissions. Point
Eviq at a local model (Ollama, vLLM, LM Studio) and nothing leaves your machine at all.

## What Eviq never does

- **No telemetry, analytics or crash reporting.** There is no such code to switch off.
- **No reads of other tools' credentials.** `eviq import` parses session logs only; it never opens
  `~/.claude.json`, `~/.codex/auth.json` or any key file.
- **No process scanning.** Eviq never lists other processes or their command lines.
- **No hidden instructions.** `eviq prompt` prints the exact system prompt. `system_prompt` in
  `config.toml` (text or `@file`) is appended to it, or replaces it with `system_prompt_replace = true`.
- **No fake deletion.** `eviq sessions rm <id>` removes the log and every snapshot object no other
  session needs; `eviq sessions rm --all` removes everything Eviq stored for the workspace.
- **No stalls on broken MCP servers.** Servers start in parallel once, with a 15 s limit; a dead
  server is reported and skipped.

## Any endpoint, either protocol

Eviq speaks the Anthropic Messages and OpenAI Chat Completions protocols. Claude keys
(`sk-ant-…`) and `/anthropic` endpoints are recognized up front; if an endpoint still rejects the
protocol's route, Eviq tries the other one once and keeps whichever works.

## Bring your sessions

`eviq import` lists the Claude Code and Codex sessions recorded for the current directory;
`eviq import latest` (or a log path) converts one into an Eviq session you continue with
`eviq --resume <id>`. Conversion is local: secrets are redacted, foreign tool calls become compact
transcript lines, and each source log is hashed so it is never imported twice.

## Sandbox

Every command the model runs is confined by the operating system: it can read the machine but
write only the workspace, temp directories and package caches (`~/.cargo`, `~/.npm`, `~/.cache`,
...), and it has no network unless the call sets `network: true`, which shows up in the approval
prompt. Linux uses Landlock (kernel 5.13+, network rules 6.7+); macOS uses Seatbelt. Turn it off
with `--no-sandbox` or `sandbox = false`; allow network for every call with `network = true`.

## Install

```sh
cargo install --git <this repository> --locked
# or from a checkout
cargo build --release && cp target/release/eviq ~/.local/bin/
```

## Configure

Set one environment variable and run `eviq` in a project directory:

```sh
export ANTHROPIC_API_KEY=...        # Anthropic
export OPENAI_API_KEY=...           # or OpenAI
# or any OpenAI-compatible endpoint, including local models:
export EVIQ_PROVIDER=openai EVIQ_BASE_URL=http://localhost:11434/v1 EVIQ_MODEL=qwen3-coder
```

Optional `~/.config/eviq/config.toml`:

```toml
provider = "anthropic"          # or "openai"
model = "claude-sonnet-4-5"
mode = "guarded"                # guarded | ask | auto
allow = ["cargo test", "npm run"]  # command prefixes that never ask
thinking = 8000                 # extended-thinking budget (Anthropic), 0 = off
reasoning_effort = "medium"     # OpenAI reasoning models
context = 120000                # history token budget before folding
check = "cargo check -q"        # run after every step that changes files

[mcp.github]                    # MCP servers over stdio; tools appear as github__<tool>
command = "github-mcp-server"
args = ["stdio"]
env = { GITHUB_TOKEN = "..." }
trusted = false                 # true = treat every tool as read-only (no approval)
```

Project instructions are read from `EVIQ.md`, `AGENTS.md` or `CLAUDE.md` in the workspace root, and
personal instructions from `~/.config/eviq/EVIQ.md`.

## Use

```sh
eviq                         # interactive
eviq "add a --verbose flag"  # interactive, starting with a prompt
eviq -c                      # continue the last session in this workspace
eviq -p "explain src/store.rs" > notes.md   # one-shot, answer on stdout
eviq -p --json "run the tests and fix failures" --mode auto   # NDJSON event stream for scripts/CI
eviq -p --race 4 --check "cargo test -q" "fix the flaky parser test"   # 4 attempts, adopt the best passing one
eviq sessions                # list sessions
```

| Command | |
|---|---|
| `/undo` | revert the last prompt: files and conversation (the prompt is put back in the input line) |
| `/rewind [N] [code\|chat]` | list checkpoints, or restore checkpoint N |
| `/diff [N]` | what changed since checkpoint N |
| `/check [CMD\|off]` | show or set the auto-verify command |
| `/race [N] PROMPT` | N parallel attempts in private workspace copies; adopt the best |
| `/mode guarded\|ask\|auto` | permission mode |
| `/model NAME` | switch model |
| `/plan`, `/focus +a -b`, `/context`, `/usage` | inspect working state |
| `/new` | fresh conversation (snapshots are kept) |

Mention files with `@path` in a prompt to put them in the focus set: the model sees their current
content on every request until you `/focus -path` them. Mentioned images (`@shot.png`; PNG, JPEG,
GIF or WebP up to 5 MB) are attached to the prompt for vision-capable models.

`Ctrl-C` interrupts the agent mid-stream or mid-command (the whole process group is killed); the
workspace is checkpointed, so nothing is lost.

## Skills

A skill is a directory with a `SKILL.md` (front matter `name` and `description`, then
instructions). Eviq lists only names and descriptions in the system prompt and loads a skill's body
when the model calls `skill`, so hundreds of skills cost almost no context.

```sh
eviq skill add https://github.com/anthropics/skills   # every SKILL.md in the repo
eviq skill add ./my-skills/release                    # or a local directory
eviq skill list
eviq skill remove release
```

Installed skills live in `~/.config/eviq/skills`; projects can ship their own in `.eviq/skills`
(`.agents/skills` and `.claude/skills` are read too).

## Tools the model gets

`read` (anchored lines, directories), `find` (gitignore-aware globs), `grep` (parallel regex, anchored
matches), `edit` (anchored ranges, inserts, or unique exact replacements; atomic), `write`
(refuses to overwrite files it has not seen), `shell` (bash, timeouts, process-group cancellation,
ANSI-cleaned and clipped output, `background: true` for long-running processes), `jobs` (poll, wait,
kill background processes), `outline` (declarations of a file or a whole tree across 20+ languages,
as anchors usable by `edit`), `fetch` (HTTP GET, HTML to readable text; approval is remembered per
host), `plan`, `focus`, `task` (read-only subagents), and any tools from configured MCP servers.

## Development

```sh
cargo test       # unit tests plus wire tests against a mock SSE server
cargo clippy --all-targets
```

The code is organized bottom-up: `store` (time machine) → `anchor` (edit engine) → `tools` →
`provider` (Anthropic, OpenAI-compatible, scripted) → `session` (append-only log) → `context`
(compiler) → `policy` → `agent` (loop) → `ui` / `repl`.

## License

Apache-2.0. Copyright 2026 Eusophic. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
