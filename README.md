# Eviq

A coding agent for the command line. Eviq keeps track of the workspace, the task and what actually
ran, so the model only has to reason. It works with any model, runs on your machine, and is licensed
under Apache-2.0 with no telemetry.

> **Alpha:** `v0.1.0` is the first public alpha. Expect breaking changes before stable;
> use snapshots or version control, review approvals, and do not treat snapshots as backups.

- **It does not forget.** Before each request Eviq appends a task brief built from the workspace and
  from real results. It holds the request, plan, notes, changed files, latest check results, stale
  reads and the calls you declined.
- **Sessions do not break.** The conversation is append-only and is repaired before every request.
  Dropped streams are retried. A request too big for the context window folds older history and
  tries again.
- **Claims are checked.** If a reply says tests pass but no passing run was seen, or names a changed
  file that does not exist, Eviq sends it back to the model. When a check is configured, a fix is
  proven by reverting it in a private copy and showing the check then fails.
- **Every change can be undone.** The whole workspace is snapshotted before each prompt and after
  each step, whether the change came from an edit, a command, a subagent or your editor. The model
  can roll back its own failed attempt.
- **Commands are sandboxed.** Commands can write only to the workspace, temp directories and package
  caches, and `.git` is read-only. They get no network unless the call asks for it. Linux uses
  Landlock and macOS uses Seatbelt.
- **Your editor can drive it.** Save a comment that ends in `eviq!` in any editor and Eviq makes the
  change, then deletes the comment. End it in `eviq?` and Eviq answers. Only comments you just
  wrote count: not ones already there, committed ones, or ones Eviq wrote.

Eviq fingerprints the model you actually connected — provider, endpoint, server-reported context,
native-tool support, architecture, parameter size and quantization — then builds a runtime profile
for it: full native tools, cost-controlled native tools, hybrid native compact mode, or the plain
one-action protocol. The choice and its evidence are printed at startup, and explicit config still
wins. Hosted DeepSeek/Hermes/Qwen/Claude/GPT/Muse/Gemini-style models and local Ollama models do not all
get the same prompt, budgets or recovery harness.

New here? [Eviq in ten minutes](docs/TUTORIAL.md) covers everything, and `/tutorial` shows it inside
Eviq.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh -s -- --version v0.1.0
```

The script downloads the release for your machine over HTTPS, checks its SHA-256, tries the binary
before installing it into `~/.local/bin`, and changes nothing if any step fails. `--prefix DIR`
installs elsewhere, `--version vX.Y.Z` picks a release (use `v0.1.0` for the alpha), and `--from-source` builds with Cargo:

```sh
cargo install --git https://github.com/byte271/Eviq --tag v0.1.0 --locked
```

Optional helpers are installed only when you need them, and Eviq says exactly how: `/chrome` can
fetch Chrome for Testing, and `/computer` and `eviq doctor` name the packages desktop control needs.

## Start

```sh
export ANTHROPIC_API_KEY=...       # or OPENAI_API_KEY
eviq                               # run it in a project directory
eviq doctor                        # check the setup
```

To use a local model:

```sh
EVIQ_PROVIDER=openai EVIQ_BASE_URL=http://localhost:11434/v1 EVIQ_MODEL=qwen3-coder eviq
```

Named services: `meta`, `tokenrouter`, `openrouter`, `gemini`, `deepseek`, `groq`, `mistral`, `xai`,
`together`, `fireworks`, `cerebras`, `moonshot`, `qwen`, `zai`, `minimax`, `nvidia`, `huggingface`.
`eviq setup` walks you through choosing one. `eviq login` chooses a provider, then uses official OAuth
for ChatGPT or verifies and privately stores an API key for key-based providers. `eviq login --list`
shows which providers have credentials without printing secrets, and `eviq logout PROVIDER` removes one.
A ChatGPT Plus or Pro plan works through the official sign-in flow. Claude subscription plans cannot be
used by third-party tools.

## Local API broker

`eviq api serve` runs a loopback-only broker at `127.0.0.1:8787`. Clients authenticate with the
local virtual key printed by `eviq api key` (rotate it with `eviq api key --rotate`) as either a
bearer token or `x-api-key`. The broker never listens on a non-loopback address and never writes
provider keys to its logs.

It exposes native provider endpoints so existing tools can share the credentials managed by
`eviq login`:

- `POST /v1/chat/completions` for OpenAI-compatible providers;
- `POST /v1/responses` for Responses-capable providers, including ChatGPT plan sign-in and Meta;
- `POST /v1/messages` for Anthropic and Anthropic-compatible providers;
- `GET /v1/models` for the aggregated catalog.

Route a request with `@provider/model`, for example `@meta/muse-ember-1.1` or
`@tokenrouter/deepseek/deepseek-v4.1-flash-1017-free`. Without `@provider/`, the configured/default
provider receives the exact model id, so gateway model ids containing slashes stay intact. OpenAI-compatible
clients use base URL `http://127.0.0.1:8787/v1` and the virtual key from `eviq api key`.

