# Changelog

## Unreleased

Nothing yet.

## 0.1.1 - 2026-12-12

First stable release.

- **`go` mode.** Ordinary commands and workspace edits run inside the sandbox. Deletes, pushes,
  installs, and network still ask. `full` remains the mode that turns the sandbox off. A `go`
  parent does not hand its writing subagents a looser mode, and those subagents still cannot
  write `.git`.
- **Git writes.** A command that changes git history is treated as `git_write` even when the
  model omits the flag, so the sandbox can record the commit and every mode except `go` and
  `full` still asks.
- **Commit messages.** `git commit` requires `-m`. API keys are masked, and private machine
  and session details are removed. A `-F` file
  is read, scrubbed, and passed as `-m`.
- **Long sessions.** The brief restates the exact project instruction file. Dropped history keeps
  the first and last user messages. `eviq session` and the interrupted-session prompt show a resume
  card cut from the log: the first user message, the last reply, and the message count.
- **Terminal.** The tab title is the short session id plus the current request, or the session
  name or first prompt before that. The idle welcome screen stays still. The footer always shows
  context use. Pasted rich text becomes plain text.
- **Desktop app.** Settings manages providers and custom endpoints, themes, appearance, and tools.
  Question and approval cards keep decisions in the conversation; team-member conversations are
  read-only, and completed work is grouped under an expandable “Worked for …” line. The app can
  pair an iPhone to a project over a local network, with an optional Tailscale route.
- **Eviq Max and subagents.** Each Max attempt runs in a private copy and can delegate independent
  parts to a writing team; small tasks can stay with the lead. An independent review follows each
  attempt. A failed attempt does not discard another attempt's result, and all attempt transcripts
  are retained. Role prompts guide subagents; a worker at its step limit is asked for a final report.
- **Max path isolation.** Absolute paths naming the original workspace are redirected into each
  private attempt copy, so only adopted changes reach the original.
- **Usage and model requests.** `/usage` includes subagent and Max-member totals. Concurrent
  model requests are limited to 64 per process. Stream keep-alive bytes can continue for up to
  15 minutes without a model event; a stream with no bytes is still treated as stalled.
- **Shell and web.** Visible failure output can stop a long-running foreground command after a
  quiet period. `web_search` uses configured services first and keyless TinyFish by default.
- **Configuration.** User config supports extended tool environment allow-lists, desktop browser
  verification timeouts, isolated-computer screenshot and application settings, provider effort
  levels such as `effort = "high"`, and a `working_context` cap for history folding. Hosted
  providers default to 160,000 tokens; set it to `0` for no cap.

## 0.1.0 - 2026-12-10

First public alpha. The command-line agent is usable end to end, but command names, configuration,
provider behavior and document formats may still change before stable. Use version control or
a restorable project; snapshots help recovery but are not backups.

### Interface and interaction

- **New full-screen interface.** Tool calls, thinking and output collapse to lines you can open;
  approval cards preview exact edits and commands. A live checklist and task panel show long work.
- **Talk while it works.** Enter queues a message for after the task; `ctrl+s` sends it after the
  current step. Notifications appear when a long task finishes or Eviq needs an answer.
- **Thinking levels.** `/think` or `ctrl+t` picks low through max, each with its own animation.
- **Keys** are configurable under `[keys]`; `/help COMMAND` explains individual features.

### Sessions, evidence and repair

- **Crash safety.** Durable logs and writes, a resume offer after a crash or power cut, no orphaned
  commands, and recovery of the unsent message.
- **Fewer errors and made-up APIs.** Edited files are parsed right away, new type-checker feedback
  goes back to the model, the first message includes a workspace map, and the brief names checks.
- **Verified execution.** Repair candidates can be validated in isolated copies before adoption;
  completion claims are checked against observed evidence.
- **`search` and `recall`.** Ranked local code search in one call, plus exact search of current and
  earlier session records after compression.
- **Review and initialization.** `/review` uses a fresh read-only reviewer for uncommitted or branch
  changes; `/init` writes `EVIQ.md` from the repository.

### Models, providers and credentials

- **Adaptive model execution.** Eviq fingerprints provider, endpoint, server-reported context,
  native-tool support, architecture, parameter size and quantization, then chooses native-full,
  native-compact, hybrid-compact or plain-action execution unless config overrides it.
- **Provider login.** `eviq login` chooses a provider, uses official OAuth where supported, or
  verifies and privately stores API keys. `eviq logout` removes them.
- **Local API broker.** `eviq api serve` exposes a loopback-only OpenAI/Anthropic-compatible broker
  for credentials managed by Eviq, with a virtual local key and no provider secrets in broker logs.
- **Unstable endpoint recovery.** Queued and rate-limited endpoints are waited out where safe,
  reasoning state is replayed across compatible tool turns, and reasoning effort adapts by model.
