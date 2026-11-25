# Security

Eviq runs a language model's tool calls on your machine. This document states what Eviq defends
against, how, and where the defenses end. If a claim here is wrong, that is a security bug.

## Reporting

Please report vulnerabilities privately through GitHub security advisories on this repository.
Do not open a public issue for an unfixed vulnerability.

## Threat model

Eviq treats three things as untrusted:

1. **The model.** It may be wrong, manipulated, or adversarial. Every action it takes goes through
   the permission policy, and every shell command through the OS sandbox.
2. **Content the model reads.** Web pages (`fetch`), MCP tool output, and files in the workspace
   may carry prompt injections.
3. **The workspace itself.** A cloned repository must not be able to change how Eviq behaves
   beyond adding project instructions (`EVIQ.md`, `AGENTS.md`, `CLAUDE.md`).

Eviq trusts you, your user account, your configuration directory, and the model endpoint you
configure (it receives your prompts and the files the model reads).

## Defenses

| Risk | Defense | Code |
|---|---|---|
| A command writes outside the project | Linux: Landlock (re-exec into a fresh process, writes allowed only to the workspace, temp and toolchain caches). macOS: Seatbelt profile with the same rules. | `src/sandbox.rs` |
| A command exfiltrates data | Sandboxed commands get no TCP network unless the call sets `network: true`, which is shown to you. | `src/sandbox.rs` |
| The model runs something destructive | Effects-based policy: `read`, `write`, `exec`. `guarded` asks before any command that is not provably read-only. "Always" approvals cover a command prefix, never an interpreter. | `src/policy.rs` |
| The model installs software | `pip install`, `npm i`, `cargo add`, `apt`, `brew`, `curl … \| sh` and similar ask in every mode except `full`. | `src/policy.rs` |
| Unexpected workspace changes | BLAKE3 snapshots capture tracked paths before prompts and after mutating steps, including changes made by shell commands. Restore checks needed objects and refuses collisions with untracked files. | `src/store.rs` |
| Credentials in model context | Eviq masks recognized credentials in tool output and fresh file context. Whole-file writes that would replace masked content are refused. Detection is best effort; do not include secrets in prompts, attachments, shell commands or the workspace. | `src/redact.rs` |
| Prompt injection through fetched or MCP content | That content is fenced as `<untrusted>` data with an instruction to ignore directions inside it; it cannot grant permissions, because approvals come only from you. | `src/agent.rs` |
| A repository redirects API traffic or loosens permissions | Provider, keys, mode and allow-lists are read only from your config directory and environment, never from the workspace. | `src/config.rs` |
| Stored API keys leak | `eviq setup` writes keys to `~/.config/eviq/keys.toml` with mode `0600`. | `src/setup.rs` |
| Imported sessions run old commands | Tool calls in sessions imported from other agents become plain transcript text; they are never executed. Imports are redacted and deduplicated by BLAKE3 hash. | `src/import.rs` |
| The model acts on your desktop | The `computer` tool exists only with `computer = true`. Every action asks in `ask` and `guarded` modes, is refused in `plan`, and runs without asking only in `auto` and `full`; "always" covers one action kind (`screenshot`, `click`, `type` …), not all of them. Subagents and race attempts are refused. | `src/tools/computer.rs` |
| Someone else drives your agent | `eviq serve` serves plain HTTP only on `127.0.0.1`. `--lan` accepts TLS 1.3 only, with a self-signed certificate the client pins by SHA-256 fingerprint from the pairing link, so a machine in the middle cannot read or replay traffic. Every request needs the 256-bit bearer token (compared in constant time). Token, certificate and key are mode `0600`; `--rotate` replaces all three. Approvals still come from the connected device. | `src/serve.rs` |
| Deleted data lingers | `eviq sessions rm` deletes the log and every snapshot object no other session uses. | `src/store.rs` |

## Limits

These are real gaps. They are listed so you can decide what to trust.

- **Reads are not sandboxed.** A command may read any file your user can, including `~/.ssh`.
  With the network blocked it cannot send them anywhere, but the model can still see what a
  command prints. Redaction catches common credential shapes, not every secret.
- **Landlock needs Linux 5.13+, and TCP blocking needs 6.7+.** On older kernels Eviq prints a
  warning and runs the command unsandboxed. UDP and Unix sockets are not covered by Landlock.
- **No sandbox on Windows** yet.
- **`full` mode disables the sandbox and every approval.** Use it only in a disposable machine or
  container.
- **Built-in tools run in the Eviq process,** not in the sandbox. They are confined by path checks
  and the permission policy instead.
- **Computer use acts outside the sandbox and the time machine.** Clicks and keystrokes reach your
  real apps and cannot be undone by `/undo`; screenshots show the model whatever is on screen. Use
  `guarded` mode and keep unrelated windows closed. Linux support is X11 only; the macOS backend
  has not been tested on a Mac yet.
- **The pairing link and the ring code are the key.** Anyone who sees either (or the token) can
  drive this workspace within your approval settings until you run `eviq serve --rotate`. Treat
  them like a password, and close the Pair iPhone sheet once the phone is paired. The iOS app
  reads camera frames on the device and discards them.
- **A browser on another machine cannot pin the certificate**; it shows a certificate warning
  for `--lan`. The pinning guarantee applies to clients that check the fingerprint.
- **MCP servers run with your full privileges.** Only configure servers you trust.
- **Prompt-injection fencing reduces risk; it does not eliminate it.** Keep `guarded` mode when the
  model reads content you do not control.
- **Snapshots are not a backup.** They skip Git metadata, ignored files and files larger than 16 MiB. They record regular files, basic Unix permission bits and symlink targets, not ACLs, ownership, hard-link relationships or extended attributes. Old snapshots without full mode information restore with owner-only permissions. Regular file contents are written by atomic rename; a multi-file restore is not a filesystem transaction. Do not run restores while other processes are modifying the workspace.

## Supply chain

CI runs `cargo deny` on every change: known vulnerabilities (RustSec), yanked crates, crates from
outside crates.io, and licenses incompatible with Apache-2.0 fail the build. `Cargo.lock` is
committed and tests run with `--locked`.