## Use

```sh
eviq "add a --verbose flag"
eviq -c                                    # continue the last session
eviq -p "explain src/lib.rs" > notes.md    # one prompt, answer on stdout
eviq -p --json --mode auto "fix the failing tests"
eviq -p --race 4 --check "cargo test -q" "fix the flaky test"
```

| In a session | |
|---|---|
| `/undo`, `/redo`, `/rewind [N]`, `/diff [N]` | step back through checkpoints |
| `/check [CMD\|off]` | the command run after every change |
| `/review [BRANCH]` | a fresh reviewer reads your uncommitted changes, or everything since `BRANCH` |
| `/init` | write `EVIQ.md`, the project instructions, from the repository |
| `/watch [on\|off]` | act on `eviq!` and `eviq?` comments (on by default) |
| `/race [N] PROMPT`, `/max [N] PROMPT` | parallel attempts in private copies; Max adds independent review |
| `/team [ROLE] PROMPT` | one writing subagent team in a private copy (default `fix`) |
| `/tasks` | inspect the persistent queue; plan or add tasks, show briefs, finish, cancel, remove, run, background-start, stop or inspect worker logs |
| `/think [LEVEL]`, `/mode`, `/model`, `/plan`, `/focus`, `/context`, `/usage` | inspect and steer |
| `/fork`, `/name`, `/btw`, `/copy`, `/export`, `/new`, `/computer` | manage the session |
| `!CMD`, `@path` | run a command, mention a file |
| Enter while it works | queue a message for after the task |
| `ctrl+s` while it works | send now: Eviq reads it after its current step |
| `ctrl+o`, or click a `▸` line | open and close tool output, thinking and diffs |
| `ctrl+t`, `shift+tab`, `ctrl+b` | thinking level, permission mode, task panel |
| `ctrl+r`, `/pause`, `/resume` | pause Eviq and freeze its commands, then continue |

While you type, Eviq looks up related code in its local index and shows it under the input; when
you send, the strongest matches go along as hints for the model to check. With a `scout` model set,
simple questions ("what is a monad?") get a fast, cheap answer, and anything that needs files or
commands goes to your main model; `/main` asks the main model instead. The scout also suggests
habits it noticed, quoting your words, and saves one only when you confirm it.

When your machine runs short of memory or is badly overloaded while Eviq works, Eviq offers to pause.
If Eviq stops abruptly (a crash, a power cut, a closed terminal), the next start offers to resume.
When a long task finishes or Eviq needs an answer, your terminal shows a notification.

Memory moves only when you ask: `eviq memory export memory.md` writes a portable copy, and
`eviq memory import memory.md` restores it after confirmation. `eviq memory import codex` uses
`~/.codex/memories/MEMORY.md` (or `$CODEX_HOME/memories/MEMORY.md`) only after you approve reading
it; user-preference bullets are copied verbatim as facts, not reinterpreted by a model.
`eviq import latest` imports the newest Claude Code or Codex session recorded for the workspace after
you approve reading that session log (`--yes` is the explicit non-interactive consent).

Keys are configurable; `/keys` lists them. `/help` is a short command map, `/help COMMAND`
explains one feature, and `/help all` lists every command.

There are six permission modes: `plan` (read-only), `ask`, `guarded` (the default), `go`, `auto` and
`full` (no sandbox, no approvals). `go` keeps the sandbox and runs ordinary commands; it still asks
before a delete, a push, an install, or the network.

## Configure

Every setting is optional and lives in `~/.config/eviq/config.toml`:

```toml
model = "claude-opus-5-5"
effort = "high"                  # low | medium | high | xhigh | max
scout = "claude-haiku-5-5"       # optional: a cheap model for simple questions and habit ideas
mode = "guarded"
check = "cargo test -q"          # run after every change; failures go back to the model
allow = ["cargo test", "npm run"]

[mcp.github]
command = "github-mcp-server"
args = ["stdio"]

[keys]                           # any action from /keys
send_now = "ctrl+s"
newline = ["shift+enter", "alt+enter"]

[[hooks]]
on = "after_edit"                # before_tool | after_edit | prompt | done
run = "cargo fmt"
```

