# Changelog

## Unreleased

- **Watch mode.** Save a comment that ends in `eviq!` in any editor and Eviq makes the change and
  deletes the comment; `eviq?` gets an answer, and a comment starting with `eviq` adds context.
  Comments already in a file, committed ones and Eviq's own never count, and only one Eviq watches
  a folder. `/watch` turns it off and on.
- **Hooks.** Your commands at four moments: `before_tool` can block a call, `after_edit` formats
  (and the model learns what it rewrote), `prompt` adds context, and `done` can send a task back.
- **Your own slash commands**, from Markdown files with `$ARGUMENTS`.
- **`/review`** has a fresh read-only reviewer go over your uncommitted changes or a branch, and
  **`/init`** writes `EVIQ.md` from the repository.
- **Notifications** when a long task finishes or Eviq needs an answer.
- **Fixes.** The reviewer at xhigh and max now runs as the read-only `review` role (it ran as
  `explore`), and `/export` never overwrites a file other than its own earlier export.
- **New interface.** Full screen, with folding: tool calls, thinking and output collapse to one line
  you can open. Approval cards preview the exact change. A live checklist and a task panel. Pip,
  a pixel-art penguin, says hello.
- **Talk while it works.** Enter queues a message for after the task; `ctrl+s` sends it now, and
  Eviq reads it after its current step.
- **Fewer errors, fewer made-up APIs.** Each edited file is parsed right away (Python names that
  are never defined are caught too, with pyflakes). New type errors from the project's own checker
  go back to the model after every change, without the noise of errors that were already there. A
  map of the workspace comes with the first message, and the brief names the tests to run. At
  xhigh and max, a fresh reviewer checks large changes before they are reported done.
- **Thinking levels.** `/think` or `ctrl+t` picks low to max, each with its own animation.
- **Keys** are configurable under `[keys]`.
- **`search`.** Ranked local code search in one call, from an index built in the background.
- **Scout.** Related code appears under the input as you type and goes along as hints. An optional
  cheap `scout` model answers simple questions, hands anything harder to the main model, and
  suggests habits you confirm; `eviq setup` offers one.
- **`fetch`** returns clean Markdown: structure, code blocks and tables kept, page clutter dropped.
- **`browser`.** Eviq's own headless Chrome with numbered element refs for clicking and typing.
  `/chrome` saves logins that are filled without the model seeing them, clears site data, and
  installs Chrome for Testing.
- **Crash safety.** Durable logs and writes, a resume offer after a crash or power cut, no orphaned
  commands, and the unsent message survives.
- **Desktop control** turns on with `/computer` and now works on Wayland (grim, ydotool, wtype)
  as well as X11 and macOS, with `zoom`, `open` and `wait`; `eviq doctor` says what is missing.
- **Thirteen built-in skills**, including `toolkit` for almost any task beyond code, with guides
  that load on demand; skills can now hold extra files loaded with `skill {name, file}`.
- **One-step setup.** Paste an Anthropic or OpenAI key and Eviq picks the rest; with a key already
  in the environment there is no setup at all.
- **Tutorial.** [Eviq in ten minutes](docs/TUTORIAL.md), also built in: `/tutorial` shows it offline.
- **Install script.** `install.sh` verifies the release checksum, tries the binary, then installs
  it, changing nothing on failure; a release workflow publishes the archives it needs. Missing
  helpers come with the exact install command for your package manager.
- **Performance guard.** When the machine runs out of memory or is badly overloaded, Eviq asks
  whether to pause; pausing freezes its commands until you resume.

## 0.2.0

The command-line foundation: sessions that neither break nor forget, claims backed by evidence,
and defenses that hold up.

- **Task brief.** Eviq appends the request, plan, notes, changed files, check results, stale reads
  and declined calls, all kept from the workspace and from real runs.
- **Append-only context.** Nothing already sent is rewritten between fold epochs. Focused files are
  shown again only when they change.
- **Robust sessions.** Broken transcripts are repaired before every request. Torn logs, dropped
  streams and context overflows are recovered.
- **Grounding tools.** `note`, `changes`, `revert` and `check`. Final replies that claim unseen
  passes or name missing files go back to the model.
- **Models.** Adaptive thinking, `effort` and refusal handling for current Claude models
  (`claude-opus-5-5` is the default). The OpenAI Responses API now carries reasoning across turns.
  GPT models get `apply_patch`.
- **More tools.** `recall` searches earlier sessions; `web_search` uses Brave, Tavily or SearXNG.
- **Security.** Read-only detection checks each flag, so `rg --pre` and `sort -o` now ask. `.git` and
  agent config are read-only for commands. Writable caches are narrowed. Project skills and roles
  need trust. Reads outside the workspace ask. `fetch` refuses private addresses and redirects.
  Subagents never exceed their parent's mode.
- **Benchmark.** Task-specific hints are removed; every agent gets the same prompt.
- **CLI.** Naming is consistent (`eviq session|skill|memory|trust list|add|rm`), MCP tools are named
  `mcp__server__tool`, and `eviq doctor` checks the setup.
- Contributor, security and naming guides.

## 0.1.0

First version.
