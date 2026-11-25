# Eviq — Design

Eviq is a terminal coding agent. This document records the research behind it and the
decisions that follow. It is the contract the code is held to.

## What we studied

Public documentation of Claude Code, Codex CLI, OpenCode, Aider and T3 Code (Nov 2026).
The limits below are quoted or paraphrased from those vendors' own docs.

| Problem in existing agents | Source | Consequence |
| - | - | - |
| Checkpoints only cover the agent's own edit tool; files changed only by shell commands are not tracked | Claude Code, *Checkpointing → Limitations* | `/rewind` after `npm run codegen` or `sed -i` restores nothing |
| External edits and subagent edits are not restored | same page | Rewind is a partial undo you cannot trust |
| Context overflow triggers an LLM-written summary; "detailed instructions from early in the conversation may be lost"; can thrash | *How Claude Code works → When context fills up* | Long sessions silently forget; summaries cost a full extra call |
| A cache prefix match is exact; any change early in the request recomputes everything after it | *How Claude Code uses prompt caching* | Naive context editing destroys the cache |
| String search/replace edits fail when the model's copy of the text is stale or not unique | Aider, *Edit formats* (several fallbacks exist for this reason) | Retries, wasted tokens, wrong-location edits |
| File contents read early stay in the transcript as stale copies | inherent to transcript-based agents | The model reasons about code that no longer exists |
| T3 Code is a control plane over other agents, not an agent | T3 Code README | The engine underneath is still one of the above |

## Principles

1. **The workspace is the source of truth, not the transcript.**
2. **Every state is recoverable.** Undo must be exact, whatever changed the files.
3. **Determinism over summarization.** No hidden LLM calls; context shrinking is a pure function.
4. **Nothing leaves the machine except the request to the model you chose.** No telemetry, no
   analytics, no update pings, no accounts.
5. **One static binary.** No runtime, no daemon, no install script.

## Architecture

```
            ┌──────────────┐  events   ┌─────────────┐
 prompt ──▶ │  Agent loop  │ ────────▶ │ UI / NDJSON │
            └──────┬───────┘           └─────────────┘
     compile ▲     │ tool calls (parallel when read-only)
             │     ▼
 ┌───────────┴──┐ ┌──────────┐ ┌──────────────┐
 │ Context      │ │ Tools    │ │ Policy       │
 │ compiler     │ │ + anchors│ │ (effects)    │
 └───────┬──────┘ └────┬─────┘ └──────────────┘
         │             ▼
 ┌───────┴─────────────────────┐   ┌──────────────┐
 │ Time machine (CAS snapshots)│   │ Session log  │
 └─────────────────────────────┘   │ (JSONL)      │
                                   └──────────────┘
```

### 1. Time machine

A content-addressed store (BLAKE3) under the user data directory — never inside the repo.
A snapshot is a manifest of every non-ignored file in the workspace (respecting `.gitignore`),
hashed in parallel, with an mtime/size index so unchanged files are not re-read. Eviq snapshots
before every prompt and after every tool batch. Because it captures the *whole tree*, it records
shell side effects, subagent edits and edits you make in your editor. `/rewind` restores the tree
byte-for-byte (including the executable bit) and can keep or drop the conversation.

### 2. Context compiler

The conversation is an append-only event log. Each request is *compiled* from it:

- **Stable prefix**: system prompt, tool schemas, project rules (`EVIQ.md`, `AGENTS.md`, `CLAUDE.md`).
- **History**: past turns. Old tool output is *folded* to the one-line summary each tool already
  produces (`read src/lib.rs 1-240`, `shell cargo test → exit 101, 3 failed`). Folding happens in
  **epochs**: nothing changes until the history crosses its budget, then the oldest half is
  folded at once. Between epochs the prefix is byte-identical, so the provider cache keeps hitting.
- **Live view** (last message, never cached): the plan, the *current* contents of focused files
  read from disk at compile time, and a list of files changed outside Eviq since the last turn.
  The model never reasons about a stale copy of a focused file.

When even folded history exceeds the window, whole early turns become a deterministic ledger
line (what was asked, what was touched). There is no summarization call and no thrashing loop.

