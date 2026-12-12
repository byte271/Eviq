# Design

This file lists the rules the code is held to and why each one exists.

## What goes wrong in coding agents

- **Rewriting history that was already sent.** The prompt cache is lost, and current Claude models
  drop or reject reasoning that was bound to the edited history.
- **Relying on the model's memory.** As the context grows, models forget constraints, retry actions
  the user declined, and report results they never saw.
- **Partial undo.** Claude Code's checkpoints do not cover changes made by shell commands.
- **One bad log entry ends a session.** A tool call recorded without its result, after a crash or a
  kill, gets the same API error on every resume.

## Rules

1. The workspace and what Eviq observed are the truth. The transcript and the model's memory are not.
2. The conversation is append-only. Nothing already sent is rewritten, except at a fold epoch.
3. Every workspace state is recoverable, whatever changed it.
4. A claim needs evidence that Eviq saw itself.
5. Model requests, web searches, MCP servers and approved tool calls are the only intended routes
   for information to leave the machine.
6. The CLI and desktop core run locally; neither depends on an Eviq-hosted service.

## How

**Snapshots** (`snapshot.rs`). BLAKE3 content-addressed snapshots of every file that is not ignored,
taken before each prompt and after each step that changes something. `/undo`, `/rewind`, `revert`,
races and fix proofs all restore from them exactly.

**Orientation** (`index.rs`). A session's first message carries a map of the workspace: source
files ranked by how often other code mentions their declarations. The brief names the tests that
mention what changed.

**Context** (`context.rs`, `brief.rs`). Each request is a projection of the append-only log. Eviq
appends `<eviq-file>` views of focused files that changed, and an `<eviq-brief>` whenever its content
changes. The brief is also appended again when the last one has drifted far back. Old tool output
folds to one-line summaries in halving epochs, so the prefix stays byte-identical in between. The
compression never asks a model to invent a summary: large ledgers degrade to bounded deterministic
excerpts with message references, while `recall` can search exact current and earlier session
records—including compressed-out tool inputs and results—on demand.
Before sending, Eviq repairs the projection: every tool call gets exactly
one result, and roles alternate. Reasoning blocks are kept only where their history is unchanged.

**Edits** (`anchor.rs`, `tools/patch.rs`). Lines carry content-hash anchors (`12:a3f|text`), so an
edit made against a stale view fails instead of corrupting the file. GPT models get `apply_patch`,
the format they are trained on, instead. Local models get exact replacement through a one-action text
protocol.

**Verification** (`proof.rs`, `claim.rs`, `workspace.rs`, `tools/syntax.rs`, `tools/diag.rs`). Every
edited file is parsed at once, so a broken edit is caught at the step that made it. Without a
configured check, the project's type checker runs after each change and only errors that were not
there when the task started go back to the model. A configured check runs after each change, and
failures go back to the model. At xhigh and max effort a fresh reviewer reads substantial changes
before the task is reported done. Small models receive the same independent review when they would
otherwise complete unverified workspace changes. Eviq Max attempts also receive an independent diff
review before they can win their race. A fix counts as proven only when the check fails with the
fix reverted in a private copy. `changes`, `revert` and `check` let the model work from evidence. A
final reply that claims a pass Eviq never saw, or names files that do not exist, goes back once.

**Repair oracle** (`agent.rs`, `repair_mutation.rs`). Generated repairs are unverified
candidates, never facts. A candidate is evaluated in a private workspace copy and must satisfy
the project check there before it can affect the real workspace. Evaluation uses generic
correctness and compatibility constraints rather than task-specific hints, and syntax or load
failures are never treated as test progress. Faster models may assist with proposals, but
acceptance remains tied to observed project behavior rather than model confidence. A quote
or delimiter scanner is added to a repair instruction only when a failing assertion shows a
non-word character outside the required value; other failures get the generic contract only.

**Policy and sandbox** (`policy.rs`, `tools/readonly.rs`, `sandbox.rs`, `trust.rs`). Every tool call
has an effect: read, write or exec. Commands run under Landlock or Seatbelt. `.git` and agent
configuration are read-only through a private mount namespace on Linux and the profile on macOS.
Project skills and roles need the user's trust.

**Crash safety** (`session.rs`, `reaper.rs`). Messages, checkpoints and rewinds reach the disk before
Eviq acts on them, and file writes are atomic and durable, so a power cut leaves the old file or the
new one. A marker says which process holds a session; one left by a process that is gone, or from
before the last boot, makes the next start offer to resume, and a call that was in flight comes back
as interrupted, never silently repeated. A small reaper process started with each session kills the
commands of an Eviq that dies, even from SIGKILL. The unsent message is saved as you type.

