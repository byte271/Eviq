# Roadmap

Eviq is a command-line coding agent. Until 1.0, all work goes into the CLI.

The goal: the model reasons, and Eviq keeps the state. That state is the workspace, the task, and what was
actually observed. It is never left to the model's memory.

## 0.2.0: CLI foundation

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
- [x] Current Claude API: adaptive thinking, `effort`, refusals, fallbacks
- [x] OpenAI: Responses API with reasoning carried across turns; `apply_patch`
- [x] More built-in tools: `recall`, `web_search`

Naming and setup
- [x] One naming scheme for commands, tools, modules, branches and commits (see CONTRIBUTING.md)
- [x] `eviq doctor`

Community
- [x] CONTRIBUTING, CONTRIBUTORS, SECURITY, and issue and PR templates

## 0.3.0: adaptive agent platform (in progress)

- [x] Model fingerprints from provider, endpoint, server metadata, parameter size, context and quantization
- [x] Automatically generated execution profiles (`native-full`, `native-compact`, `hybrid-compact`, `plain-action`)
- [x] Content-aware token estimation with provider-usage calibration
- [x] Web search as an evidence pipeline: canonicalization, deduplication, source classification, parallel extraction and cited passages
- [x] Static skill-install audit for network, credential, persistence, execution and symlink risks
- [x] Persistent per-workspace task queue, exposed both as `eviq task` and the `tasks` tool
- [x] Multi-session task runner with durable per-task sessions and isolated parallel workspaces
- [x] Dependency handoffs from exact worker-session evidence rather than coordinator summaries
- [x] Confirmed planner-generated dependency graphs with self-contained worker briefs
- [x] Planner-approved write scopes and deterministic exact-file/shell task checks enforced around isolated merges
- [x] Private HOME and workspace copies for writing subagents
- [x] Parallel writing subagents in separate copies with conservative disjoint merges
- [x] Compact small-model subagent delegation with unverified-rewrite protection
- [x] Exact recall artifacts for subagent transcripts, tied to parent-session cleanup
- [x] Verified repair execution: isolated candidate validation, compatibility checks, and adaptive model fallback
- [x] External reputation research for skill domains (RDAP ownership/registration, service evidence, search/community reports)
- [ ] Isolated browser profiles and virtual desktops per long-lived agent
- [ ] Model-written scripts that call tools (code mode)
- [x] Copy-on-write workspace forks that include dependency directories (reflink and APFS clones)
- [x] Streaming shell execution with early termination, explicit concurrent command batches, and automatic parallel read-only shell waves
- LSP diagnostics after edits, plus tree-sitter outlines and symbol edits
- [x] Constrained decoding for local models (JSON schema; GBNF where the server exposes it)
- Model-written scripts that call tools (code mode)
- Evaluation: Terminal-Bench 2.0 and SWE-bench subsets with the same model across agents, gated in CI
- Hooks; MCP over HTTP with OAuth

Not planned before 1.0: desktop, IDE, web and mobile apps.
