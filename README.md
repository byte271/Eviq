# Eviq

Eviq is a coding agent that lives in your terminal. You say what should change. It reads the project, edits the files, runs the commands, and checks the result. It runs on your machine, with whatever model you connect, and it sends nothing home.

`v0.1.0` is the first public alpha. Expect breaking changes before stable. Review what it asks to run. Use version control. Snapshots let you rewind a step. They are not a backup.

The ten-minute tour is the [tutorial](docs/TUTORIAL.md).

## Get started

1. Install Eviq.

 **Linux and macOS:**

 ```sh
 curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh -s -- --version v0.1.0
 ```

 The script downloads the release over HTTPS, checks its SHA-256, runs the binary once, and installs it into `~/.local/bin`. If a step fails, nothing is changed. `--prefix DIR` chooses another location.

 Prebuilt binaries exist for Linux x86_64, Linux aarch64, macOS Apple silicon, and macOS Intel. There is no Windows build yet, and Windows has no filesystem sandbox. Build from source on any of them:

 ```sh
 cargo install --git https://github.com/byte271/Eviq --tag v0.1.0 --locked
 ```

2. Open a project and start it.

 ```sh
 export ANTHROPIC_API_KEY=...    # or OPENAI_API_KEY
 cd your-project
 eviq
 ```

 A local model works the same way:

 ```sh
 EVIQ_PROVIDER=openai \
 EVIQ_BASE_URL=http://localhost:11434/v1 \
 EVIQ_MODEL=qwen3-coder \
 eviq
 ```

 `eviq setup` chooses an endpoint. `eviq login` stores a key, or uses the official ChatGPT sign-in. `eviq doctor` checks the config, the endpoint, the sandbox, and the workspace.

Built-in endpoints include `meta`, `openrouter`, `gemini`, `deepseek`, `groq`, `mistral`, `xai`, `together`, `fireworks`, `qwen`, and `huggingface`. Claude subscription plans cannot be used by third-party tools.

## Use it

```sh
eviq "add a --verbose flag"
eviq -c                          # continue the last session
eviq -p "explain src/lib.rs"    # one prompt, answer on stdout
```

Inside a session, `/help` is the map and `/help COMMAND` explains one feature. The ones you will use first:

| | |
|---|---|
| `/undo` `/diff` `/rewind` | step back, see the change, restore a checkpoint |
| `/init` | write `EVIQ.md` from this repository |
| `/check` | the command that must pass after a change |
| `/mode` | how much it may do without asking |
| `/model` `/think` | which model, and how hard it thinks |

`guarded` is the default: edits run, and a command asks unless it only reads. `go` keeps the sandbox and runs ordinary commands. It still asks before a delete, a push, an install, or the network. `full` turns the sandbox and the prompts off. `shift+tab` cycles the modes and never lands on `full`.

Type while it works and press Enter. The message waits until the task finishes. `ctrl+s` sends it after the current step. `ctrl+o` opens a collapsed tool call, thought, or diff.

Project instructions are read from `EVIQ.md`, then `AGENTS.md`, then `CLAUDE.md`. In a long session those words are repeated from the file itself. Eviq does not summarize them.

## What stays on your machine

Three things can leave the machine: requests to the model endpoint you configured, calls you approve, and MCP servers you configured. There is no telemetry and no account. Sessions and snapshots stay in `~/.local/share/eviq`. `eviq session rm` deletes them.

Commands run in a sandbox. Writes stay in the workspace, temp directories, and package caches. `.git` stays read-only unless that command is granted the write. Linux uses Landlock. macOS uses Seatbelt. The limits are in [SECURITY.md](SECURITY.md).

Every prompt and every step is snapshotted, so `/undo` can put the workspace back. When the context window fills, older turns fold into excerpts cut from the log. `recall` still searches the original text.

## Docs

[Tutorial](docs/TUTORIAL.md) · [Alpha notes](docs/RELEASE-v0.1.0.md) · [Design](DESIGN.md) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md)

Apache-2.0. [LICENSE](LICENSE) · [NOTICE](NOTICE)