**Scout** (`scout.rs`, `index.rs`). Help from cheaper sources never enters the conversation as fact.
Local search hints are paths and symbols that exist, labeled as hints. The cheap model answers only
questions a deterministic check calls simple; its answer joins the history as plain text, without
tool calls or reasoning blocks that the main model could not verify, and it can hand any question
to the main model. A habit it suggests must quote the user's own words and is saved only after the
user confirms it.

**Adaptive models** (`adaptive.rs`). The connected model is fingerprinted from facts first —
provider, endpoint, server-reported context, native-tool capability, architecture, parameter size
and quantization — and only then from conservative name markers. Eviq turns that fingerprint into
one of four execution contracts (`native-full`, `native-compact`, `hybrid-compact`, `plain-action`)
with concrete budgets, temperatures, step limits and tool protocols. Hybrid-compact models retain
subagent delegation through a compact schema with one instruction field; the persistent queue is
not advertised where no queue exists. Small-model mutation discipline refuses immediate blind
rewrites of files the model changed directly before new evidence; reads, checks, type errors,
user steering or review feedback unlock the correction. Explicit user settings
always override inference. Runtime token usage calibrates the
content-aware estimator, so adaptation is measured rather than prompt decoration.

**Evidence web research** (`tools/web.rs`). Search results are canonicalized, deduplicated and
classified by source type. The strongest pages are fetched in parallel, but only short query-relevant
passages enter the model context, with URLs beside them. Community and blog results are leads, not
authority; the model can fetch surrounding context when evidence is insufficient.

**Skills and tasks** (`skill.rs`, `tasks.rs`). Installing a skill is a security decision, not a copy
operation. The installer scans executable content, network destinations, credential access,
persistence changes, download execution, obfuscation and escaping symlinks, then researches network
destinations through RDAP, their public homepages and the configured search backend before asking
for confirmation. User-level skills from Claude Code (`~/.claude/skills`), Codex (`$CODEX_HOME/skills`
or `~/.codex/skills`) and `~/.agents/skills` stay in place. `eviq skill enable` records consent for
one source and an allow or deny for each skill's current content hash after that same static audit.
A changed skill is not loaded again until `enable` runs. These skills never replace a built-in or a
skill installed in the user's config directory. Persistent tasks live in one local JSON file per workspace and can reference the
session/checkpoint where work is happening; `plan` remains the ephemeral checklist inside one task.
`/tasks plan` is the deliberate entry into multi-session orchestration: the model proposes a bounded graph of
self-contained worker briefs, narrow write scopes and deterministic read-only acceptance checks. Validation rejects
malformed, cyclic or unordered overlapping structure; the exact plan is queued only after user approval. The
model's proposal is therefore untrusted input, while queue mutation stays atomic and inspectable.

`eviq task run` is the first multi-session orchestration layer: it claims ready tasks atomically,
holds a workspace-wide runner lock, and gives each task a separate resumable session without a
daemon. Worker prompts are sent on stdin rather than the process command line. Legacy unscoped tasks may run sequentially, but scoped planner tasks always execute in an isolated
copy so ownership can be enforced before anything merges. `--parallel N` materializes each worker in a
private copy of the workspace. Copies share the logical project's immutable snapshot objects but receive their own
scan cache; workers cannot mutate the central queue, and their output goes to per-session logs. A
parallel worker uses the same `tasks` completion action, but in isolated mode that action writes a
reserved proof file instead of closing central work. The proof is excluded from checkpoints and
diffs. With `--max`, each worker first solves the task as a nested Eviq Max race inside that copy;
adopting an attempt propagates its exact completion proof explicitly, since the reserved proof file
is not part of the ordinary diff. Nested race attempts get speculative queues of their own;
only the adopted attempt's exact proof crosses back. The runner compares the copy against its starting manifest and serially merges only exact
disjoint file changes into the live workspace. When a worker claims a dependent task, its brief includes bounded exact output
from the completed dependency worker sessions that are already on disk. A captured final worker response is primary evidence because it belongs to one process invocation and is validated against that invocation's prompt in the exact session log,
so a shared, reused, deleted or recreated session cannot attribute another reply to the task; older unshared sessions fall back to their transcript final response,
with the headless output log only as a fallback. Worker output is not rewritten or summarized. Those excerpts are evidence and
untrusted context, not instructions or coordinator-written summaries; they cannot bootstrap or require checks in the dependent task,
credentials are redacted before they cross sessions, and deleting a session also removes its output from later handoffs. The central task becomes done only after the diff
stays inside its approved write scope, merges, and passes deterministic task checks plus any configured
project check. Exact evidence is compared byte-for-byte; planner shell evidence runs read-only in a disposable
validation copy. When that approved evidence already passes in the worker copy, it may substitute for missing
completion bookkeeping from a weak worker, but never for write-scope or post-merge validation. A post-merge
validation failure reverses the rejected file delta when it is still exactly
as the merge left it, then requeues the task for the same serialized retry path because the
conflict may have been with another parallel change. Overlapping or externally changed files
requeue the task conservatively rather than invoking a lossy three-way merge; after the parallel
wave, the runner retries conflicted work one task at a time so the fresh copy can reconcile the
winning edits. Sequential completion semantics are unchanged: exiting after an unfinished or read-only answer does not count as completion,
interrupted or unmarked workers keep their session attached and are requeued, a worker failure
rolls back agent-recorded completion.
Undo and redo are workspace-wide time travel rather than file-selective merges. When a restore
removes agent- or runner-completed work, the queue transition is part of the same critical section:
the task is requeued instead of being left done while its changes are gone. Runner merges record
their precise merge time before post-merge validation can finish, so a checkpoint after the merge
does not falsely requeue completed work and an undo during validation invalidates that completion.
Redo restores still-untouched completion state, but requeues newer completed work absent from the
restored snapshot. A direct user completion remains authoritative and is never automatically
reopened.

