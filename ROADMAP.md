# Roadmap

Shipped behavior is described in the [changelog](CHANGELOG.md) and [GitHub Releases](https://github.com/byte271/Eviq/releases).
The roadmap lists work that is still open.

## Before 0.2.0

- [ ] Nested subagents and team voting; writing delegation currently stops at the top-level worker.
- [ ] Isolated browser profiles and virtual desktops for long-lived agents.
- [ ] LSP diagnostics after edits and symbol-aware editing beyond the existing file outline.
- [ ] Model-written scripts that call tools (code mode).
- [ ] Evaluate public Terminal-Bench and SWE-bench tasks under comparable model and prompt settings.
  The internal suite is a regression check, not a public benchmark result.
- [ ] Cross-agent migration beyond consent-based transcript import, including verified task state,
  evidence completeness, workspace reconciliation and explicit support for unrecoverable state.

## Before 1.0

- [ ] Independent security review of the threat model and sandbox boundaries.
- [ ] Configuration, command and session-format compatibility policy.
- [ ] Windows filesystem sandbox or an explicit unsupported-platform decision.
- [ ] Release channels with upgrade notes and regression fixtures.
