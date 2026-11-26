# Eviq

**Eviq by Eusophic**

A coding agent with workspace checkpoints, anchored file edits, and a local session history.
Run it in the terminal. Apache-2.0; no telemetry.

## Design

- **Workspace checkpoints.** Eviq snapshots non-ignored files up to 16 MiB using BLAKE3 before each prompt and after mutating steps, excluding generated dependency/build/cache trees such as `node_modules`, `target` and `__pycache__`. `/undo` and `/rewind` restore captured contents, permission bits and symlinks. Rewinding removes captured files created after the selected checkpoint, even if another program created them. If an ignored or oversized file blocks a restore, Eviq reports a conflict instead of deleting it.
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
- **Fix proof.** When a passing check is first reached, the task's non-test changes are reverted in a private copy and the check is re-run: a check that still passes cannot show the change works, so the model is asked for a covering test. If it never gains one, completion is reported as unproven instead of verified. When the proof holds, each changed hunk is then undone alone (up to 8): line ranges the check still passes without are named, so you know which parts of the change nothing tested.
- **Small-model protocol.** Local endpoints automatically use a compact system prompt, a six-tool core schema, a plain-text one-action protocol, exact-match editing, short output budgets and failure-aware repair guidance. Malformed textual actions are recovered, indentation-only exact-match misses get a conservative unique-line fallback, duplicate-function/comment-only/no-op edit loops are rejected, and check failures are compacted into observed-vs-expected evidence with targeted language-semantics hints. Set `small_model = false` to opt out or `true` to force it.
- **Tolerant tool calls. `<tool_call>` tags, JSON naming a known tool under any code fence, and bare JSON are recovered as real calls; misnamed tools (`read_file`, `Bash`), aliased arguments (`file_path`, `cmd`), stringified arguments and string-typed numbers are repaired against each tool's schema. A reply that pastes a rewritten function or class for a file the model has read, instead of editing it, has that unit spliced into the file as an ordinary, rewindable edit; a paste Eviq cannot place unambiguously goes back to the model.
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
# or a named service, with its usual key variable:
export EVIQ_PROVIDER=openrouter OPENROUTER_API_KEY=... EVIQ_MODEL=qwen/qwen3-coder
```

Named services: `openrouter`, `gemini`, `deepseek`, `groq`, `mistral`, `xai`, `together`,
`fireworks`, `cerebras`, `moonshot`, `qwen` (DashScope), `zai`, `minimax`, `nvidia`,
`huggingface`. `eviq setup` lists them, finds Ollama, LM Studio and llama.cpp running locally,
and checks a key by listing models before saving it.

A ChatGPT Plus or Pro plan works without an API key: `eviq login` opens OpenAI's
[Sign in with ChatGPT](https://developers.openai.com/siwc) page, you approve plan usage, and
Eviq picks one of your account's models. Usage counts against your plan's limits. The tokens stay
in `~/.config/eviq/chatgpt.json` (owner-only) and are sent only to `auth.openai.com` and
`api.openai.com`. `eviq logout` revokes them at OpenAI and deletes the file.

Claude Pro and Max plans cannot be used: Anthropic allows third-party tools only with API keys.

Optional `~/.config/eviq/config.toml`:

```toml
provider = "anthropic"          # "openai", or a named service above
model = "claude-sonnet-4-5"
mode = "guarded"                # plan | ask | guarded | auto | full
allow = ["cargo test", "npm run"]  # command prefixes that never ask
thinking = 8000                 # extended-thinking budget (Anthropic), 0 = off
reasoning_effort = "medium"     # OpenAI reasoning models
context = 120000                # history token budget before folding
small_model = true              # compact one-action protocol; auto-detected for local endpoints
temperature = 0.2               # small-model default; unset uses the provider default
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
eviq -p "explain src/snapshot.rs" > notes.md   # one-shot, answer on stdout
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
| `/redo` | put back what the last `/undo` or `/rewind` removed |
| `/rewind [N] [code\|chat]` | list checkpoints, or restore checkpoint N |
| `/diff [N]` | what changed since checkpoint N |
| `/check [CMD\|off]` | show or set the auto-verify command |
| `/race [N] PROMPT` | N parallel attempts in private workspace copies; adopt the best |
| `/max [N] PROMPT` | Eviq Max: like `/race` (default 4), but every attempt is a full subagent team; asks first because it uses many times the tokens |
| `/mode guarded\|ask\|auto` | permission mode |
| `/model NAME` | switch model |
| `/plan`, `/focus +a -b`, `/context`, `/usage` | inspect working state |
| `/fork [N]` | continue in a new session branched at checkpoint N; the original is kept and resumable |
| `/name NAME` | name the session; `eviq --resume NAME` opens it |
| `/btw QUESTION` | side question; neither it nor the answer joins the conversation |
| `/copy`, `/export [FILE]` | copy the last reply (OSC 52, works over SSH); write the conversation as Markdown |
| `/new` | fresh conversation (snapshots are kept) |
| `!CMD`, `!!CMD` | run a shell command yourself; `!` shows its output to the model with your next prompt, `!!` keeps it private |
| type while it works | press Enter to steer: the model sees the line at its next step |

Typing `/` shows the best-matching command inline (→ accepts it); Tab lists every match, ranked
by prefix, substring, letters in order, then a one-letter typo.

Files a prompt names, as `@path` or as a bare path like `src/lib.rs`, join the focus set (typing
`@` shows the best fuzzy match inline; Tab lists the rest): the model sees their current
content on every request until you `/focus -path` them. Mentioned images (`@shot.png`; PNG, JPEG,
GIF or WebP up to 5 MB) are attached to the prompt for vision-capable models.

`Ctrl-C` interrupts the agent mid-stream or mid-command.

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

In small-model mode the roster is the six coding essentials (`read`, `find`, `grep`, `edit`, `write`, `shell`) with compact schemas; file views and edit echoes are plain text, and `edit` exposes exact old/new replacement rather than anchor arithmetic. The full roster is  `find` (gitignore-aware globs), `grep` (parallel regex, anchored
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
