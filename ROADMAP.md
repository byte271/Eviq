# Roadmap

Eviq is a command-line coding agent. Until 1.0, all work goes into the CLI.

The goal: the model reasons, and Eviq keeps the state. That state is the workspace, the task, and what was
actually observed. It is never left to the model's memory.

## 0.2.0: CLI foundation

Trust
- [ ] Benchmark: no task-specific hints in prompts; every agent gets the same information
- [ ] Read-only commands are classified per program and flag (`rg --pre`, `sort -o`, `git --output`, ...)
- [ ] Sandbox: `.git` and agent config are read-only; package caches only; no `PATH` directories
- [ ] Project roles and skills load only in trusted workspaces and never replace built-ins
- [ ] Reads outside the workspace and writes to agent config ask first
- [ ] `fetch` does not follow redirects and refuses private addresses
- [ ] Subagents never get more permission than their parent

Sessions that do not break or forget
- [ ] Append-only transcript: nothing already sent is rewritten except at a fold epoch
- [ ] Task brief: request, plan, notes, changes, checks and declined actions, kept current by Eviq
- [ ] Fresh views only when a file actually changed; stale reads are named
- [ ] Transcript repair for dangling tool calls; tolerant session log; retries for dropped streams
- [ ] Recovery when the context overflows

Fewer hallucinations
- [ ] `note`, `changes`, `revert` and `check` tools grounded in snapshots and real runs
- [ ] Completion claims (tests pass, paths) checked against what Eviq observed

Models
- [ ] Current Claude API: adaptive thinking, `effort`, refusals, fallbacks
- [ ] OpenAI: Responses API with reasoning carried across turns; `apply_patch`
- [ ] More built-in tools: `recall`, `web_search`

Naming and setup
- [ ] One naming scheme for commands, tools, modules, branches and commits (see CONTRIBUTING.md)
- [ ] `eviq doctor`

Community
- [ ] CONTRIBUTING, CONTRIBUTORS, SECURITY, and issue and PR templates

## 0.3.0: next

- Copy-on-write workspace forks that include dependency directories (overlayfs, reflink, APFS clones)
- LSP diagnostics after edits, plus tree-sitter outlines and symbol edits
- Constrained decoding for local models (JSON schema, GBNF)
- Model-written scripts that call tools (code mode)
- Evaluation: Terminal-Bench 2.0 and SWE-bench subsets with the same model across agents, gated in CI
- Hooks; MCP over HTTP with OAuth

Not planned before 1.0: desktop, IDE, web and mobile apps.
