# Security

Eviq runs a language model's tool calls on your machine. This file says what Eviq defends against,
how it does so, and where each defense stops. If a claim here is wrong, that is a security bug.

The threat model and defenses are documented and tested, but have not had an independent security
review. Treat the limits below as part of the security model, not as fine print.

## Reporting

Report vulnerabilities privately through **Security → Report a vulnerability** on GitHub. Please do
not open a public issue for a vulnerability that is not fixed yet. We reply as soon as we can, work
on the fix with you, and credit you in the advisory and in [CONTRIBUTORS.md](CONTRIBUTORS.md),
unless you would rather not be named.

## Security is a community project

You do not need to find a vulnerability to help:

- Try to break a defense listed below, then send the bypass as a failing test next to the code it
  defeats (`tools/readonly.rs`, `sandbox.rs`, `tools/web.rs`, `trust.rs`, `policy.rs`).
- Narrow something in **Limits**, such as the list of writable package caches.
- Review this threat model and open an issue where it is unclear or incomplete.
- Review a pull request labeled `security`.

Every one of these counts as a contribution and earns a place in CONTRIBUTORS.md.

## Threat model

These are untrusted: the model, everything the model reads (files, web pages, MCP output) and the
workspace itself. A cloned repository must not be able to change how Eviq behaves beyond its
project instructions (`EVIQ.md`, `AGENTS.md`, `CLAUDE.md`).

These are trusted: you, your user account, your config directory and the model endpoint you chose.

## Defenses

| Risk | Defense | Code |
|---|---|---|
| A command writes outside the project | Landlock (Linux) or Seatbelt (macOS) let commands write only the workspace, temp directories and package download caches. Program directories in your home (`~/.cargo/bin`, `~/go/bin`, `~/.local/bin`) stay read-only. | `sandbox.rs` |
| A command plants a git hook or edits agent config | `.git`, `.eviq`, `.claude` and `.agents` are read-only for commands, through a private mount namespace or the Seatbelt profile. `git_write` lifts this for `.git` only and always asks. | `sandbox.rs` |
| A command exfiltrates data | Commands get no TCP network unless the call sets `network`, which you see and approve. Network approval is namespaced: allowing a command locally never allows its network form. | `sandbox.rs`, `policy.rs` |
| "Read-only" commands that are not | Commands run without asking only when every program and flag is known to read the workspace. `rg --pre`, `sort -o`, `git --output`, `$VAR`, and paths outside the workspace all ask. | `tools/readonly.rs` |
| The model reads secrets outside the project | `read`, `grep`, `find` and `outline` ask before leaving the workspace. Recognized credentials are masked in output. | `agent.rs`, `redact.rs` |
| A repository steers the model | Project skills and roles load only after `eviq trust add`, and they can never replace built-in or user roles. Writing agent config files asks. | `trust.rs`, `role.rs`, `skill.rs` |
| The model sees saved passwords | `/chrome` keeps logins in a file only you can read. `browser login` fills them into the page directly, asks every time, and passwords are masked in everything the model reads. | `browser.rs`, `policy.rs`, `redact.rs` |
| Another program drives Eviq's browser | Chrome is controlled through a pipe; no debugging port is opened. Its profile is separate from yours. | `browser.rs` |
| Fetch reaches local services | `fetch` refuses loopback, private, link-local and metadata addresses, and it never follows redirects. A redirect target must be fetched as a new explicit request. | `tools/web.rs` |
| Prompt injection in fetched or MCP content | That content is fenced as untrusted data. It cannot grant permissions; only you can. | `agent.rs` |
| Subagents escalate | Read-only subagents keep your mode. Writing subagents work in private workspace copies with a private HOME and run commands without asking only while the sandbox is on. | `subagent.rs` |
| Configuration hijacked by the workspace | The provider, keys, mode, allow-lists and hooks come only from your config directory and environment. A project's slash commands load only after `eviq trust add`. | `config.rs`, `hook.rs`, `template.rs` |
| A malicious skill installs a backdoor | Installed skills are statically scanned before copying for executable content, network destinations, credential access, persistence changes, download execution, obfuscation and escaping symlinks. High-risk results block installation unless explicitly overridden. The scan is evidence for review, not a guarantee. | `skill.rs` |
| Someone else's comment steers Eviq | Watch mode acts only on comments that appear while it watches. Comments already in a file, committed ones (from a pull or a checkout), ones Eviq wrote and ones restored by `/undo` never count. One Eviq watches a folder at a time. | `watch.rs`, `tui/mod.rs` |
| Changes you cannot undo | Snapshots of the whole tree are taken before each prompt and after each step. Restores refuse to overwrite untracked files. | `snapshot.rs` |

