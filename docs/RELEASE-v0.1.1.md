# Eviq v0.1.1

First stable release of Eviq, a private coding agent for the terminal and desktop.

## Highlights since v0.1.0

- Permission modes distinguish sandboxed `go` work from unrestricted `full` work. In unattended
  `--print --mode full` runs, risky shell commands are allowed; the desktop bridge never uses this
  behavior.
- Max attempts and writing subagents work in private copies. Max retains every attempt transcript,
  reviews each result, and adopts only the selected changes. Role prompts guide subagents, and a
  worker at its step limit returns a final report.
- The desktop app includes provider and custom-endpoint settings, themes, question and approval
  cards, read-only member conversations, expandable “Worked for …” transcripts, zoom, and local
  iPhone pairing with an optional Tailscale route.
- `/usage` includes subagent and Max-member totals. Independent provider requests are capped at 64
  per process, and event streams tolerate up to 15 minutes of keep-alive bytes without model events.
- Shell execution can stop after visible failure output. Web search can use keyless TinyFish when
  no configured search service is available.
- Hosted models default to a 160,000-token history-folding window. Set `working_context = 0` to use
  the full model window, or set a nonzero value to cap hosted and local providers.

## Install

Install the CLI for Linux or macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh -s -- --version v0.1.1
```

Or build this tag from source:

```sh
cargo install --git https://github.com/byte271/Eviq --tag v0.1.1 --locked
```

The release provides CLI archives for Linux and macOS. It does not attach Windows CLI archives or
desktop app installers. See [`desktop/README.md`](../desktop/README.md) to build the desktop app.

## Known limits

- Windows does not have a filesystem sandbox yet. Linux uses Landlock and macOS uses Seatbelt.
- Browser and desktop control operate outside the filesystem sandbox and need careful approval.
- Package caches are writable in the sandbox. Snapshots skip `.git`, ignored files, and files over
  16 MiB; snapshots are not a backup.
- `eviq import` imports a Claude Code or Codex transcript with consent; it is not a full migration
  of another agent's task state.
- Provider behavior varies. Retries and protocol adaptation cannot prevent failures from congested
  or incomplete endpoints.

## Verification for this release

- `cargo build --locked`
- `cargo test --locked -- --test-threads=1` — 721 passed, 5 ignored; all integration suites passed.
- `cargo clippy --all-targets -- -D warnings`
- `cargo fmt --check`
- `cargo build --locked --release --target x86_64-unknown-linux-musl`
- `cd desktop && npm run build`
