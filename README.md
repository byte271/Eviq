<div align="center">

# Eviq

A local-first coding agent for the terminal and desktop.

[![Latest release](https://img.shields.io/github/v/release/byte271/Eviq)](https://github.com/byte271/Eviq/releases/latest)
[![License](https://img.shields.io/github/license/byte271/Eviq)](LICENSE)
[![CI](https://img.shields.io/github/actions/workflow/status/byte271/Eviq/ci.yml?label=CI)](https://github.com/byte271/Eviq/actions/workflows/ci.yml)

[Install](#install) · [Quick start](#quick-start) · [Docs](#docs) · [Tutorial](docs/TUTORIAL.md) · [Changelog](CHANGELOG.md)

</div>

<img src="docs/images/welcome.png" alt="Eviq waiting for a task: the name, the prompt, and the current mode" width="880">

Eviq pairs a language model with a durable local record of the workspace, task and observed work. The CLI is a single executable; Linux musl builds can be static, and the desktop app starts the same local core. There is no Eviq account or telemetry; model requests and tool calls go to the services you select or invoke. `v0.1.1` is the first stable release. Review actions and use version control: snapshots are not a backup.

## Why Eviq

- The workspace and observed tool results are the source of truth; the model does not have to remember them.
- The transcript is append-only. Older turns fold into excerpts, while recall can search the original text.
- Completion claims are checked against evidence Eviq observed, such as a passing check or an existing file.
- Snapshots before prompts and after changed steps let `/undo` restore workspace and conversation state.
- The sandbox confines commands on supported Linux and macOS systems. Windows has no filesystem sandbox yet.
- Provider and model capabilities determine the request protocol and supported reasoning options.

## Install

| Platform | Command |
|---|---|
| Linux and macOS CLI | `curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh \| sh -s -- --version v0.1.1` |
| Windows CLI | No prebuilt CLI archive is published; install from source below. Windows has no filesystem sandbox. |
| Desktop app | [GitHub Releases](https://github.com/byte271/Eviq/releases) publishes CLI archives, not desktop packages. See the [desktop guide](desktop/README.md) for Linux build instructions. |
| From source | `cargo install --git https://github.com/byte271/Eviq --tag v0.1.1 --locked` |

The release workflow publishes CLI archives for Linux x86_64 and aarch64, and macOS Intel and Apple silicon. The desktop CI builds a macOS app, but it does not attach desktop packages to GitHub Releases.

The installer downloads over HTTPS, checks SHA-256, runs the binary before replacing an existing install, and leaves the existing install untouched if a step fails. It installs under `~/.local/bin` by default, accepts `--prefix DIR`, and supports `--from-source` when a prebuilt archive is unavailable.

## Quick start

1. Configure a provider with `eviq login`, or set `ANTHROPIC_API_KEY` or `OPENAI_API_KEY`. `eviq login chatgpt` starts the official ChatGPT sign-in.
2. Open a project: `cd your-project && eviq`.
3. Type a task, review any approval cards, and inspect the resulting diff.

For a one-shot answer on stdout, run `eviq -p "explain src/lib.rs"`.

## A session

<img src="docs/images/session.png" alt="Eviq reading a file, showing the edit in red and green, and recording a checkpoint" width="880">

Eviq streams work as steps: reads and searches collapse, edits show their diff, and commands show their exit status. A message entered while it works is queued for the end of the task.

| Key | Does |
|---|---|
| `Enter` | Queue a message for after the task |
| `Ctrl+s` | Send a message after the current step |
| `Ctrl+o` | Open or close a collapsed tool call, thought or diff |
| `Esc` | Stop the current step |
| `/undo` | Restore the workspace and conversation to before the last prompt |

## Features

### Desktop app

- Settings manages providers, custom OpenAI-compatible endpoints, models, permission mode, reasoning effort, appearance and tools. A model switch requires a connection test.
- Six themes each have light and dark schemes. Zoom is available in Settings and with `Ctrl +`, `Ctrl −` and `Ctrl 0`.
- Approval and question cards keep decisions in the conversation. Team-member conversations are read-only, and finished work expands from its “Worked for …” line.
- The Remote settings page pairs an iPhone with the open project using a short-lived QR code and confirmation digits; an optional Tailscale route supports reconnecting away from the local network.
- Saved provider keys use the operating system keychain, not a desktop plaintext file; a session-only option is available. The app offers to move a CLI key only with your consent; the CLI does not read the desktop keychain. See the [desktop guide](desktop/README.md).

### Terminal

- The terminal UI shows a live task list, diffs, approvals, checks and session history.
- `EVIQ.md` takes priority over `AGENTS.md` and `CLAUDE.md`. In trusted workspaces, `--ecosystem` can load `claude-code`, `codex`, `cursor`, `open-code` or `gemini-cli` instructions and command aliases. Desktop uses the profile selected during setup; untrusted workspaces do not load profile files.
- Visible failure output can stop a foreground command after a quiet period. The shell also supports background jobs and parallel read-only command waves.
- `/watch` can apply or explain saved editor comments ending in `eviq!` or `eviq?`.

### Agents, teams and Max

- Writing subagents use role-specific prompts and separate private copies. A worker at its step limit gets a final turn to report what it completed and what remains. Nested delegation is not enabled.
- `/race` and Eviq Max run attempts in isolated copies. Max can delegate independent parts to a writing team; small tasks can stay with the lead. Each attempt receives an independent review, and one failed attempt does not discard other results.
- Transcripts for all attempts are retained, including attempts that were not adopted.

### Models and providers

- `eviq setup` chooses an endpoint; `eviq doctor` checks configuration, connectivity, sandbox and workspace. Choose a preset, a local Ollama endpoint, or a custom OpenAI-compatible endpoint. Claude subscription plans cannot be used by third-party tools.
- Seventeen built-in provider presets include OpenRouter, Gemini, DeepSeek, Groq, Mistral, Qwen and Hugging Face. For Ollama, set `EVIQ_PROVIDER=openai`, `EVIQ_BASE_URL=http://localhost:11434/v1` and `EVIQ_MODEL=qwen3-coder`.
- Reasoning effort and wire protocol adapt to provider support. The process allows up to 64 concurrent model requests; SSE keep-alive bytes can wait up to 15 minutes for the next model event.
- `/usage` includes token use from subagents and Max attempts. Claude subscription plans cannot be used by third-party tools.

### Web search

- `web_search` uses configured search providers first and keyless TinyFish by default. Using search sends the query to that service.
- Pages are returned as Markdown. Chrome handles sites that need JavaScript or a sign-in; saved logins are filled only after approval, and Eviq does not see the password.

## Permission modes

| Mode | Edits | Commands | Shell network and installs | Sandbox |
|---|---|---|---|---|
| `plan` | Refused | Read-only commands only | Shell writes, network commands and installs are refused; read-only fetch tools may run | On where supported |
| `ask` | Ask before every write | Ask before every non-read-only command | Ask | On where supported |
| `guarded` | Rewindable workspace edits run | Read-only commands run; other commands ask | Ask | On where supported |
| `auto` | Run | Ordinary commands run; recognized high-risk commands ask | Ask unless separately approved | On where supported |
| `go` | Run | Ordinary commands run; destructive and push commands ask | Ask | On where supported |
| `full` | Run | Run; high-risk shell commands ask in interactive sessions | Run | Off |

The sandbox is unavailable on Windows. `eviq -p --mode full "..."` is unattended and automatically allows recognized high-risk shell commands. Use it only in a disposable environment. The desktop bridge never enables unattended full mode.

## Commands you will use

| Command | Does |
|---|---|
| `eviq -c` / `eviq --resume ID` | Continue the last session or resume one by ID or name |
| `/init` | Write `EVIQ.md` from the repository |
| `/check COMMAND` | Set the command that must pass after a change |
| `/undo`, `/redo`, `/rewind`, `/diff` | Restore a step, redo it, choose a checkpoint, or inspect changes |
| `/mode`, `/model`, `/think` | Choose permission mode, provider/model, or reasoning effort |
| `/usage` | Show session tokens, including delegated work |
| `/review` | Ask a fresh reviewer to inspect changes |
| `/race N TASK` | Run independent attempts in private copies |
| `eviq -p --max TASK` | Run Eviq Max in print mode; default is four attempts |

`/help` lists commands; `/help COMMAND` explains one.

## Privacy: what leaves the machine

Model requests go to the endpoint you selected. Search queries go to a configured service or, by default, keyless TinyFish. MCP servers, web fetches and approved tool calls can also access external services. There is no telemetry or Eviq account. On Linux, sessions and snapshots are stored under `~/.local/share/eviq` by default; see [local data retention](SECURITY.md#local-data-retention).

MCP supports stdio and managed Streamable HTTP. For example:

```toml
[mcp.example]
url = "https://example.com/mcp"
disabled_tools = ["write_record"]
```

Streamable HTTP accepts JSON and SSE responses; legacy HTTP+SSE can use `transport = "sse"` when the server advertises a same-origin POST endpoint. On Linux, OAuth authorization is explicit with `eviq mcp authorize NAME` and PKCE; tokens are stored locally with owner-only permissions. Automatic discovery, registration and token refresh are not supported.

`eviq mcp import SOURCE FILE` previews an explicit config file; `SOURCE` is `claude-code`, `cursor`, `codex` or `open-code`. Review it and rerun with `--apply` to add servers. It does not start servers, overwrite names, or copy environment variables, headers, OAuth settings, trust or credentials; review arguments and URLs for embedded secrets. OAuth discovery, registration and token refresh are not automatic. `eviq api serve` exposes a loopback-only API broker for credentials you explicitly stored through `eviq login` or `eviq setup`.

## Move a session

`eviq export handoff.eviq` exports the latest closed session without workspace files. Use `--code diff` for changes since the last task started or `--code full` for workspace and checkpoint history. `--redact` masks common personal identifiers and refuses code that would need the same treatment; review the file before sharing.

Export prints a SHA-256 digest and a separate key. Share the key privately and verify the digest with the sender. In the destination workspace, run `eviq import handoff.eviq --sha256 DIGEST --scan-only`, review the report, then repeat with `--yes` to restore. Full imports need an empty workspace; diff imports need files matching the recorded base. Imported workspaces do not load project instructions until explicitly trusted.

## Docs

[Tutorial](docs/TUTORIAL.md) · [GitHub Releases](https://github.com/byte271/Eviq/releases) · [Design](DESIGN.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md) · [Desktop guide](desktop/README.md)

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md)

## License

Apache-2.0. [LICENSE](LICENSE) · [NOTICE](NOTICE)