Once a turn runs past eight messages, the live view also repeats the user's current request, so
it stays at the end of the context, where models attend best, without touching the cached prefix.

### 3. Anchored edits

`read` prints each line as `LINE:TAG|text`, where `TAG` is three hex digits of the line's hash.
`edit` addresses ranges by anchor (`"12:a3f"`). If the line moved or changed, the anchor fails
and Eviq returns the fresh lines around it, so the model re-targets instead of corrupting the file.
Exact-string replacement remains as a fallback for models trained on it.

### 4. Effects-based policy

Every tool call declares its effect: `read`, `write` or `exec`. Because writes are always
rewindable, the default `guarded` mode lets reads and writes through and asks only for shell
commands that are not provably read-only. `ask` asks for every write and exec; `auto` asks for
nothing. Approvals can be remembered per command prefix for the session.

### 5. Agent loop

Stream → collect tool calls → check policy → run read-only calls concurrently and writes in
order → snapshot → loop. Ctrl-C cancels the in-flight request or process group at once.
`task` spawns a subagent with a fresh context and a role (`explore`, `review`, `implement`, `test`,
or a custom `.eviq/agents/*.md` with its own prompt and `tools` list). Read-only roles share the
workspace and run concurrently. Roles that write or run commands get a private copy (reflinked
where the filesystem allows), run under `auto` policy without network or installs, and on return
their changed files are copied back unless the parent's copy changed since the subagent started;
those are reported as conflicts. The merge is one parent step, so `/undo` removes it.
A team (`steps:`) runs its roles in order in one copy; each step sees the task plus the earlier
steps' reports, and a final `VERDICT: changes needed` restarts from the first writing step, up to
`rounds` times, before the single merge.

### 6. Providers

Raw HTTPS with streaming SSE, no vendor SDKs: Anthropic Messages API (prompt caching, extended
thinking) and any OpenAI-compatible Chat Completions endpoint (OpenAI, OpenRouter, Ollama, vLLM,
LM Studio). Retries with backoff on 429/5xx before the first token. A scripted provider replays a
JSON file for tests and demos.

### 7. Race

`/race N` (and `-p --race N`) copies the workspace N times (reflinks where the filesystem allows),
runs one agent per copy concurrently with its own time machine, and ranks the results: check
passes first, then clean exits, then the smallest diff. Adopting an attempt copies its changed
paths into the real workspace between two checkpoints, so one `/undo` reverts it. Sampling
diversity becomes a feature instead of a risk.

Eviq Max (`/max N`, `-p --max`) is a race where cost is not the constraint. Each attempt is told to
fan out parallel `explore` subagents, verify its change, and iterate with the `review` role until it
approves; its subagents start without asking and its step budget doubles. Attempts after the first
are asked to take a different approach where a sound one exists, so the ranking chooses between
genuinely different solutions. `/max` states the cost and asks before it starts.

### 8. Verification and weak-model tolerance

A `check` command runs after every step that changed the tree; a failure is appended to that
step's tool results, so the model sees it before it can claim success. For models that are not
fluent in tool calling, text-embedded calls (`<tool_call>`, fenced or bare JSON naming a known
tool) are recovered and hidden from the stream, a range replacement that overruns into the
following lines is flagged, and a turn that ends by announcing an action it did not take is
nudged (at most twice per prompt). Every call is repaired against its tool's schema before it
runs and before it is recorded: misnamed tools, aliased argument names, stringified arguments and
string-typed numbers or booleans are corrected only when exactly one reading fits. A third
identical read-only call with nothing changed in between gets a note to change course.

### 9. Extensions

MCP servers (stdio, JSON-RPC 2.0) contribute namespaced tools; they are `exec` unless marked
`readOnlyHint` or trusted. `fetch` is approved per host. Background jobs run in their own process
groups with bounded output buffers and die with the session.

## Non-goals

- No cloud, no accounts, no plugin marketplace, no telemetry.
- No TUI framework: a line-oriented renderer keeps scrollback, copy/paste and pipes working.