Hooks run your own commands in the workspace with JSON on stdin. `before_tool` sees each call (also
in `EVIQ_TOOL`, `EVIQ_COMMAND`, `EVIQ_PATH`; `tools = [...]` narrows it) and blocks it by exiting
with 2, giving the reason on stderr. `after_edit` runs after each step that changed files
(`EVIQ_FILES`), and Eviq tells the model which files it rewrote. `prompt` adds what it prints to
your message. `done` runs when a task ends (`EVIQ_STATUS`); exiting with 2 sends the task back.

Your own slash commands are Markdown files in `~/.config/eviq/commands/`: `/ship 1.2` sends
`ship.md`, with `$ARGUMENTS` replaced by `1.2`. A trusted project adds its own in `.eviq/commands/`
(or `.claude/commands/`). They never replace built-in commands.

Project instructions are read from `EVIQ.md`, `AGENTS.md` or `CLAUDE.md`. A project's own skills and
roles (`.eviq/skills`, `.eviq/agents`) load only after `eviq trust add`. `eviq prompt` prints exactly
what the model receives.

## Tools

The model gets:

- files and commands: `search` (ranked, in one call), `read`, `find`, `grep`, `outline`, `edit`
  (`apply_patch` for GPT models), `write`, `shell`, `jobs`, `diagnostics`;
- the task and its evidence: `check`, `changes`, `revert`, `note`, `plan`, `focus`;
- the web: `fetch` (pages as Markdown), `browser` (Eviq's own headless Chrome), `web_search` (needs
  `BRAVE_API_KEY`, `TAVILY_API_KEY` or `SEARXNG_URL`). Search results are canonicalized, deduplicated,
  classified by source type, and the strongest pages are fetched in parallel into short cited evidence
  passages rather than dumping whole pages into context;
- more: `recall` (exact current and earlier session records, including compressed-out tool inputs/results),
  `remember`, `ask`, `task` (subagents),
  `tasks` (the workspace's persistent cross-session queue), `skill`, and `computer` (desktop control,
  after `/computer on`);
- tools from MCP servers, named `mcp__<server>__<tool>`.

`shell` streams command output while the process runs. A precise `stop_on` output pattern kills the
whole process group as soon as failure evidence appears instead of waiting for a timeout, and
`jobs` can wait for a readiness or failure pattern before the agent decides whether to stop the job.
Independent reads or checks can also be passed as `commands` and run concurrently in one call; consecutive provably read-only shell calls in one response are parallelized automatically.

`browser` runs a real Chrome in a profile of its own, over a pipe rather than a debugging port. Save
logins with `/chrome`: Eviq fills them into pages when you approve, and the model never sees a
password. `/chrome` also clears cookies and site data, resets the profile, or installs Chrome for
Testing when no Chrome is found.

Model adaptation has four execution contracts: `native-full` for strong hosted models,
`native-compact` for cost-sensitive hosted models, `hybrid-compact` for capable local models with
server-reported native tools, and `plain-action` for small, quantized or narrow-context models.
Hybrid-compact models keep subagent delegation through a compact schema with one instruction field;
the persistent queue is not advertised where no queue exists. Small-model execution also refuses an
immediate blind rewrite of a file it changed directly before new evidence; reads, checks, type
errors, user steering or review feedback unlock the correction.
Writing subagents get a private workspace copy and a private HOME
for shell commands; `/team` runs a writing role or team directly, and teams merge back only reviewed
file changes. When the model delegates
several independent writing jobs in one response, they run in parallel in separate copies and disjoint
changes merge back one at a time; overlapping edits conflict rather than being guessed or force-merged.
Subagent transcripts remain as exact recall artifacts attached to the parent session. They are audit evidence rather than resumable sessions because writing copies
are temporary; deleting the parent session deletes its artifacts. Rejected race attempts do not
contribute transcripts to recall.