## Limits

- Commands can read any file your account can. Masking catches common credential shapes, not every
  secret.
- Package caches are writable, so a command could alter cached sources that a later unsandboxed
  build uses.
- On Linux, sandboxed commands require Landlock with filesystem truncation protection (Linux 6.2+) and private mount and network namespaces. Commands without a network grant also require Landlock TCP restrictions (Linux 6.7+); their network namespace does not isolate filesystem Unix sockets.
- Network-granted Linux sandbox commands, MCP servers and the built-in browser on x86-64 and ARM64 use a private loopback connection to Eviq's proxy. There is no external route in the namespace, and those processes cannot create host IPC sockets to request network access from another process. Programs that ignore the proxy cannot connect directly. Eviq refuses to launch them if it cannot establish the restrictions. Built-in web fetch and search use the same policy and audit log. This does not cover unrestricted commands, hooks, model providers, or other processes.
- The managed Linux browser uses Chrome Headless Shell. Full Chrome requires host-style filesystem IPC for its profile singleton, which Eviq's sandbox does not permit. DevTools uses a pipe, not a listening port. Chrome's own sandbox stays enabled; a private PID namespace and PID-only procfs let it set up nested user namespaces without exposing host processes or global kernel controls.
- The proxy reads `network/rules.json` from the Eviq data directory. The owner-only file can set `"offline": true` to deny new proxy connections, `"domains": {"example.com": "deny", "*.example.net": "allow"}` for exact and subdomain rules, and `"upstream": {"kind": "http", "address": "127.0.0.1:8080"}` (also supports `socks5` without authentication). Offline and deny rules apply before destination lookup. Private destinations require explicit allow; unavailable upstreams never trigger a direct connection. Rules apply to the requested destination, not the contents of encrypted tunnels. Existing tunnels may finish when a rule changes.
- Proxy attempts with a parsed destination are recorded in owner-only `network/connections.jsonl`. Records include connection metadata and, when available, a final verdict and byte totals. Abrupt termination can leave an attempt pending. Logs are local and retained until deleted; redaction is best effort, so avoid passing secrets in command lines.
- An application-wide offline guarantee is not available on Windows or macOS. On macOS, Seatbelt's Shell restrictions do not cover separate tool processes such as MCP servers.
- Windows has no filesystem sandbox yet. `full` mode turns off the sandbox and skips ordinary
  approvals. In interactive terminal and desktop sessions, recognized high-risk shell commands
  still require one-time confirmation. `eviq -p --mode full` runs unattended and automatically
  allows those commands; use it only in a disposable environment. The desktop bridge never enables
  unattended full mode. Command classification is not a sandbox.
- Shells, checkers, hooks, MCP servers and desktop/browser tools inherit only selected runtime and toolchain variables by default. Use `tool_env_allow = ["VARIABLE_NAME"]` in your user config to pass additional names; configured provider keys and recognized credentials remain blocked. MCP configuration can explicitly pass variables to its server. This is not isolation from credentials stored in files.
- Hooks and some built-in tools run as you, outside the sandbox. On non-Linux platforms, MCP servers
  also run outside the managed sandbox. Only configure hooks and MCP servers you trust.
