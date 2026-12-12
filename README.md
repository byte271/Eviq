<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="Eviq icon" width="96">

# Eviq

**A private coding agent that works where your code lives.**

Eviq pairs frontier and local models with a durable record of your workspace, so every edit, command, decision and checkpoint stays visible and reversible.

[![Download](https://img.shields.io/badge/download-v0.1.1-7c3aed)](https://github.com/byte271/Eviq/releases/latest)
[![License](https://img.shields.io/github/license/byte271/Eviq)](LICENSE)
[![CI](https://img.shields.io/github/actions/workflow/status/byte271/Eviq/ci.yml?label=CI)](https://github.com/byte271/Eviq/actions/workflows/ci.yml)

[**Download**](#download) · [**Quick start**](#quick-start) · [**Tutorial**](docs/TUTORIAL.md) · [**Desktop guide**](desktop/README.md) · [**Releases**](https://github.com/byte271/Eviq/releases)

<img src="docs/images/desktop-main.png" alt="Eviq Desktop main conversation with delegated review" width="880">

</div>

## Download

Download the latest command-line application from [GitHub Releases](https://github.com/byte271/Eviq/releases/latest), or use a direct package link:

| Platform | Package |
|---|---|
| macOS Apple silicon | [eviq-macos-arm64.tar.gz](https://github.com/byte271/Eviq/releases/latest/download/eviq-macos-arm64.tar.gz) |
| macOS Intel | [eviq-macos-x86_64.tar.gz](https://github.com/byte271/Eviq/releases/latest/download/eviq-macos-x86_64.tar.gz) |
| Linux x86_64 | [eviq-linux-x86_64.tar.gz](https://github.com/byte271/Eviq/releases/latest/download/eviq-linux-x86_64.tar.gz) |
| Linux ARM64 | [eviq-linux-aarch64.tar.gz](https://github.com/byte271/Eviq/releases/latest/download/eviq-linux-aarch64.tar.gz) |

Each package has a matching `.sha256` file in the release. On Linux and macOS, the installer downloads, verifies and smoke-tests the right package:

```sh
curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh -s -- --version v0.1.1
```

Windows and desktop-installer packages are not attached to GitHub Releases yet. The desktop app can be built from source with the [desktop guide](desktop/README.md); Windows currently has no filesystem sandbox.

## Quick start

```sh
# 1. Configure a provider
eviq login

# 2. Open a project
cd your-project

# 3. Start working
eviq
```

Or ask once from the command line:

```sh
eviq -p "explain src/lib.rs"
```

Eviq supports Anthropic, OpenAI, OpenRouter, Gemini, DeepSeek, Groq, Mistral, Qwen, Hugging Face, Ollama and custom OpenAI-compatible endpoints.

## Why Eviq

|  |  |
|---|---|
| **Private by default**<br>No Eviq account. No telemetry. Model requests go only to the provider you choose. | **Evidence before completion**<br>Completion claims are checked against observed evidence such as passing checks and changed files. |
| **Rewind real work**<br>Snapshots before prompts and after changed steps power undo, redo, rewind and diff inspection. | **Visible execution**<br>Reads collapse, edits show diffs, commands show output, approvals stay in the transcript. |
| **Teams and Max mode**<br>Delegate independent parts, run isolated attempts in parallel, review every transcript and adopt the best result. | **A sandboxed workspace**<br>Linux uses Landlock and macOS uses Seatbelt; permission modes decide what can write, install or use the network. |

## Watch every step

<img src="docs/images/desktop-workflow.png" alt="Eviq Desktop showing expandable work steps, web sources and the changes panel" width="880">

Eviq streams work as inspectable steps instead of hiding execution behind a final answer. A message entered while it works is queued for the end of the task.

| Key or command | Does |
|---|---|
| `Enter` | Queue a message for after the task |
| `Ctrl+s` | Send a message after the current step |
| `Ctrl+o` | Open or close a tool call, thought or diff |
| `Esc` | Stop the current step |
| `/undo` `/redo` `/rewind` | Move through workspace and conversation checkpoints |
| `/review` | Ask a fresh reviewer to inspect changes |
| `/race N TASK` | Run independent attempts in private copies |
| `/usage` | Show token use, including delegated work |

## Terminal and desktop

### Terminal

The terminal UI is a single executable with durable sessions, task recovery, exact recall, background jobs, shell approvals, project instructions and editor-watch comments. `EVIQ.md` takes priority over `AGENTS.md` and `CLAUDE.md`.

### Desktop

Eviq Desktop starts the same local core for each project. It includes provider and model settings, custom endpoints, themes, window-wide zoom, approval and question cards, read-only team conversations and expandable “Worked for …” transcripts. The Remote page pairs an iPhone with the open project through a short-lived QR code, with an optional Tailscale route for reconnecting away from the local network.

Provider keys can use the operating-system keychain. The desktop app does not install an autostart entry or tray service.

## Choose how much control Eviq has

| Mode | Behavior |
|---|---|
| `plan` | No edits; read-only commands only |
| `ask` | Ask before writes and non-read-only commands |
| `guarded` | Rewindable edits run; risky commands ask |
| `auto` | Ordinary work runs; recognized high-risk commands ask |
| `go` | Sandboxed execution; destructive and push commands ask |
| `full` | Unrestricted mode for disposable environments only |

The sandbox is unavailable on Windows. Browser and desktop control operate outside the filesystem sandbox and need careful approval. Snapshots skip `.git`, ignored files and files over 16 MiB; snapshots are not a backup.

## Privacy

There is no telemetry and no hosted Eviq service. Model requests go to the endpoint you selected. Search queries go to your configured search service or, by default, keyless TinyFish. MCP servers, web fetches and approved tool calls can also access external services.

`eviq api serve` exposes a loopback-only API broker for credentials you explicitly stored through `eviq login` or `eviq setup`. On Linux, sessions and snapshots are stored under `~/.local/share/eviq` by default; see [local data retention](SECURITY.md#local-data-retention).

## Documentation

[Tutorial](docs/TUTORIAL.md) · [Design](DESIGN.md) · [Desktop guide](desktop/README.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md)

## License

Apache-2.0. [LICENSE](LICENSE) · [NOTICE](NOTICE)
