# Eviq in ten minutes

## 1. Start

```sh
curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh -s -- --version v0.1.1
export ANTHROPIC_API_KEY=sk-...     # or OPENAI_API_KEY; without one, Eviq walks you through setup
cd your-project
eviq
```

This tutorial covers the current stable release.

The welcome screen says Eviq. Type what you want and press **Enter**. Run `eviq doctor` any time to see
what works on your machine and what to fix. In a new project, `/init` writes `EVIQ.md`: how to build
and test it, read by Eviq at every start.

## 2. Your first task

Ask about the project first. A question changes nothing, and it shows you how Eviq works:

> how is this project organized?

Then ask for a change:

> the end date is missing from date ranges; fix it and run the tests

While Eviq works you see one line per step. Searches and reads fold into a single "Explored" line,
edits show their diff, and commands show their exit code. **Click a `▸` line**, or press
**ctrl+o** and use ↑↓ and Enter, to open or close any of them. `a` opens all, `z` closes all,
`y` copies one.

When Eviq wants to run a command or edit in a mode that asks, a card shows exactly what will
happen: **y** yes, **a** always (for this kind of action), **n** no, **e** no, and say what to do
instead.

## 3. Talk to it while it works

- Type and press **Enter**: the message waits and is sent when the task finishes.
- Press **ctrl+s** instead: Eviq reads it after its current step, so you can steer mid-task.
- **Esc** stops the current step. **↑** on an empty line takes back the last waiting message.

## 4. Nothing is lost

Eviq snapshots your files before every prompt and after every step, shell commands included.

| | |
|---|---|
| `/undo` | put files and conversation back to before your last message |
| `/redo` | bring back what `/undo` or `/rewind` removed |
| `/rewind` | list checkpoints; `/rewind 3` restores one, `code` or `chat` for one side |
| `/diff` | what changed since your last message |

If your computer crashes or loses power mid-task, the next `eviq` offers to resume where it stopped
and tells you which step was interrupted. A message you were still typing comes back too.

## 5. How hard it thinks, and how much it asks

- **ctrl+t** (or `/think high`) cycles low → medium → high → xhigh → max. Deeper is slower and
  better on hard problems; at xhigh and max, a fresh reviewer checks large changes before Eviq
  reports them done.
- **shift+tab** (or `/mode`) cycles plan (read-only) → ask → guarded → go → auto. `go` keeps the
  sandbox, runs ordinary commands, and still asks before a delete, a push, an install, or the
  network. `/mode full` disables the sandbox and skips ordinary prompts. In the interactive
  terminal and desktop, recognized high-risk shell commands still ask for confirmation.

  `eviq -p --mode full "..."` is unattended and automatically allows recognized high-risk shell
  commands. Use it only in a disposable environment. The desktop bridge never enables unattended
  full mode. Changes outside the workspace may not be rewindable.

## 6. It checks its own work

Eviq parses every file it edits. In a workspace you explicitly trust with `eviq trust add`,
it can also run the project's type checker inside the sandbox and tell the model only about new
errors. Automatic type checking is skipped when the sandbox is off or unavailable. To make a command the bar
every change must pass:

```
/check cargo test -q
```

For big tasks Eviq keeps a live checklist (**ctrl+b** shows the task panel). To try several
approaches at once and keep the best: `/race 3 make the parser faster`. Before you commit,
`/review` has a fresh reviewer read your changes and report real problems.

Eviq Max runs several attempts in private copies, each with a subagent team and an independent
review before adoption. One failed attempt does not cancel the others; transcripts for all attempts
are kept with the session. Max uses substantially more model tokens than one prompt. Writing
subagents receive role-specific instructions; if one reaches its step limit, it gets a final turn
to report what it completed and what remains.

## 7. Your editor, files, commands and the web

- Stay in your editor: write a comment that ends in `eviq!` and save. Eviq makes the change and
  deletes the comment. End the comment in `eviq?` to ask about that code instead. `/watch off`
  stops this.

  ```python
  def average(xs):
      # return 0 for an empty list eviq!
      return sum(xs) / len(xs)
  ```
- `@src/main.rs` mentions a file (Tab completes names).
- `!git status` runs a command; its output goes to Eviq with your next message. `!!` keeps it private.
- Eviq reads web pages as clean Markdown and has its own Chrome for sites that need JavaScript or a
  sign-in. `web_search` uses configured services first and keyless TinyFish by default; using it
  sends the query to that search service. Save a login with `/chrome` → *Add a saved login*: Eviq
  fills it in when you approve and never sees the password.
- `/computer on` lets Eviq see and use your desktop, asking before every action.

