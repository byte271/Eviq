# Eviq

**Eviq by Eusophic**

A coding agent with workspace checkpoints, anchored file edits, and a local session history.
Run it in the terminal, review changes in the browser, or approve a command from a paired iPhone.
One Rust binary serves the terminal and browser. Apache-2.0; no telemetry.

## Design

- **Workspace checkpoints.** Eviq snapshots non-ignored files up to 16 MiB using BLAKE3 before each prompt and after mutating steps. `/undo` and `/rewind` restore captured contents, permission bits and symlinks. Rewinding removes captured files created after the selected checkpoint, even if another program created them. If an ignored or oversized file blocks a restore, Eviq reports a conflict instead of deleting it.
- **Anchored edits.** Every line the model reads carries a content hash (`12:a3f|text`). Edits cite anchors; a stale anchor is rejected with fresh context instead of corrupting the file. Multi-edit calls are atomic. CRLF and missing final newlines are preserved.
- **Fresh views.** Files in the *focus set* are re-read from disk for every request and appended after the cached history. Changes you make in your editor between prompts are detected from the snapshot and reported to the model.
- **Deterministic context compiler.** History is a projection of an append-only log: old tool output folds to one-line summaries, then old turns condense into a ledger. Your prompts are never summarized. Boundaries move in halving epochs, so the request prefix stays byte-identical and the provider cache keeps hitting. Zero extra model calls.
- **Effects-based policy.** Every tool declares `read`, `write` or `exec`. In the default `guarded` mode, reads and (rewindable) edits run freely; shell commands ask unless they are provably read-only (`git status`, `ls`, `rg` … with no redirection or substitution). "Always" approvals remember a command *prefix* (`cargo test`), never an interpreter (`python3 …`). Five modes: `plan` (read-only), `ask`, `guarded`, `auto`, `full` (no approvals, no sandbox). Package installs (`pip install`, `npm i`, `curl … \| sh`, …) ask in every mode but `full`.
- **Subagent roles**: `explore` and `review` are read-only and run in parallel; `implement` and `test`
  work in a private copy of the workspace, and their changes are merged back as one rewindable step
  (files the workspace changed meanwhile are reported as conflicts, not overwritten). Eviq asks
  before each subagent starts unless `subagents = "auto"`. Add roles in `.eviq/agents/*.md`.
- **Teams** run roles in order in one private copy: `fix` is explore → implement → test → review,
  and `docs` is implement → review. A review ending in `VERDICT: changes needed` sends the work back
  (2 and 3 times at most). An incomplete team or a review without final approval does not merge. A file in `.eviq/agents/` with
  `steps: implement, review` and `rounds: 1` defines a team.
- **`/race N`.** N attempts run concurrently in private copies. Inspect any diff, then adopt a completed attempt as one rewindable step. A configured check must pass. Adoption uses the captured files, not the live copy, and stops if a changed path conflicts with your workspace.
- **Background jobs.** `shell` with `background: true` starts dev servers, watchers and long test runs in their own process group; `jobs` reads new output, waits, or kills them. Changes they make are still checkpointed.
- **Auto-verify.** Outside plan mode, a configured `check` runs after checkpointed changes, or at completion if no check has run. Failures go back to the model for repair. Unresolved failures produce a nonzero exit in print mode.
- **Fix proof.** When a passing check is first reached, the task's non-test changes are reverted in a private copy and the check is re-run: a check that still passes cannot show the change works, so the model is asked for a covering test. If it never gains one, completion is reported as unproven instead of verified.
- **Tolerant tool calls.** `<tool_call>` tags, fenced JSON and bare JSON naming a known tool are recovered as real calls; misnamed tools (`read_file`, `Bash`), aliased arguments (`file_path`, `cmd`), stringified arguments and string-typed numbers are repaired against each tool's schema.
- **One native binary.** Raw HTTPS + SSE; no vendor SDKs, no Node, no daemon.

The research behind these choices is in [DESIGN.md](DESIGN.md).

## Privacy

Eviq has no analytics, crash reporting, automatic update check or Eviq account. The model endpoint
you configure receives prompts and their context. Fetches, network-enabled commands, configured MCP
tools and remote clients can also transfer data. Session logs and snapshots are stored on your disk;
`eviq sessions rm` removes the selected log and prunes unneeded snapshot objects:

- `~/.local/share/eviq/projects/<hash>/` — snapshots and session logs (JSONL) per workspace
- `~/.config/eviq/` — your configuration, and `memory.md` (see [Memory](#memory))

Configuration is read only from your own config directory and environment, never from the
workspace. Point Eviq at a local model (Ollama, vLLM, LM Studio) to keep model inference on your machine.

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
mode = "guarded"                # plan | ask | guarded | auto | full
allow = ["cargo test", "npm run"]  # command prefixes that never ask
thinking = 8000                 # extended-thinking budget (Anthropic), 0 = off
reasoning_effort = "medium"     # OpenAI reasoning models
context = 120000                # history token budget before folding
check = "cargo check -q"        # run after every step that changes files
computer = false                # true = `computer` tool: screenshots, mouse, keyboard (X11, macOS)
subagents = "ask"               # ask | auto
system_prompt = "@my-rules.md"  # extra instructions, inline or @file in this directory
system_prompt_replace = false   # true = use them instead of Eviq's own prompt
personality = "warm"            # natural tone, occasional light humor; "plain" = matter-of-fact

[mcp.github]                    # MCP servers over stdio; tools appear as github__<tool>
command = "github-mcp-server"
args = ["stdio"]
env = { GITHUB_TOKEN = "..." }
trusted = false                 # true = treat every tool as read-only (no approval)
```

Project instructions are read from `EVIQ.md`, `AGENTS.md` or `CLAUDE.md` in the workspace root, and
personal instructions from `~/.config/eviq/EVIQ.md`. `eviq prompt` prints the exact system prompt
the model receives.

## Use

```sh
eviq                         # interactive
eviq "add a --verbose flag"  # interactive, starting with a prompt
eviq -c                      # continue the last session in this workspace
eviq -p "explain src/store.rs" > notes.md   # one-shot, answer on stdout
eviq -p --json "run the tests and fix failures" --mode auto   # NDJSON event stream for scripts/CI
eviq -p --race 4 --check "cargo test -q" "fix the flaky parser test"   # 4 attempts, adopt the best passing one
eviq -p --max --check "cargo test -q" "fix the flaky parser test"      # same, each attempt a full subagent team
eviq sessions                # list sessions
eviq sessions rm <id>        # delete a session and the snapshots only it used (--all: everything)
eviq setup                   # choose endpoint, key, model and mode
```

| Command | |
|---|---|
| `/undo` | revert the last prompt: files and conversation (the prompt is put back in the input line) |
| `/rewind [N] [code\|chat]` | list checkpoints, or restore checkpoint N |
| `/diff [N]` | what changed since checkpoint N |
| `/check [CMD\|off]` | show or set the auto-verify command |
| `/race [N] PROMPT` | N parallel attempts in private workspace copies; adopt the best |
| `/max [N] PROMPT` | Eviq Max: like `/race` (default 4), but every attempt is a full subagent team; asks first because it uses many times the tokens |
| `/mode guarded\|ask\|auto` | permission mode |
| `/model NAME` | switch model |
| `/plan`, `/focus +a -b`, `/context`, `/usage` | inspect working state |
| `/new` | fresh conversation (snapshots are kept) |

Typing `/` shows the best-matching command inline (→ accepts it); Tab lists every match, ranked
by prefix, substring, letters in order, then a one-letter typo.

Mention files with `@path` in a prompt to put them in the focus set: the model sees their current
content on every request until you `/focus -path` them. Mentioned images (`@shot.png`; PNG, JPEG,
GIF or WebP up to 5 MB) are attached to the prompt for vision-capable models.

`Ctrl-C` interrupts the agent mid-stream or mid-command.

## Remote

`eviq serve` prints a link to the browser workspace. Its task outline follows the conversation;
**Review** shows pending decisions, checkpoint paths, and edit previews. The printed link has the
token in the URL fragment. Browsers do not send the
fragment in requests; the app moves the token to local storage and sends it only in the
`Authorization` header of its own API calls. The same server has an HTTP API that
accepts prompts, streams events (server-sent events), and asks that device for approvals and
answers. It listens on `127.0.0.1:7420`. `--lan` adds a TLS 1.3 listener on port 7421 for other
devices, with a self-signed certificate that clients pin by its SHA-256 fingerprint, and prints a
pairing link `eviq://pair?...` that carries the address, the fingerprint and the token. `--rotate`
replaces the token and the certificate (all in `~/.config/eviq`, mode 0600), which locks out every
paired device. While it runs, `eviq serve` keeps the system awake (the display can still turn
off) using `systemd-inhibit` on Linux or `caffeinate` on macOS, and says so if the system refuses;
`--allow-sleep` turns that off.
There is no account and no relay.

With `--lan`, the web app also has a **Pair iPhone** button. It shows the same pairing data as a
code of eight rings of dots, with Reed-Solomon error correction that repairs up to 16 damaged
bytes. The iOS app in `ios/` (SwiftUI, iOS 17+) reads it with the camera, or takes the pasted
link. It stores the pairing in the Keychain, pins the certificate, and streams the conversation
with approval and question cards. It has been run in the iOS Simulator; scanning with a real
iPhone camera has not been tested yet. The layout is specified in `src/paircode.rs`.

```sh
eviq serve
curl -H "Authorization: Bearer $TOKEN" localhost:7420/api/state
curl -N -H "Authorization: Bearer $TOKEN" localhost:7420/api/events
curl -H "Authorization: Bearer $TOKEN" -d '{"text":"run the tests"}' localhost:7420/api/prompt
```

On connection, `GET /api/events` replays the last 1,000 events and then sends `ready` with current
state. Clients should wait for `ready` before enabling controls. Reconnecting rebuilds this recent
window, not the entire session history.

Endpoints: `GET /api/state`, `GET /api/events`, `POST /api/prompt`, `POST /api/reply`
(`{"id": N, "answer": "once"|"always"|"deny"}` or `{"id": N, "answers": [...]}`), and
`POST /api/interrupt`, `POST /api/model` (`{"model": "..."}`, applied between prompts), plus `GET /api/pair` with `--lan` (`{"link": ..., "code": hex}`; `code` is
absent when the LAN address is not IPv4).

## Memory

When you state a lasting preference ("from now on, run the full test suite after each change",
"no emoji in commit messages"), the model saves it with the `remember` tool as a `habit`, `like`,
`dislike` or `fact` in `~/.config/eviq/memory.md` (mode 0600, secrets redacted). Every session
puts that list in the system prompt, so habits apply without repeating them. The file is plain
Markdown: read it with `eviq memory` or `/memory`, delete an entry with `eviq memory rm N` or
`/memory rm N`, delete everything with `eviq memory clear`, or edit it by hand. Like the rest of
the prompt, it is sent only to the model endpoint you configure.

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

Six task guides ship inside the binary: `debugging`, `testing`, `refactoring`, `code-review`,
`writing-docs` and `security-review` (source in [guides/](guides)). An installed or project skill
with the same name replaces the built-in one.

Installed skills live in `~/.config/eviq/skills`; projects can ship their own in `.eviq/skills`
(`.agents/skills` and `.claude/skills` are read too).

## Tools the model gets

`read` (anchored lines, directories), `find` (gitignore-aware globs), `grep` (parallel regex, anchored
matches), `edit` (anchored ranges, inserts, or unique exact replacements; atomic), `write`
(refuses to overwrite files it has not seen), `shell` (bash, timeouts, process-group cancellation,
ANSI-cleaned and clipped output, `background: true` for long-running processes), `jobs` (poll, wait,
kill background processes), `outline` (declarations of a file or a whole tree across 20+ languages,
as anchors usable by `edit`), `fetch` (HTTP GET, HTML to readable text; approval is remembered per
host), `plan`, `focus`, `computer` (screenshots, mouse and keyboard when `computer = true`; X11 via `xdotool` and ImageMagick or `scrot`, macOS via `screencapture`, `osascript` and `cliclick`, not yet tested on a Mac), `remember` (saves a habit, like, dislike or fact to local memory), `ask` (questions with free-text, single-choice or multiple-choice answers; non-interactive runs tell the model to assume and say so), `task` (subagent roles), and any tools from configured MCP servers.

## Development

```sh
cargo test       # unit tests plus wire tests against a mock SSE server
cargo clippy --all-targets
```

The code is organized bottom-up: `store` (time machine) → `anchor` (edit engine) → `tools` →
`provider` (Anthropic, OpenAI-compatible, scripted) → `session` (append-only log) → `context`
(compiler) → `policy` → `agent` (loop) → `ui` / `repl`.

## Security

See [SECURITY.md](SECURITY.md) for the threat model, the defenses, and their limits.

## License

Apache-2.0. Copyright 2026 Eusophic. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