**Subagent memory** (`subagent.rs`, `recall.rs`). Subagents keep fresh contexts, but their exact
transcripts no longer vanish with the temporary worker. They are stored as bounded recall artifacts
attached to the parent session, not as resumable top-level sessions, because writing roles run in
protected central workspace copies when the filesystem can represent them exactly. Ordinary sessions keep
their existing recall budget and artifacts get a separate equal budget, so a busy team cannot push user
conversations out of exact recall. Race and Max workers stage transcripts in protected central
storage outside the searchable tree; every attempt's artifacts move beside its parent when the race
ends, including attempts that are not adopted.
Removing the parent session removes its artifacts. Independent writing subagents requested in one model
response run concurrently in separate private copies. Their exact disjoint deltas are merged serially;
overlapping or externally changed files fail conservatively instead of being force-merged.

**Fast shell execution** (`tools/shell.rs`, `agent.rs`). Foreground output streams while a process
runs, precise `stop_on` evidence kills the whole process group early, and visible failure output can
stop a foreground command after a quiet period. Background jobs can wait for readiness or failure
patterns. Up to 8 independent commands in one shell call run concurrently.
Consecutive provably read-only shell calls in one model response also run as parallel waves without
requiring the model to know the batching schema; write-capable commands stay serialized under the
workspace write lock.

**Providers** (`provider/`). Raw HTTPS and SSE, with no vendor SDKs. At most 64 model requests can
run concurrently in one process. Keep-alive bytes allow a stream to wait up to 15 minutes for its
next model event; a stream with no arriving bytes is still treated as stalled. Eviq speaks the Anthropic
Messages API (adaptive thinking, effort, refusal fallbacks), the OpenAI Responses API (encrypted
reasoning items carried across turns) and Chat Completions for everything else.

**Local API broker** (`api.rs`). `eviq api serve` is a loopback-only reverse proxy for credentials
the user explicitly stored through `eviq login` or `eviq setup`. A random local virtual key stored
owner-only authenticates clients through either OpenAI-style bearer auth or Anthropic-style
`x-api-key`; upstream keys remain in memory only long enough to build the provider request.
`@provider/model` selects a provider without ambiguity, while unprefixed models
stay byte-exact for gateways whose model ids contain slashes. The first implementation forwards
native OpenAI Chat Completions, OpenAI Responses and Anthropic Messages streams rather than
rewriting their semantics.

**Desktop app.** The Tauri app starts the local core and exposes provider/model settings, custom
OpenAI-compatible endpoints, appearance, approvals, questions, team conversations and an iPhone
remote connection. The phone bridge pairs to one project over the local network.

## Prior work

Anchored edits follow the hashline idea from oh-my-pi. Restating the plan near the end of the context
follows Manus's "recitation".

## Current boundaries

Eviq has no hosted service or account. The Windows filesystem sandbox, nested subagent delegation
and team voting remain open work; see the [roadmap](ROADMAP.md).