- MCP tools default to execution-capable. For a server marked `trusted = true`, Eviq honors each tool's
  `readOnlyHint`. In user configuration, set `[mcp.SERVER.read_only]` entries to `true` or `false`
  using exact remote tool names to override the hints for that trusted server. These classifications
  control approvals; they do not constrain what the server can execute.
- Remote MCP uses the managed Linux broker and does not follow redirects. Legacy SSE POST endpoints
  must share the configured endpoint's origin. Explicitly configured remote endpoints can resolve to private
  addresses, but offline and deny rules still apply. Remote MCP fails closed on Windows and macOS.
- Watch mode requires explicit workspace trust. It takes a new `eviq!` comment in an uncommitted
  file as yours, so a program that writes one there can still steer Eviq. `/watch off` or
  `watch = false` turns it off.
- Fencing untrusted content lowers the risk of prompt injection but does not remove it.
- Computer use (`computer = true`) runs only on Linux in a Bubblewrap sandbox with its own Xvfb
  display, D-Bus session and network namespace. It does not mount the user's home or working
  directory. Each call requires approval; `/computer off` drops the terminal session. Only apps in
  the user's `[computer_apps]` may be launched. There is no fallback to the host desktop.
  Picture mode (`computer_picture = true`) saves isolated screenshots in private session logs and
  includes them in timeline exports. Review timeline exports before sharing; images are not redacted.
  Desktop Live mode is explicitly started per session. Preview frames stay in memory; your clicks
  and typing go only to its isolated Xvfb display. Pausing or taking over blocks new agent actions.
  Stop kills the display, and closing its panel or switching sessions stops it as well.
- Real app access is separate and off by default. On Linux, a native consent dialog grants one
  running process in one desktop chat. The always-on-top indicator has a Stop button; minimizing
  the window or leaving the chat revokes the grant. Each accessibility tree read or action still
  requires approval. Labels can contain private data, may appear in session logs, and are sent to
  the selected model. The tool does not capture the host screen or move the user's pointer.
  Windows UIA and macOS AX are unavailable.
- Eviq's browser runs outside the managed sandbox on macOS. Saved logins are stored unencrypted
  (mode 0600), like `~/.git-credentials`.
- Snapshots are not a backup. They skip `.git`, ignored files and files over 16 MiB.

`eviq doctor` shows which of these defenses are active on your machine.

## Local data retention

Session logs and snapshot objects are retained until removed. Session logs preserve the
conversation for exact replay, including any sensitive text you supply. Snapshots can keep
historical copies of files even after the originals are deleted. The local data is not encrypted.
New session directories and snapshot object directories are owner-only on Unix, as are newly
created logs and objects. Existing permissions are not rewritten.

On Windows, newly created private storage directories use a protected, inheritable
owner-only ACL on volumes that support persistent ACLs. Files created in pre-existing
directories inherit those directories' permissions; review those ACLs before reusing them.
Windows Job Objects contain Shell and task-runner process trees for termination, not filesystem
or network isolation. There is no Windows sandbox backend: Eviq refuses sandboxed Shell
commands and hooks instead of silently running them unconfined. Unconfined Shell commands
require an explicit sandbox opt-out and a Bash installation.

Keep credentials out of prompts and place secret files outside the workspace or exclude them
with `.eviqignore` or `.gitignore` before starting a session. Ignore rules do not purge earlier
copies. `eviq session rm ID` removes a session and collects snapshot objects that are no longer
referenced; objects shared by remaining sessions or the scan cache can remain. Use
`eviq session rm --all` to remove the workspace's stored sessions and snapshots; persistent tasks
are kept. These commands do not securely erase disk blocks, backups, or data already sent elsewhere.

## Supply chain

CI runs `cargo deny`, which checks RustSec advisories, yanked crates, unknown sources and licenses.
`Cargo.lock` is committed and the tests run with `--locked`.
