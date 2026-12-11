# Eviq

A coding agent for the command line.

The model reasons. Eviq keeps the workspace, the task, and the record of what actually ran, so a long session does not depend on the model remembering. It is one static binary. It runs on your machine. It sends nothing home.

<img src="docs/images/welcome.png" alt="Eviq waiting for a task: the name, the prompt, and the current mode" width="880">

`v0.1.0` is the first public alpha. Expect breaking changes before stable. Review what it asks to run. Use version control. A snapshot can rewind a step. It is not a backup.

The ten-minute tour is the [tutorial](docs/TUTORIAL.md).

## A session

<img src="docs/images/session.png" alt="Eviq reading a file, showing the edit in red and green, and recording a checkpoint" width="880">

You name the change. Eviq reads the file, shows the diff, and checkpoints the workspace. `/undo` puts that step back. While it works, Enter queues a message for the end of the task, and `ctrl+s` hands the message over after the current step. `ctrl+o` opens a collapsed tool call, thought, or diff.

## What it keeps straight

Most coding agents ask the model to remember the task. Eviq does not.

| | |
|---|---|
| **The workspace is the truth** | Files on disk, checks that ran, and calls you declined are restated before each request. The transcript is not. |
| **History is append-only** | Nothing already sent is rewritten. When the window fills, older turns fold into excerpts cut from the log. `recall` still searches the original text. |
| **A claim needs evidence** | "Tests pass" is sent back if Eviq never saw a passing run. A named file that does not exist is sent back. |
| **Every change can be undone** | The workspace is snapshotted before each prompt and after each step: edits, commands, subagents, and your own editor. |
| **Commands stay in a sandbox** | Writes are limited to the workspace, temp directories, and package caches. `.git` is read-only unless that command is granted the write. Linux uses Landlock. macOS uses Seatbelt. |

Project instructions are read from `EVIQ.md`, then `AGENTS.md`, then `CLAUDE.md`. In a long session those words are put back in front of the model as the file wrote them.

## Get started

1. Install Eviq.

 **Linux and macOS:**

 ```sh
 curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh -s -- --version v0.1.0
 ```

 The script downloads the release over HTTPS, checks its SHA-256, runs the binary once, and installs it into `~/.local/bin`. If a step fails, nothing is changed. `--prefix DIR` chooses another location.

 Prebuilt binaries exist for Linux x86_64, Linux aarch64, macOS Apple silicon, and macOS Intel. There is no Windows build yet, and Windows has no filesystem sandbox. Build from source anywhere Rust runs:

 ```sh
 cargo install --git https://github.com/byte271/Eviq --tag v0.1.0 --locked
 ```

2. Open a project and start it.

 ```sh
 export ANTHROPIC_API_KEY=...    # or OPENAI_API_KEY
 cd your-project
 eviq
 ```

 A local model is the same command with a different endpoint:

 ```sh
 EVIQ_PROVIDER=openai \
 EVIQ_BASE_URL=http://localhost:11434/v1 \
 EVIQ_MODEL=qwen3-coder \
 eviq
 ```

 `eviq setup` chooses an endpoint. `eviq login` stores a key, or uses the official ChatGPT sign-in. `eviq doctor` checks the config, the endpoint, the sandbox, and the workspace.

Seventeen named endpoints are built in, including `openrouter`, `gemini`, `deepseek`, `groq`, `mistral`, `qwen`, and `huggingface`. Claude subscription plans cannot be used by third-party tools.

## The commands you will actually use

```sh
eviq "add a --verbose flag"
eviq -c                          # continue the last session
eviq -p "explain src/lib.rs"    # one prompt, the answer on stdout
```

Inside a session, `/help` lists every command. `/help COMMAND` explains one.

Use `eviq --ecosystem claude-code` to select a project-instruction profile in the terminal. Desktop uses the agent choice made during setup. The profiles are `claude-code`, `codex`, `cursor`, `open-code`, and `gemini-cli`; other desktop choices use Eviq defaults. Profile-specific files load only after you trust the workspace with `eviq trust add`. Eviq gives `EVIQ.md` priority. Cursor also reads unconditional `alwaysApply: true` rules. These profiles do not run another agent's configuration or change what Eviq is allowed to do.

