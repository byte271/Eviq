# Roadmap

Eviq is a command-line coding agent. Until 1.0, all product work goes into the CLI.

The goal: the model reasons, and Eviq keeps the state. That state is the workspace, the task, and
what was actually observed. It is never left to the model's memory.

## Internal pre-alpha milestone: CLI foundation

Trust

- [x] Benchmark: no task-specific hints in prompts; every agent gets the same information
- [x] Read-only commands are classified per program and flag (`rg --pre`, `sort -o`, `git --output`, ...)
- [x] Sandbox: `.git` and agent config are read-only; package caches only; no `PATH` directories
- [x] Project roles and skills load only in trusted workspaces and never replace built-ins
- [x] Reads outside the workspace and writes to agent config ask first
- [x] `fetch` does not follow redirects and refuses private addresses
- [x] Subagents never get more permission than their parent

Sessions that do not break or forget

- [x] Append-only transcript: nothing already sent is rewritten except at a fold epoch
- [x] Task brief: request, plan, notes, changes, checks and declined actions, kept current by Eviq
- [x] Fresh views only when a file actually changed; stale reads are named
- [x] Transcript repair for dangling tool calls; tolerant session log; retries for dropped streams
- [x] Recovery when the context overflows

Fewer hallucinations

- [x] `note`, `changes`, `revert` and `check` tools grounded in snapshots and real runs
- [x] Completion claims (tests pass, paths) checked against what Eviq observed

Models

- [x] Claude API: adaptive thinking, `effort`, refusals, fallbacks
- [x] OpenAI: Responses API with reasoning carried across turns; `apply_patch`
- [x] More built-in tools: `recall`, `web_search`

Naming and setup

- [x] One naming scheme for commands, tools, modules, branches and commits
- [x] `eviq doctor`

Community

- [x] CONTRIBUTING, CONTRIBUTORS, SECURITY, and issue and PR templates

## 0.1.0: adaptive agent platform, first public alpha

Released as an alpha. Expect breaking changes before stable.

- [x] Model fingerprints from provider, endpoint, server metadata, parameter size, context and quantization
- [x] Automatically generated execution profiles (`native-full`, `native-compact`, `hybrid-compact`, `plain-action`)
- [x] Content-aware token estimation with provider-usage calibration
- [x] Provider selection, credential management and official OAuth where supported
- [x] Loopback local API broker for stored provider credentials
- [x] Patient recovery for queued, rate-limited and unstable model endpoints
- [x] Web search as an evidence pipeline: canonicalization, deduplication, source classification, parallel extraction and cited passages
- [x] Static skill-install audit for network, credential, persistence, execution and symlink risks
- [x] Persistent per-workspace task queue, exposed as `eviq task`, `/tasks` and the `tasks` tool
- [x] Multi-session task runner with durable per-task sessions and isolated parallel workspaces
- [x] Dependency handoffs from exact worker-session evidence rather than coordinator summaries
- [x] Confirmed planner-generated dependency graphs with self-contained worker briefs
- [x] Planner-approved write scopes and deterministic exact-file/shell task checks enforced around isolated merges
- [x] Private HOME and workspace copies for writing subagents
- [x] Parallel writing subagents in separate copies with conservative disjoint merges
- [x] Compact small-model subagent delegation with unverified-rewrite protection
- [x] Exact recall artifacts for adopted subagent transcripts, tied to parent-session cleanup
- [x] Verified repair execution: isolated candidate validation, compatibility checks and adaptive model fallback
- [x] External reputation research for skill domains
- [x] Copy-on-write workspace forks that include dependency directories where the filesystem supports them
- [x] Streaming shell execution with early termination, explicit concurrent command batches and automatic parallel read-only shell waves
- [x] Constrained decoding for local models where the server exposes schema or grammar constraints
- [x] Hooks and Markdown-defined custom slash commands

## Before 0.2.0

- [ ] Independent security review of the alpha threat model and sandbox boundaries
- [ ] Isolated browser profiles and virtual desktops per long-lived agent
- [ ] LSP diagnostics after edits, plus tree-sitter outlines and symbol edits
- [ ] Model-written scripts that call tools (code mode)
- [ ] MCP over HTTP with OAuth
- [ ] Evaluation: Terminal-Bench and SWE-bench subsets with the same model across agents, gated in CI
- [ ] Cross-agent migration beyond consent-based transcript import: verified task state, evidence
  completeness, workspace reconciliation and explicit support for unrecoverable state

## Before 1.0

- [ ] Stable configuration, command and session-format compatibility policy
- [ ] Windows filesystem sandbox or an explicit unsupported-platform decision
- [ ] Release channels with upgrade notes and regression fixtures

Not planned before 1.0: desktop, IDE, web and mobile apps.