`eviq task` manages the durable local task queue (`add`, `show`, `status`, `attach`, `run`, `rm`), `/tasks` exposes
the same queue inside a session, and the model can inspect and update it through the `tasks` tool. `/tasks plan`
uses the current model to decompose a large objective into self-contained worker briefs, narrow write scopes,
deterministic read-only checks and dependency edges; the proposed graph is validated, shown exactly, and queued only after approval. Tasks can
point at the session and checkpoint where their work lives. Detaching a task with `task attach` makes it manual, so the runner never
risks starting a duplicate worker; set it back to `queued` explicitly to retry it. `eviq task run` works
through ready tasks in dependency order, giving each its own resumable session. `/tasks run` keeps that
runner in the foreground of the chat, while `/tasks start` detaches the same one-shot runner so the
conversation remains usable; `/tasks stop` requeues active workers without merging unproven changes,
and `/tasks log` inspects runner output. Scoped planner tasks always run in private workspace copies so their approved write ownership can be
enforced before merge. `eviq task run --parallel N` runs up to 32 independent tasks in private workspace
copies (including serial isolated execution with `--parallel 1`) and merges completed disjoint changes back one at a time. Add `--max` (optionally `--max N` for 2-8 attempts) with isolated execution to make every worker solve its task through Eviq Max:
parallel reviewed attempts inside the worker's isolated copy, with exact completion proof propagated
only from the adopted attempt. This deliberately multiplies token use by workers and attempts. Overlapping edits are not guessed
or force-merged: the later task is retried after the parallel wave, when its copy includes the
winning work. Workers normally mark the task done through the `tasks` tool. In a parallel
copy that action records private completion proof instead of closing the central task. For planner-approved
tasks, passing deterministic acceptance evidence can also complete a candidate when a weak worker cannot
perform that queue bookkeeping. The runner marks the central task done only after the copy's diff stays
inside its approved write scope, merges, and passes deterministic task checks plus any configured project check;
a post-merge failure rolls back the rejected
merge when it is still untouched and keeps the task open for a serialized retry. Otherwise the task is requeued instead of guessed complete. If a sequential
worker then fails, its completion is rolled back, while a direct `eviq task status ... done`
decision remains authoritative. Parallel worker output
is kept under the project's local data directory rather than interleaving on the terminal. Use
`--mode auto` for unattended shell verification.

## Skills

Thirteen skills come built in, with nothing to install. `toolkit` covers almost any task beyond
code: documents (PDF, Word, Excel, PowerPoint), data and charts, media, web research and scraping,
scripts, system administration, databases, and the browser and desktop. Its guides load only when a
task needs them. The others cover debugging, testing, refactoring, code review, security review,
docs, version control, optimizing, frontend work, releasing, upgrading, and writing new skills.

Add your own with `eviq skill add <folder or git URL>`; a skill with the same name replaces the
built-in one. Before copying anything, Eviq statically audits the skill for executable code, network
URLs/IPs, credential access, persistence changes, download-and-execute patterns, obfuscation and
symlinks escaping the skill. Before a risky install, Eviq shows the static evidence, researches each
network destination through RDAP, its public homepage and the configured search backend, and asks for
confirmation; nothing is copied before that point. `--yes` is the non-interactive override. Use
`eviq skill audit --research` to inspect without installing. The research is evidence, not proof of
safety. `eviq skill list` shows installed skills.

`eviq skill enable claude|codex|agents` reads skills already on disk in `~/.claude/skills`,
`$CODEX_HOME/skills` (or `~/.codex/skills`) or `~/.agents/skills`, without copying them and without
starting the other agent. Enabling a source is consent to read it. The same audit runs first:
low-risk skills are allowed, anything else asks, and `--yes` is the non-interactive override. A
skill whose files change is left out until that source is enabled again. Built-in skills and skills
installed with `eviq skill add` keep the name when an external skill collides with them. `eviq skill
sources` shows which directories are enabled; `eviq skill disable` stops reading one. The list marks
a skill shadowed, pending or denied when it is not part of the prompt.

## Privacy

Data leaves your machine only in three ways: requests to the model endpoint you configured, calls
you approve (`fetch`, `web_search`, commands with network) and the MCP servers you configured.
Sessions and snapshots stay in `~/.local/share/eviq`, and `eviq session rm` deletes them.

## More

[Alpha release notes](docs/RELEASE-v0.1.0.md) · [Tutorial](docs/TUTORIAL.md) ·
[DESIGN.md](DESIGN.md) · [SECURITY.md](SECURITY.md) · [CONTRIBUTING.md](CONTRIBUTING.md) ·
[CONTRIBUTORS.md](CONTRIBUTORS.md) · [ROADMAP.md](ROADMAP.md) · [CHANGELOG.md](CHANGELOG.md)

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

**Eviq by Eusophic**
