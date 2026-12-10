# Eviq v0.3.0-alpha.1

First public alpha release of Eviq, a command-line coding agent that keeps workspace, task and
execution state so the model can focus on reasoning.

## Alpha status

This is an alpha. Expect rough edges and breaking changes before 0.3.0 stable. Run it in a project
you can restore, review approvals before accepting them, and report defects with the exact command
and output. Eviq's snapshots and rewind help recovery, but they are not a backup.

## Highlights

- Full-screen command-line interface with collapsible tool calls, thinking, diffs, approval cards,
  a live checklist and a task panel.
- Durable append-only sessions with transcript repair, crash recovery, exact recall, checkpoints,
  workspace-wide undo/redo and rewind.
- Evidence-backed execution: task briefs, deterministic checks, completion-claim validation,
  verified repair candidates and private validation copies.
- Adaptive model support for hosted and local OpenAI-compatible, Anthropic-compatible and Responses
  API providers, with provider sign-in/key management and a loopback local API broker.
- Parallel work through Race, Max, writing subagent teams and a persistent cross-session task queue
  with isolated worker workspaces.
- Fast shell execution with streaming output, early failure termination, background readiness checks
  and concurrent read-only command batches.
- Editor watch comments (`eviq!` / `eviq?`), hooks, custom slash commands, project instructions,
  browser control, desktop control, web evidence and thirteen built-in skills.
- Local-first privacy: no account, no telemetry, no hosted service.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh -s -- --version v0.3.0-alpha.1
```

Or build this tag from source:

```sh
cargo install --git https://github.com/byte271/Eviq --tag v0.3.0-alpha.1 --locked
```

## Known alpha limits

- Windows has no filesystem sandbox yet. Linux uses Landlock and macOS uses Seatbelt.
- Browser and desktop control act outside the filesystem sandbox and need careful approval review.
- Package caches are writable inside the sandbox; snapshots skip `.git`, ignored files and files
  over 16 MiB.
- `eviq import` is a consent-based Claude Code/Codex transcript import. It is not yet a complete
  cross-agent task-state migration system.
- Provider behavior differs in the real world. Eviq adapts retries, context and tool protocols, but
  congested or incomplete endpoints can still fail.
- Configuration, command names and document formats may change before stable.

## Verification for this release

The release branch passed `cargo test --locked`, `cargo clippy --all-targets -- -D warnings`,
`cargo fmt --check`, a release build and a local installer smoke test. The release workflow repeats
these checks for every published archive.
