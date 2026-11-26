# Changelog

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