## 8. Skills, memory and habits

Eviq includes built-in skills. `toolkit` covers documents, spreadsheets, data, media, scraping, scripts,
servers and databases, so "turn this PDF into a spreadsheet" just works. Say "from now on, use pnpm"
and Eviq remembers it (`/memory` to see or forget). With a `scout` model set, Eviq answers simple
questions quickly and suggests habits it noticed. Nothing is saved until you press **y**.

Memory is portable: `eviq memory export memory.md` writes it, and `eviq memory import memory.md`
restores it after confirmation. To bring user preferences from Codex, run `eviq memory import codex`;
Eviq asks before reading the Codex memory file and copies the preference bullets verbatim rather than
letting a model reinterpret them.

## 9. Sessions

`/usage` shows token use for the session, including subagent and Max-member totals.
`eviq -c` continues the last session, `/name payments-fix` names this one, and
`eviq --resume payments-fix` picks it up later. `/fork` branches the conversation, `/export` writes
it as Markdown, `/new` starts fresh. `eviq import latest` brings the newest Claude Code or Codex
session for this workspace into Eviq after you approve reading that session log.

## 10. Make it yours

`~/.config/eviq/config.toml`:

```toml
model = "claude-opus-5-5"
effort = "high"
mode = "guarded"
check = "cargo test -q"
scout = "claude-haiku-5-5"

[keys]
send_now = "ctrl+s"
newline = ["shift+enter", "alt+enter"]
```

The top-level config keys are:

| Key | Purpose |
|---|---|
| `provider`, `model`, `base_url`, `api_key_env`, `api` | Choose a provider, model, endpoint, key-variable name, and OpenAI wire protocol (`responses` or `chat`). |
| `mode`, `allow`, `sandbox`, `network` | Set permission mode, command prefixes that never ask, sandbox use, and network access for sandboxed commands. |
| `system_prompt`, `system_prompt_replace`, `personality` | Add or replace system instructions; choose `warm` or `plain` tone. |
| `thinking`, `effort`, `temperature`, `max_tokens`, `context`, `max_steps`, `small_model` | Set reasoning, sampling, output and history budgets, step limit, and compact local-model protocol. `effort` accepts `low`, `medium`, `high`, `xhigh`, or `max`; `reasoning_effort` is an alias. |
| `working_context` | Cap the history-folding window; hosted providers default to 160,000 tokens, `0` disables the cap, and a nonzero value also caps local providers. |
| `check` | Run this command after file changes and send failures back to the model. |
| `tool_env_allow` | Allow additional parent environment-variable names into tools; configured credentials remain blocked. |
| `subagents` | Use `ask` (default) or `auto` for starting writing subagents. |
| `captcha_timeout_secs` | Set the desktop Live-view browser verification timeout (1–900 seconds). |
| `computer`, `computer_picture`, `computer_apps` | Enable isolated Linux computer use, save its screenshots, and allow named applications. |
| `mcp` | Configure named MCP servers, including stdio and managed HTTP transports. |
| `scout`, `route` | Choose a fast helper model and whether to route simple questions to it. |
| `keys` | Bind actions to one or more key sequences. |
| `hooks` | Run user commands at configured task events with `[[hooks]]`. |
| `watch` | Enable or disable watching trusted workspace comments for `eviq!` and `eviq?`. |

`computer_apps` is a table of application names to absolute executable paths. `mcp` is a table of
servers; `keys` maps actions to one or more key sequences. See the config examples in this guide
for `[keys]`, `[mcp.SERVER]`, and `[[hooks]]`.

`/keys` lists every key. `/help` is a short command map, `/help COMMAND` explains one feature,
and `/help all` lists every command. If your machine runs short of memory while Eviq works, it
offers to pause (**ctrl+r** resumes).

A Markdown file in `~/.config/eviq/commands/` becomes a command: `ship.md` is `/ship`, and
`$ARGUMENTS` in it is what you type after the name. Hooks run your own commands as Eviq works, for
example a formatter after every edit:

```toml
[[hooks]]
on = "after_edit"
run = "cargo fmt"
```

## Desktop

The desktop app has a searchable Settings page for providers, custom OpenAI-compatible endpoints,
models, permission mode, thinking effort, and appearance. Choose among six themes, each with light
and dark schemes. Approval and question cards keep decisions in the chat; team-member conversations
are read-only, and the work for a turn can be expanded from its “Worked for …” line. The Remote
settings page pairs an iPhone to the open project over the local network and can use a Tailscale
address for reconnecting elsewhere. See the [desktop guide](../desktop/README.md) for setup.