The Claude Code profile supports `/compact`, `/clear`, `/init`, and `/resume [ID]` and adds Alt+Enter for a new line. The Codex profile supports `/approvals` and `/model` and adds Ctrl+J for a new line. Desktop model switches still require an explicit connection test. OpenCode reads explicit relative Markdown files listed under `instructions` in a trusted `opencode.json`; it does not load URLs or globs.

The desktop model form can save tested Anthropic and OpenAI keys in Linux Secret Service, Windows Credential Manager, or macOS Keychain. Uncheck the save option for a session-only key; no desktop plaintext file is used. The form offers to move an existing Eviq CLI key only with your consent. After that provider's key is verified in the keychain, its entry is removed from the CLI's `keys.toml`. The CLI does not read the desktop keychain; use an environment variable or a separate login if you still use the CLI.

| | |
|---|---|
| `/undo` `/diff` `/rewind` | step back, see the change, restore a checkpoint |
| `/init` | write `EVIQ.md` from this repository |
| `/check` | the command that must pass after a change |
| `/mode` | how much it may do without asking |
| `/model` `/think` | which model, and how hard it thinks |

`guarded` is the default. Edits run. A command asks unless it only reads. `go` keeps the sandbox and runs ordinary commands. It still asks before a delete, a push, an install, or the network. `full` turns the sandbox off and skips ordinary prompts, but recognized high-risk shell commands still require one-time interactive confirmation. `shift+tab` cycles the modes and never lands on `full`.

## What leaves the machine

Three things can leave: requests to the model endpoint you configured, calls you approve, and MCP servers you configured. There is no telemetry and no account. Sessions and snapshots stay in `~/.local/share/eviq` by default on Linux. See [local data retention](SECURITY.md#local-data-retention) for what is saved and how to remove it.

For a Streamable HTTP MCP server on Linux, add a server to your Eviq user `config.toml`:

```toml
[mcp.example]
url = "https://example.com/mcp"
disabled_tools = ["write_record"]
```

Connections use Eviq's network rules. `disabled_tools` matches exact server tool names and also works for stdio servers. Streamable HTTP accepts JSON and SSE responses. For a legacy HTTP+SSE server, use its SSE URL and set `transport = "sse"`; the server must advertise a POST endpoint on the same origin.

For an OAuth server, add `[mcp.example.oauth]` with the public client's `client_id`, HTTPS `authorization_url` and `token_url`, and optional `scope`. Register a loopback redirect at `http://127.0.0.1:<dynamic-port>/auth/callback` with the authorization server. Run `eviq mcp authorize example` to sign in explicitly using PKCE S256. The token exchange and MCP requests use the managed broker; the consent page uses your browser. The access token is stored locally with owner-only permissions. Automatic discovery, registration, and token refresh are not supported; authorize again when the token expires.

To import MCP definitions, run `eviq mcp import <claude-code|cursor|codex|open-code> <file>` to preview an explicit config file. Review the commands, arguments and destinations, then rerun with `--apply` to add them to your user configuration. Import never starts a server or overwrites a name. Environment variables, headers, OAuth settings, and trust are not copied; review arguments and URL paths for any embedded credentials before applying.

The limits of the sandbox, the browser, and desktop control are in [SECURITY.md](SECURITY.md).

## Move a session

`eviq export handoff.eviq` exports the latest closed session without workspace files.
Use `--code diff` for changes since the last task started or `--code full` for the workspace
and checkpoint history. `--redact` masks common personal identifiers in the transcript and
refuses code that would need the same treatment. Review the session and source before sharing:
automated secret detection cannot recognize every private value.

Export prints a SHA-256 digest and a separate 64-character key. Share the key privately and
verify the digest with the sender. In the destination workspace, pipe the key from a private
source into `eviq import handoff.eviq --sha256 DIGEST --scan-only`. Review the report, then
repeat with `--yes` instead of `--scan-only` to restore. Full imports need an empty workspace;
diff imports need files that match the recorded base. The import prints the command to resume.
Imported workspaces do not load project instructions until explicitly trusted.

## Docs

[Tutorial](docs/TUTORIAL.md) · [Alpha notes](docs/RELEASE-v0.1.0.md) · [Design](DESIGN.md) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md)

Apache-2.0. [LICENSE](LICENSE) · [NOTICE](NOTICE)