- **OpenAI Responses and ChatGPT sign-in** carry reasoning across turns; GPT models can use
  `apply_patch`.

### Parallel work and persistent tasks

- **Race and Max.** `/race` runs parallel attempts in private copies; Max adds independent review
  and exact completion proof before adopting a result.
- **Writing subagent teams.** Independent writing jobs run in isolated workspace copies with private
  HOME directories; disjoint changes merge serially and overlapping edits conflict conservatively.
- **Persistent task queue.** `eviq task` and `/tasks` keep cross-session work, dependency evidence,
  deterministic checks, planner-approved write scopes and isolated parallel workers.
- **Exact subagent artifacts.** Adopted subagent transcripts stay available to recall as audit
  evidence; rejected race attempts do not pollute recall.

### Shell, editor, web and desktop

- **Fast shell execution.** Output streams live, precise failure patterns can terminate the process
  group early, readiness patterns gate background jobs, and independent read-only commands can run
  concurrently.
- **Watch mode.** Save a comment ending in `eviq!` in any editor and Eviq makes the change and
  deletes the comment; `eviq?` asks about that code.
- **Hooks and custom slash commands.** Project/user commands run at `before_tool`, `after_edit`,
  `prompt` and `done`; Markdown files become slash commands with `$ARGUMENTS`.
- **Browser and web evidence.** `fetch` returns clean Markdown, `web_search` builds cited evidence
  passages, and `browser` uses Eviq's own Chrome profile with saved logins hidden from the model.
- **Desktop control.** `/computer` supports X11, Wayland helpers and macOS, with `zoom`, `open` and
  `wait`; `eviq doctor` reports missing pieces.

### Skills, setup and safety

- **Thirteen built-in skills**, including `toolkit` for documents, data, media, scraping, scripts,
  servers and databases; skill guides load only when needed.
- **Skill installation audits.** Static evidence for network, credential, persistence, execution,
  obfuscation and symlink risks, plus optional destination research before confirmation.
- **One-step setup.** Paste a supported key and Eviq chooses the rest; `eviq doctor` checks config,
  endpoint, sandbox and workspace.
- **Memory portability.** Export, import and consented Codex memory import copy user-preference
  bullets verbatim rather than reinterpreted by a model.
- **Session import.** `eviq import` can bring a Claude Code or Codex transcript into Eviq after
  explicit consent. This is transcript import, not complete cross-agent task-state migration.
- **Install script and release workflow.** Archives are downloaded over HTTPS, checked by SHA-256,
  tried before install, and installed atomically.

### Alpha limits

- Windows has no filesystem sandbox yet; Linux uses Landlock and macOS uses Seatbelt.
- Browser and desktop control act outside the filesystem sandbox and require careful approval review.
- Snapshots skip `.git`, ignored files and files over 16 MiB; they are not backups.
- Provider endpoints differ in the real world. Eviq adapts retries, context and tool protocols, but
  congested or incomplete endpoints can still fail.
- No desktop, IDE, web or mobile app, no account, no telemetry and no hosted service.

## Internal pre-alpha milestone: CLI foundation

No public release artifacts were published from this milestone.

The command-line foundation: sessions that neither break nor forget, claims backed by evidence,
and defenses that hold up.

- **Task brief.** Eviq appends the request, plan, notes, changed files, check results, stale reads
  and declined calls, all kept from the workspace and from real runs.
- **Append-only context.** Nothing already sent is rewritten between fold epochs. Focused files are
  shown again only when they change.
- **Robust sessions.** Broken transcripts are repaired before every request. Torn logs, dropped
  streams and context overflows are recovered.
- **Grounding tools.** `note`, `changes`, `revert` and `check`. Final replies that claim unseen
  passes or name missing files go back to the model.
- **Models.** Adaptive thinking, `effort` and refusal handling for current Claude models
  (`claude-opus-5-5` is the default). The OpenAI Responses API now carries reasoning across turns.
  GPT models get `apply_patch`.
- **More tools.** `recall` searches earlier sessions; `web_search` uses Brave, Tavily or SearXNG.
- **Security.** Read-only detection checks each flag, so `rg --pre` and `sort -o` now ask. `.git` and
  agent config are read-only for commands. Writable caches are narrowed. Project skills and roles
  need trust. Reads outside the workspace ask. `fetch` refuses private addresses and redirects.
  Subagents never exceed their parent's mode.
- **Benchmark.** Task-specific hints are removed; every agent gets the same prompt.
- **CLI.** Naming is consistent (`eviq session|skill|memory|trust list|add|rm`), MCP tools are named
  `mcp__server__tool`, and `eviq doctor` checks the setup.
- Contributor, security and naming guides.

## Internal initial milestone

No public release artifacts were published from this milestone.
