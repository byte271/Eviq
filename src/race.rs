//! `/race N <prompt>`: N independent attempts at one prompt, each in a private copy of the
//! workspace, run concurrently and ranked by the project check. The user adopts one; its changes
//! land in the real workspace as a single rewindable step.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::agent::{Agent, Event, Host};
use crate::cancel::Cancel;
use crate::policy::{Mode, Policy};
use crate::message::Usage;
use crate::session::{Record, Session};
use crate::snapshot::{self, Change, Manifest, Store};
use crate::subagent::Confined;
use crate::tasks::FileLock;

/// A private workspace copy kept under central Eviq storage rather than shared temporary storage.
/// Sandboxed commands may write `/tmp`, so copies placed there can be mutated by sibling workers.
/// The copy's own root remains writable to its worker; its siblings under central storage are not.
pub(crate) struct ProtectedCopy {
    path: PathBuf,
    lock_path: PathBuf,
    _lock: FileLock,
}

impl ProtectedCopy {
    pub(crate) fn create(sessions: &Path, kind: &str) -> Result<Self> {
        let base = sessions.join(crate::snapshot::INTERNAL_WORKSPACES);
        fs::create_dir_all(&base)?;
        let pid = std::process::id();
        for sequence in 0..100 {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let key = format!("{kind}-{pid}-{nanos}-{sequence}");
            let lock_key = format!("workspace-{key}");
            let lock_path = sessions.join(crate::snapshot::INTERNAL_LOCKS).join(format!("{lock_key}.lock"));
            // Lock publication is serialized with cleanup: a concurrent startup cleaner must
            // never unlink the canonical path before this flock and leave the copy looking
            // crash-dead behind a replacement lock.
            let Ok(lock) = lock_staging(sessions, &lock_key) else { continue };
            let path = base.join(&key);
            if path.exists() {
                // Holding the lock proves no live worker owns this key; anything left here is
                // crash debris from an earlier process.
                let _ = fs::remove_dir_all(&path);
            }
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&path)
            };
            #[cfg(windows)]
            let created = crate::windows_fs::create_new_private_dir(&path);
            match created {
                // The copied project may be readable inside an owner-only source directory. The
                // copy root itself must not widen that exposure to other local users.
                Ok(()) => return Ok(Self { path, lock_path, _lock: lock }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).with_context(|| format!("creating {}", path.display())),
            }
        }
        bail!("could not create a unique protected workspace copy")
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ProtectedCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
        let _ = fs::remove_file(&self.lock_path);
    }
}

fn central_storage_supports_symlinks(sessions: &Path) -> bool {
    static PROBE_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let base = sessions.join(crate::snapshot::INTERNAL_WORKSPACES);
    if fs::create_dir_all(&base).is_err() {
        return false;
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let sequence = PROBE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe = base.join(format!(".symlink-probe-{}-{nanos}-{sequence}", std::process::id()));
    let target = base.join("probe-target");
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(&target, &probe).is_ok();
    #[cfg(not(unix))]
    let created = std::os::windows::fs::symlink_file(&target, &probe).is_ok();
    let _ = fs::remove_file(&probe);
    created
}

/// A workspace copy whose preferred location is protected central storage, with temporary storage
/// only for ephemeral agents that have no central session directory.
pub(crate) enum WorkspaceCopy {
    Protected(ProtectedCopy),
    Temporary(tempfile::TempDir),
}

impl WorkspaceCopy {
    pub(crate) fn create(sessions: Option<&Path>, kind: &str, temp_prefix: &str) -> Result<Self> {
        let protected = sessions.filter(|sessions| central_storage_supports_symlinks(sessions));
        Ok(match protected {
            Some(sessions) => Self::Protected(ProtectedCopy::create(sessions, kind)?),
            // A filesystem without symlinks (notably exFAT) cannot represent every workspace
            // exactly. Fall back to the pre-isolation temporary copy rather than breaking proof,
            // repair verification, race, or team execution there.
            None => Self::Temporary(tempfile::Builder::new().prefix(temp_prefix).tempdir()?),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Protected(copy) => copy.path(),
            Self::Temporary(dir) => dir.path(),
        }
    }
}

pub struct Attempt {
    pub n: usize,
    session: String,
    root: PathBuf,
    completed: bool,
    source: Store,
    before: Manifest,
    after: Manifest,
    pub changes: Vec<Change>,
    pub added: usize,
    pub removed: usize,
    pub checked: bool,
    pub report: String,
    pub error: Option<String>,
    pub usage: Usage,
    /// The logical delta itself is unsafe to adopt. Objective acceptance can rescue weak-model
    /// execution/reporting failures, but it can never make an unsafe manifest safe.
    adoption_unsafe: bool,
    staging: Option<PathBuf>,
    _artifact_lock: Option<FileLock>,
    _dir: WorkspaceCopy,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        // Rejected or never-adopted attempts must not leave worker evidence where exact recall can
        // find it. Pending staging is outside the searchable parent artifact tree; removing it here
        // is cleanup, not history rewriting.
        if let Some(staging) = &self.staging {
            let _ = fs::remove_dir_all(staging);
        }
    }
}

fn propagate_parallel_completion(attempt_root: &Path, dest: &Store, expected: usize) -> Result<()> {
    let proof = attempt_root.join(crate::snapshot::COMPLETION_MARKER);
    if fs::read_to_string(proof).is_ok_and(|proof| proof.trim() == "done") {
        crate::tasks::record_parallel_completion_for(dest.root(), Some(expected), expected)?;
    }
    Ok(())
}

/// Chooses the best attempt that objective acceptance evidence proves correct. Completion proof
/// still improves rank, but deterministic approval is stronger than small-model bookkeeping and
/// review/reporting failures. Only an unsafe adoption delta is unconditionally disqualifying.
pub(crate) fn best_verified<'a>(
    attempts: &'a [Attempt],
    mut validate: impl FnMut(&'a Attempt) -> Result<Option<String>>,
) -> Result<Option<&'a Attempt>> {
    let mut passing = Vec::new();
    for attempt in attempts {
        if attempt.adoption_unsafe {
            continue;
        }
        if validate(attempt)?.is_none() {
            passing.push(attempt);
        }
    }
    Ok(passing.into_iter().min_by_key(|attempt| attempt.rank()))
}

/// Chooses the best adoptable attempt. Persistent parallel workers require exact completion proof,
/// even when the correct task outcome is proof-only; ordinary races still require a workspace change.
pub(crate) fn best_for_adoption(attempts: &[Attempt], require_completion: bool) -> Option<&Attempt> {
    attempts
        .iter()
        .filter(|a| a.error.is_none() && if require_completion { a.completed } else { !a.changes.is_empty() })
        .min_by_key(|a| a.rank())
}

impl Attempt {
    pub(crate) fn store(&self) -> &Store {
        &self.source
    }

    /// Completed attempts first, then real changes, then the smallest diff.
    pub(crate) fn rank(&self) -> (bool, bool, bool, usize) {
        // Exact task completion is more important than diff size. In ordinary races no completion
        // proof exists, so this extra key does not change their ordering.
        (self.error.is_some(), !self.completed, self.changes.is_empty(), self.added + self.removed)
    }

    pub fn versions(&self, path: &str) -> Result<(Vec<u8>, Vec<u8>)> {
        let read = |m: &Manifest| m.get(path).map(|e| self.source.get(e.hash)).transpose().map(Option::unwrap_or_default);
        Ok((read(&self.before)?, read(&self.after)?))
    }

    pub fn apply(&self, dest: &Store) -> Result<()> {
        self.apply_inner(dest, false)
    }

    /// Adopts work whose objective acceptance evidence was checked by the caller. Process/report
    /// errors may be weak-model bookkeeping failures; an unsafe adoption delta still cannot apply.
    pub(crate) fn apply_verified(&self, dest: &Store) -> Result<()> {
        self.apply_inner(dest, true)
    }

    fn apply_inner(&self, dest: &Store, verified: bool) -> Result<()> {
        if self.adoption_unsafe {
            bail!("Cannot adopt an unsafe attempt: {}", self.error.as_deref().unwrap_or("unsafe workspace delta"));
        }
        if !verified && let Some(e) = &self.error {
            bail!("Cannot adopt an incomplete attempt: {e}");
        }
        // Ignore-rule changes are not deletions. A newly ignored file that still exists unchanged
        // in the winning attempt must remain in the destination workspace instead of disappearing
        // merely because the attempt's post-change snapshot no longer tracks it.
        let after = crate::snapshot::manifest_preserving_untouched_ignored(self.source.root(), &self.before, &self.after)?;
        if let Err(error) = dest.merge(&self.source, &self.before, &after) {
            if format!("{error:#}").contains("changed in the workspace") {
                return Err(anyhow!(
                    "The original workspace at {} was modified while race attempts ran: {error:#}",
                    dest.root().display()
                ));
            }
            return Err(error);
        }
        // A nested Eviq Max attempt inside a parallel persistent worker writes completion proof
        // in its own private copy. Snapshot manifests deliberately hide that reserved file, so
        // adoption propagates the exact proof explicitly; without it the outer worker would look
        // unfinished even though the winning attempt completed the task contract.
        if let Some(expected) = std::env::var("EVIQ_PARALLEL_TASK").ok().and_then(|value| value.parse::<usize>().ok()) {
            propagate_parallel_completion(&self.root, dest, expected)?;
        }
        Ok(())
    }

    /// Moves this attempt's durable subagent artifacts beside the session that adopted it. They
    /// are staged in protected central storage, never in the command-writable temporary workspace.
    pub(crate) fn preserve_artifacts(&self, parent: &Session) -> Result<bool> {
        let Some(staging) = &self.staging else { return Ok(false) };
        let source = staging.join("artifacts");
        if !source.is_dir() {
            return Ok(false);
        }
        let Some(parent_sessions) = &parent.dir else { return Ok(false) };
        let dest_base = parent_sessions.join("subagents").join(&parent.id);
        fs::create_dir_all(&dest_base)?;
        let artifact_root = dest_base.parent().unwrap_or(parent_sessions);
        crate::snapshot::sync_dir(parent_sessions);
        crate::snapshot::sync_dir(artifact_root);
        let dest = dest_base.join(format!("attempt-{}-{}", self.n, self.session));
        if dest.exists() {
            bail!("subagent artifact destination already exists: {}", dest.display());
        }
        fs::rename(&source, &dest)?;
        crate::snapshot::sync_dir(&dest_base);
        if let Some(parent) = source.parent() {
            crate::snapshot::sync_dir(parent);
        }
        Ok(true)
    }
}

pub(crate) fn record_attempt_usage(parent: &mut Agent, attempts: &[Attempt]) -> Result<()> {
    for attempt in attempts {
        parent.session.record(Record::Delegated { u: attempt.usage })?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Started(usize),
    Finished { n: usize, summary: String },
}

pub(crate) fn preserve_nonadopted_artifacts(
    attempts: &[Attempt],
    adopted: Option<usize>,
    parent: &Session,
    host: &mut dyn Host,
) {
    for attempt in attempts.iter().filter(|attempt| Some(attempt.n) != adopted) {
        if let Err(error) = attempt.preserve_artifacts(parent) {
            host.event(Event::Notice {
                text: format!("Could not preserve artifacts for race attempt {}: {error:#}", attempt.n),
            });
        }
    }
}

fn staging_lock(sessions: &Path, key: &str) -> PathBuf {
    sessions.join(crate::snapshot::INTERNAL_LOCKS).join(format!("{key}.lock"))
}

fn publish_lock(sessions: &Path) -> PathBuf {
    sessions.join(crate::snapshot::INTERNAL_LOCKS).join(".publish.lock")
}

/// Locks a staging key before its canonical lock path becomes visible. Hard-link publication is
/// safe even with cleaners that predate the publish mutex. Filesystems without hard links use that
/// mutex instead: they cannot safely interoperate with those older cleaners, but they already
/// could not publish artifact locks at all.
fn lock_staging(sessions: &Path, key: &str) -> Result<FileLock> {
    let lock = staging_lock(sessions, key);
    let tmp = lock.with_file_name(format!(".{}.{}.tmp", lock.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let guard = FileLock::try_acquire(&tmp, "preparing race artifacts")?;
    match fs::hard_link(&tmp, &lock) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp);
            Ok(guard)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp);
            Err(e).with_context(|| format!("publishing {}", lock.display()))
        }
        Err(_) => {
            let _ = fs::remove_file(&tmp);
            drop(guard);
            let _publish = FileLock::acquire(&publish_lock(sessions), "publishing race artifact locks")?;
            FileLock::try_acquire(&lock, "preparing race artifacts")
        }
    }
}

/// Acquires a dead lock for cleanup. The publish critical section ends as soon as the individual
/// lock is held; deleting a large workspace copy does not block concurrent creators.
fn clean_lock(sessions: &Path, lock: &Path, activity: &str) -> Result<FileLock> {
    let _publish = FileLock::try_acquire(&publish_lock(sessions), activity)?;
    FileLock::try_acquire(lock, activity)
}

/// Removes interrupted race staging. A live attempt holds its lock, so concurrent Eviq processes
/// are left alone; after a terminal closes or a process crashes, the kernel releases the lock and
/// the next Eviq command can reclaim the temporary transcripts.
pub(crate) fn clean_staging(sessions: &Path) {
    if !cfg!(unix) {
        return;
    }
    let pending = sessions.join("pending-subagents");
    for entry in fs::read_dir(&pending).into_iter().flatten().flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let key = entry.file_name().to_string_lossy().into_owned();
        let lock = staging_lock(sessions, &key);
        if let Ok(_guard) = clean_lock(sessions, &lock, "cleaning interrupted race artifacts") {
            let _ = fs::remove_dir_all(&path);
            let _ = fs::remove_file(&lock);
        }
    }
    for entry in fs::read_dir(sessions.join(crate::snapshot::INTERNAL_LOCKS)).into_iter().flatten().flatten() {
        let lock = entry.path();
        if lock.file_name().is_some_and(|n| n == ".publish.lock") {
            continue;
        }
        let Some(key) = lock.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        if pending.join(&key).exists() {
            continue;
        }
        if let Ok(_guard) = clean_lock(sessions, &lock, "cleaning interrupted race artifact locks") {
            let _ = fs::remove_file(&lock);
        }
    }
    clean_workspaces(sessions);
}

/// Removes crashed protected workspace copies. Live copies hold their workspace lock, so a
/// concurrent Eviq process is left alone even though every copy sits under one parent.
fn clean_workspaces(sessions: &Path) {
    if !cfg!(unix) {
        return;
    }
    for entry in fs::read_dir(sessions.join(crate::snapshot::INTERNAL_WORKSPACES)).into_iter().flatten().flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let key = entry.file_name().to_string_lossy().into_owned();
        let lock = sessions.join(crate::snapshot::INTERNAL_LOCKS).join(format!("workspace-{key}.lock"));
        if let Ok(_guard) = clean_lock(sessions, &lock, "cleaning interrupted workspace copies") {
            let _ = fs::remove_dir_all(&path);
            let _ = fs::remove_file(&lock);
        }
    }
}

/// What each Eviq Max attempt is told on top of the user's request.
fn brief(k: usize, n: usize, prompt: &str) -> String {
    let angle = if k == 1 {
        "Take the most direct sound approach."
    } else {
        "The other attempts take the most direct approach, so where a genuinely different sound approach exists, take it."
    };
    format!(
        "[Eviq Max: attempt {k} of {n}, running in parallel in a private copy of the workspace. Quality matters more than cost, but spend effort where it changes the outcome. Reproduce the problem first, make the change, and verify it with the project's tests. Use subagents only for genuinely independent parts or long investigations; for a small or single-file fix, work directly. An independent review runs automatically after you finish; do not start your own. {angle}]\n\n{prompt}"
    )
}

type DiffSummary = (String, usize, usize);

fn reviewed_state(store: &Store, start: snapshot::Digest, limit: usize) -> Result<(Option<DiffSummary>, Manifest)> {
    let before = store.manifest(start)?;
    let (_, raw_now) = store.snapshot()?;
    // Review the same logical delta adoption will merge. In particular, a permission change made
    // before a new ignore rule must be visible rather than looking like a plain deletion.
    let now = crate::snapshot::manifest_preserving_untouched_ignored(store.root(), &before, &raw_now)?;
    let diff = crate::diff::since_manifests(store, &before, &now, limit);
    Ok((diff, now))
}

/// Eviq Max does not trust the implementer's own final message: a fresh review subagent checks the
/// actual diff, and requested changes go back to the implementer. This is deliberately token-heavy;
/// correctness matters more than cost in this mode.
async fn review_max_work(agent: &mut Agent, prompt: &str, start: crate::snapshot::Digest) -> Result<Option<Manifest>> {
    for round in 1..=3 {
        let Some(store) = agent.store.as_ref() else { return Ok(None) };
        let (reviewed, _) = reviewed_state(store, start, 24_000)?;
        let completion_claimed =
            fs::read_to_string(store.root().join(crate::snapshot::COMPLETION_MARKER)).is_ok_and(|proof| proof.trim() == "done");
        if reviewed.is_none() && !completion_claimed {
            return Ok(None);
        }
        let (diff, files, lines) = reviewed.unwrap_or_else(|| (String::new(), 0, 0));
        let report = crate::redact::redact(&agent.session.messages.last().map(|m| m.text()).unwrap_or_default());
        let request = crate::redact::redact(prompt);
        let diff = crate::redact::redact(&diff);
        let evidence = if files == 0 {
            "The workspace diff is empty. The implementer claims the requested state already existed or that only verification was required.              Inspect the current workspace and decide whether completion without changes is justified."
                .to_string()
        } else {
            format!(
                "The diff ({files} files, {lines} changed lines):\n```diff\n{diff}```\n\
                 The diff above is the complete change, so you do not need git to see it."
            )
        };
        let review_prompt = format!(
            "Review this Eviq Max change before it can win a race. The request was:\n{request}\n\n\
             The implementer's latest report was:\n{report}\n\n{evidence}\n\
             Check that it does what was asked, compiles in context, handles edge cases, and breaks nothing that calls it. \
             Read the surrounding code to verify each finding. Run the project's tests or check with `shell` before your verdict \
             and quote its summary line. An approval without a run is invalid unless nothing in the project can be run; then say so."
        );
        let snap = |a: &Agent| a.store.as_ref().map(|s| s.snapshot()).transpose();
        let before_review = snap(agent)?;
        let mut review = agent.review("max-review", review_prompt.clone()).await;
        agent.record_pending_delegated()?;
        if review.error {
            review = agent.review("max-review", review_prompt).await;
            agent.record_pending_delegated()?;
        }
        let after_review = snap(agent)?;
        let changed_during_review = before_review.as_ref().map(|(d, _)| d) != after_review.as_ref().map(|(d, _)| d);
        if review.error {
            bail!("Eviq Max review failed: {}", crate::tools::clip(&review.content, 240));
        }
        let verdict = review.content.trim().lines().next_back().unwrap_or("").trim();
        if verdict == "VERDICT: approve" && !changed_during_review {
            return Ok(after_review.map(|(_, m)| m));
        }
        if verdict != "VERDICT: approve" && verdict != "VERDICT: changes needed" {
            bail!("Eviq Max review did not end with a verdict");
        }
        if round == 3 {
            bail!("Eviq Max review still requests changes after two repair rounds");
        }
        if changed_during_review {
            let verify = format!(
                "[Eviq Max] The workspace changed while the independent reviewer ran, usually because a user's hook rewrote files. \
                 Treat the current workspace as the change under review: verify it with the required project check and fix any breakage. \
                 Do not undo hook formatting or other user-hook changes unless they are wrong. The review also said:\n\n{}",
                review.content
            );
            agent.prompt_continuation(&verify, &mut Confined).await?;
            continue;
        }
        let repair = format!(
            "[Eviq Max] Independent review round {round} requests changes. Fix each real problem in this private workspace and verify again. \
             If a finding is genuinely wrong, correct the implementation only where needed and explain why in your final report.\n\n{}",
            review.content
        );
        agent.prompt_continuation(&repair, &mut Confined).await?;
    }
    Ok(None)
}

/// Runs `n` attempts concurrently and returns them best first. `done` is told about each as it finishes.
/// `max` turns each attempt into a full team (Eviq Max): subagents start without asking and the step
/// budget doubles.
pub async fn run(
    main: &Agent,
    n: usize,
    prompt: &str,
    max: bool,
    cancel: &Cancel,
    done: &(dyn Fn(&Attempt) + Sync),
) -> Result<Vec<Attempt>> {
    let no_progress = |_| {};
    run_with_progress(main, n, prompt, max, cancel, done, &no_progress).await
}

pub(crate) async fn run_with_progress(
    main: &Agent,
    n: usize,
    prompt: &str,
    max: bool,
    cancel: &Cancel,
    done: &(dyn Fn(&Attempt) + Sync),
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Vec<Attempt>> {
    if main.policy.mode == Mode::Plan {
        bail!("Race attempts cannot run in read-only plan mode.");
    }
    let attempts = (1..=n).map(|k| {
        async move {
            progress(Progress::Started(k));
            let task = if max { brief(k, n, prompt) } else { prompt.to_string() };
            let a = attempt(main, k, &task, max, cancel, prompt).await;
            match &a {
                Ok(a) => {
                    done(a);
                    let summary = if let Some(error) = &a.error {
                        format!("failed: {}", crate::redact::redact(error))
                    } else {
                        let check = if a.checked { "check passed" } else { "not verified" };
                        format!("{check}; {} files +{} -{}", a.changes.len(), a.added, a.removed)
                    };
                    progress(Progress::Finished { n: k, summary });
                }
                Err(error) => {
                    progress(Progress::Finished { n: k, summary: format!("failed: {}", crate::redact::redact(&format!("{error:#}"))) });
                }
            }
            (k, a)
        }
    });
    let out = collect_attempts(futures_util::future::join_all(attempts).await)?;
    Ok(out)
}

pub(crate) fn rebase_paths(text: &str, from: &Path, to: &Path) -> String {
    let from = from.display().to_string();
    if from.is_empty() {
        return text.to_string();
    }
    let to = to.display().to_string();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(&from) {
        let end = start + from.len();
        let boundary = match rest[end..].chars().next() {
            None => true,
            Some(c) => {
                c.is_whitespace() || matches!(c, '/' | '\\' | '\'' | '"' | ';' | ':' | ')' | ']' | '}' | '>')
            }
        };
        if boundary {
            out.push_str(&rest[..start]);
            out.push_str(&to);
        } else {
            out.push_str(&rest[..end]);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn collect_attempts(results: Vec<(usize, Result<Attempt>)>) -> Result<Vec<Attempt>> {
    let mut out = Vec::new();
    let mut failures = Vec::new();
    let mut first_error = None;
    for (n, result) in results {
        match result {
            Ok(attempt) => out.push(attempt),
            Err(error) => {
                failures.push(format!("attempt {n}: {error:#}"));
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if out.is_empty() {
        return match first_error {
            Some(error) => Err(error),
            None => Ok(out),
        };
    }
    out.sort_by_key(Attempt::rank);
    if !failures.is_empty() {
        let summary = format!("[Eviq] Race attempt failures: {}.", failures.join("; "));
        let best = &mut out[0];
        best.report = if best.report.is_empty() { summary } else { format!("{summary}\n\n{}", best.report) };
    }
    Ok(out)
}

async fn attempt(main: &Agent, n: usize, task: &str, max: bool, cancel: &Cancel, request: &str) -> Result<Attempt> {
    let dir = WorkspaceCopy::create(main.session.dir.as_deref(), "race", "eviq-race-")?;
    let ws = dir.path().join("ws");
    fs::create_dir(&ws)?;
    copy_tree(main.root(), &ws).await?;
    let store = Store::open(&ws, &dir.path().join("data"))?;
    let (start, before) = store.snapshot()?;
    let mut settings = main.settings.clone();
    if max {
        settings.ask_subagents = false;
        settings.max_steps = settings.max_steps.saturating_mul(2);
    }
    settings.system = rebase_paths(&settings.system, main.root(), &ws);
    settings.system.push_str(&format!(
        "\n\nYou are working in a private copy of the project at {}. Paths under {} refer to this copy; use {} in shell commands and never write to {} directly.",
        ws.display(),
        main.root().display(),
        ws.display(),
        main.root().display()
    ));
    let task = rebase_paths(task, main.root(), &ws);
    let request = rebase_paths(request, main.root(), &ws);
    static STAGING_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = STAGING_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let staging = main.session.dir.as_ref().map(|sessions| {
        sessions.join("pending-subagents").join(format!("{}-{n}-{}-{nanos}-{sequence}", main.session.id, std::process::id()))
    });
    let artifact_lock = match (&staging, &main.session.dir) {
        (Some(dir), Some(sessions)) => {
            let key = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            Some(lock_staging(sessions, &key)?)
        }
        _ => None,
    };
    if let Some(dir) = &staging {
        fs::create_dir_all(dir)?;
    }
    let artifact_base = staging.as_ref().map(|dir| dir.join("artifacts"));
    let session_dir = artifact_base.as_ref().map(|base| base.join("lead")).unwrap_or_else(|| dir.path().join("sessions"));
    let session = Session::create(&session_dir, &ws)?;
    let mut agent =
        Agent::new(main.provider.clone(), store, session, Policy::new(crate::subagent::worker_mode(main.policy.mode, true), []), settings);
    agent.ctx.alias_root = Some(main.root().to_path_buf());
    agent.completion_proof = false;
    agent.artifact_base = artifact_base;
    // Speculative attempts must not mutate the user's central task queue. Give the task tool an
    // isolated project of its own; in a nested parallel worker the exact completion action is
    // intercepted before that queue and writes proof in this private attempt copy.
    agent.ctx.project = Some(dir.path().join("project"));
    agent.tools = main.tools.for_worker(true);
    agent.roles = attempt_roles(&main.roles, max);
    let mine = agent.arm();
    let (parent, child) = (cancel.clone(), mine.clone());
    let relay = tokio::spawn(async move {
        parent.fired().await;
        child.fire();
    });
    let first = agent.prompt(&task, &mut Confined).await;
    let result = match first {
        Ok(()) if max => review_max_work(&mut agent, &request, start).await,
        Ok(()) => Ok(None),
        Err(e) => Err(e),
    };
    relay.abort();
    let usage = agent.session.total_usage();
    let report = agent.session.messages.last().map(|m| m.text()).unwrap_or_default().trim().to_string();
    let source = agent.store.take().unwrap();
    let (after, snapshot_error) = match result.as_ref() {
        Ok(Some(approved)) => (approved.clone(), None),
        _ => match source.snapshot() {
            Ok((_, after)) => (after, None),
            Err(error) => (before.clone(), Some(error)),
        },
    };
    // Reject attempts whose logical adoption delta is unsafe before ranking. Otherwise a winner
    // can fail only during final adoption and hide a different valid attempt.
    let adoption_error = crate::snapshot::manifest_preserving_untouched_ignored(source.root(), &before, &after).err();
    let adoption_unsafe = adoption_error.is_some();
    let session_id = agent.session.id.clone();
    let parallel_task = std::env::var("EVIQ_PARALLEL_TASK").ok().and_then(|value| value.parse::<usize>().ok()).is_some();
    let completed =
        parallel_task && fs::read_to_string(ws.join(crate::snapshot::COMPLETION_MARKER)).is_ok_and(|proof| proof.trim() == "done");
    let checked = result.is_ok() && main.settings.check.is_some();
    let mut a = Attempt {
        n,
        session: session_id,
        root: ws.clone(),
        completed,
        changes: snapshot::changes(&before, &after),
        source,
        before,
        after,
        added: 0,
        removed: 0,
        checked,
        report,
        error: result.err().or(snapshot_error).or(adoption_error).map(|e| format!("{e:#}")),
        usage,
        adoption_unsafe,
        staging,
        _artifact_lock: artifact_lock,
        _dir: dir,
    };
    for c in &a.changes {
        let (old, new) = match a.versions(&c.path) {
            Ok(versions) => versions,
            Err(error) => {
                a.error.get_or_insert_with(|| format!("{error:#}"));
                break;
            }
        };
        if let (Ok(old), Ok(new)) = (std::str::from_utf8(&old), std::str::from_utf8(&new)) {
            let (add, remove) = crate::tools::line_delta(old, new);
            a.added += add;
            a.removed += remove;
        }
    }
    Ok(a)
}

fn attempt_roles(roles: &[crate::role::Role], max: bool) -> Vec<crate::role::Role> {
    roles.iter().filter(|role| !max || role.name != "review").cloned().collect()
}

/// Copies files selected by the same ignore-aware walker as the file index: build artifacts,
/// dependency trees and `.git` never become part of a checkpoint, race or proof copy.
/// Dependency directories are linked for a confined worker, so checks can read installed packages
/// without letting commands write through into the real workspace. Unconfined workers get physical
/// copies instead.
const SHARED_DEPENDENCIES: [&str; 3] = ["node_modules", ".venv", "venv"];

#[cfg(target_os = "linux")]
fn clone_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let source = fs::File::open(from)?;
    let dest = fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    // FICLONE shares extents copy-on-write. Later writes to either file split the pages, so the
    // workspace copy is independent even though large unchanged files cost no duplicate disk blocks.
    let ok = unsafe { libc::ioctl(dest.as_raw_fd(), libc::FICLONE, source.as_raw_fd()) } == 0;
    if !ok {
        let e = std::io::Error::last_os_error();
        drop(dest);
        let _ = fs::remove_file(to);
        return Err(e);
    }
    dest.set_permissions(from.metadata()?.permissions())?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn clone_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let source = CString::new(from.as_os_str().as_bytes()).map_err(|_| std::io::Error::other("path contains NUL"))?;
    let dest = CString::new(to.as_os_str().as_bytes()).map_err(|_| std::io::Error::other("path contains NUL"))?;
    // APFS clonefile is copy-on-write and includes the file's metadata.
    if unsafe { libc::clonefile(source.as_ptr(), dest.as_ptr(), 0) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Copies one regular file, using a copy-on-write clone where the filesystem supports it. The
/// fallback is an ordinary independent copy, so behavior does not depend on filesystem support.
pub(crate) fn copy_file(from: &Path, to: &Path) -> Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if clone_file(from, to).is_ok() {
        return Ok(());
    }
    fs::copy(from, to)?;
    Ok(())
}

fn copy_plain(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_symlink() {
            let target = fs::read_link(&src)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &dst)?;
            #[cfg(not(unix))]
            std::os::windows::fs::symlink_file(target, &dst)?;
        } else if src.is_dir() {
            copy_plain(&src, &dst)?;
        } else {
            copy_file(&src, &dst)?;
        }
    }
    Ok(())
}

/// Logical workspace directories, including empty ones. File-only snapshots cannot represent
/// them, but an isolated worker still has to see the same directory shape as the real workspace.
fn workspace_directories(root: &Path) -> Result<std::collections::BTreeSet<PathBuf>> {
    let mut out = std::collections::BTreeSet::new();
    let filter_root = root.to_path_buf();
    for entry in ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .add_custom_ignore_filename(".eviqignore")
        .filter_entry(move |e| e.file_name() != ".git" && !crate::snapshot::generated_artifact_in(&filter_root, e.path()))
        .build()
    {
        let entry = entry?;
        if entry.path() == root {
            continue;
        }
        if entry.file_type().is_some_and(|kind| kind.is_dir() && !kind.is_symlink()) {
            out.insert(entry.path().strip_prefix(root)?.to_owned());
        }
    }
    Ok(out)
}

/// Copy a workspace, either linking dependency directories (safe for a confined worker) or
/// duplicating them (necessary for an unconfined one).
pub fn copy_tree_blocking_for_worker(from: &Path, to: &Path, confined: bool) -> Result<()> {
    fs::create_dir_all(to)?;
    for rel in workspace_directories(from)? {
        fs::create_dir_all(to.join(rel))?;
    }
    for d in SHARED_DEPENDENCIES {
        let src = from.join(d);
        let dst = to.join(d);
        if src.is_symlink() {
            // An outer confined copy already represents dependencies as a symlink. Preserve that
            // link for another confined copy, or dereference it when this copy must be physically
            // independent. Dependency directories are excluded from snapshot walks, so treating
            // them like ordinary project symlinks here would silently drop the installed tree.
            let target = fs::read_link(&src)?;
            if confined || !src.is_dir() {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&target, &dst)?;
                #[cfg(not(unix))]
                if src.is_dir() {
                    std::os::windows::fs::symlink_dir(&target, &dst)?;
                } else {
                    std::os::windows::fs::symlink_file(&target, &dst)?;
                }
            } else {
                copy_plain(&src, &dst)?;
            }
        } else if src.is_dir() {
            if confined {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&src, &dst)?;
                #[cfg(not(unix))]
                std::os::windows::fs::symlink_dir(&src, &dst)?;
            } else {
                copy_plain(&src, &dst)?;
            }
        }
    }
    for rel in crate::snapshot::walk(from, from)? {
        let src = from.join(&rel);
        let dst = to.join(&rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        if src.is_symlink() {
            let target = std::fs::read_link(&src)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &dst)?;
            #[cfg(not(unix))]
            std::os::windows::fs::symlink_file(target, &dst)?;
        } else {
            copy_file(&src, &dst)?;
        }
    }
    Ok(())
}

pub fn copy_tree_blocking(from: &Path, to: &Path) -> Result<()> {
    copy_tree_blocking_for_worker(from, to, crate::sandbox::active())
}

pub async fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let (from, to) = (from.to_path_buf(), to.to_path_buf());
    tokio::task::spawn_blocking(move || copy_tree_blocking(&from, &to)).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Block, Stop, Usage};

    fn synthetic_attempt(n: usize) -> Attempt {
        let copy = tempfile::tempdir().unwrap();
        let ws = copy.path().join("ws");
        fs::create_dir(&ws).unwrap();
        let source = Store::open(&ws, &copy.path().join("data")).unwrap();
        Attempt {
            n,
            session: format!("synthetic-{n}"),
            root: ws,
            completed: false,
            source,
            before: Default::default(),
            after: Default::default(),
            changes: Vec::new(),
            added: 0,
            removed: 0,
            checked: false,
            report: String::new(),
            error: None,
            usage: Usage::default(),
            adoption_unsafe: false,
            staging: None,
            _artifact_lock: None,
            _dir: WorkspaceCopy::Temporary(copy),
        }
    }

    #[test]
    fn one_setup_failure_keeps_successful_attempt_and_reports_the_error() {
        let attempts = collect_attempts(vec![(1, Ok(synthetic_attempt(1))), (2, Err(anyhow::anyhow!("workspace setup failed")))]).unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].n, 1);
        assert!(attempts[0].report.contains("attempt 2: workspace setup failed"), "{}", attempts[0].report);
    }

    #[test]
    fn when_every_attempt_fails_the_first_error_is_returned() {
        let error = match collect_attempts(vec![
            (1, Err(anyhow::anyhow!("first setup failure"))),
            (2, Err(anyhow::anyhow!("second setup failure"))),
        ]) {
            Err(error) => error,
            Ok(_) => panic!("all failed attempts should return an error"),
        };
        assert_eq!(error.to_string(), "first setup failure");
    }

    #[test]
    fn max_attempts_hide_the_review_role_and_discourage_over_delegation() {
        let roles = crate::role::builtin();
        let max_roles = attempt_roles(&roles, true);
        assert!(!max_roles.iter().any(|role| role.name == "review"));
        assert!(max_roles.iter().any(|role| role.name == "explore"));
        assert!(attempt_roles(&roles, false).iter().any(|role| role.name == "review"));
        let prompt = brief(1, 2, "fix the issue");
        assert!(prompt.contains(
            "Use subagents only for genuinely independent parts or long investigations; for a small or single-file fix, work directly."
        ));
        assert!(prompt.contains("An independent review runs automatically after you finish; do not start your own."));
        assert!(!prompt.contains("Start `explore`"));
    }

    #[tokio::test]
    async fn max_review_retries_once_after_reviewer_infrastructure_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = crate::agent::tests::agent(
            dir.path(),
            vec![
                vec![Block::Text { text: "!error reviewer transport failed".into() }],
                vec![Block::Text { text: "VERDICT: approve".into() }],
            ],
        );
        let store = agent.store.as_ref().unwrap();
        let (start, _) = store.snapshot().unwrap();
        fs::write(agent.root().join("a.txt"), "changed\n").unwrap();
        agent.roles = attempt_roles(&agent.roles, true);
        assert!(!agent.roles.iter().any(|role| role.name == "review"));
        assert!(review_max_work(&mut agent, "change a.txt", start).await.unwrap().is_some());
        let seen = crate::agent::tests::script(&agent).seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "the second reviewer must be a fresh attempt after the infrastructure error");
        assert!(seen[0].messages.iter().any(|message| {
            message.text().contains(
                "Run the project's tests or check with `shell` before your verdict and quote its summary line. An approval without a run is invalid unless nothing in the project can be run; then say so."
            )
        }));
    }

    #[test]
    fn verified_selection_prefers_a_passing_attempt_over_a_smaller_failing_one() {
        let mut small_wrong = synthetic_attempt(1);
        small_wrong.completed = true;
        small_wrong.changes = vec![Change { path: "wrong.txt".into(), kind: crate::snapshot::ChangeKind::Added }];
        small_wrong.added = 1;
        let mut large_correct = synthetic_attempt(2);
        large_correct.changes = vec![Change { path: "correct.txt".into(), kind: crate::snapshot::ChangeKind::Added }];
        large_correct.added = 100;
        assert!(small_wrong.rank() < large_correct.rank(), "the unchecked ranking would choose the wrong smaller diff");
        let attempts = vec![small_wrong, large_correct];
        let chosen =
            best_verified(&attempts, |attempt| Ok(if attempt.n == 2 { None } else { Some("wrong bytes".into()) })).unwrap().unwrap();
        assert_eq!(chosen.n, 2);
    }

    #[test]
    fn verified_selection_rejects_failed_attempts_but_can_rescue_errored_passing_work() {
        let mut failed = synthetic_attempt(1);
        failed.changes = vec![Change { path: "failed.txt".into(), kind: crate::snapshot::ChangeKind::Added }];
        let mut errored_correct = synthetic_attempt(2);
        errored_correct.error = Some("reviewer stopped".into());
        errored_correct.changes = vec![Change { path: "correct.txt".into(), kind: crate::snapshot::ChangeKind::Added }];
        let attempts = vec![failed, errored_correct];
        let chosen =
            best_verified(&attempts, |attempt| Ok(if attempt.n == 2 { None } else { Some("wrong bytes".into()) })).unwrap().unwrap();
        assert_eq!(chosen.n, 2);
        assert!(best_verified(&attempts, |_| Ok(Some("wrong bytes".into()))).unwrap().is_none());
    }

    #[test]
    fn protected_copies_live_under_central_storage_and_clean_up() {
        let sessions = tempfile::tempdir().unwrap();
        let copy = ProtectedCopy::create(sessions.path(), "race").unwrap();
        let path = copy.path().to_path_buf();
        assert!(path.starts_with(sessions.path().join(".eviq-workspaces")), "{}", path.display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
        }
        clean_staging(sessions.path());
        assert!(path.exists(), "a live locked copy must survive interrupted-work cleanup");
        let key = path.file_name().unwrap().to_string_lossy().into_owned();
        let lock = sessions.path().join(crate::snapshot::INTERNAL_LOCKS).join(format!("workspace-{key}.lock"));
        assert!(lock.exists());
        drop(copy);
        assert!(!path.exists());
        assert!(!lock.exists());

        let crashed = sessions.path().join(".eviq-workspaces/race-crashed");
        fs::create_dir_all(&crashed).unwrap();
        let crashed_lock = sessions.path().join(crate::snapshot::INTERNAL_LOCKS).join("workspace-race-crashed.lock");
        drop(crate::tasks::FileLock::try_acquire(&crashed_lock, "test").unwrap());
        clean_staging(sessions.path());
        assert!(!crashed.exists(), "an unlocked copy is crash debris");
        assert!(!crashed_lock.exists());
    }

    #[test]
    fn concurrent_cleaning_never_deletes_live_protected_copies() {
        let sessions = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            let cleaner_sessions = sessions.path().to_path_buf();
            scope.spawn(move || {
                for _ in 0..300 {
                    clean_staging(&cleaner_sessions);
                }
            });
            for worker in 0..4 {
                let worker_sessions = sessions.path().to_path_buf();
                scope.spawn(move || {
                    for round in 0..12 {
                        let copy = ProtectedCopy::create(&worker_sessions, &format!("race-{worker}-{round}")).unwrap();
                        assert!(copy.path().exists());
                        std::fs::write(copy.path().join("live"), "work").unwrap();
                        assert!(copy.path().join("live").exists());
                        drop(copy);
                    }
                });
            }
        });
    }

    #[test]
    fn verified_selection_and_apply_never_bypass_an_unsafe_delta() {
        let mut unsafe_attempt = synthetic_attempt(1);
        unsafe_attempt.adoption_unsafe = true;
        unsafe_attempt.error = Some("unsafe workspace delta".into());
        let attempts = vec![unsafe_attempt];
        assert!(best_verified(&attempts, |_| Ok(None)).unwrap().is_none());
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let dest = Store::open(root.path(), data.path()).unwrap();
        assert!(attempts[0].apply_verified(&dest).unwrap_err().to_string().contains("unsafe"));
    }

    #[tokio::test]
    async fn verified_apply_can_adopt_objectively_correct_work_despite_process_error() {
        let root = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        fs::create_dir(&ws).unwrap();
        copy_tree(root.path(), &ws).await.unwrap();
        let store = Store::open(&ws, &dir.path().join("data")).unwrap();
        let (_, before) = store.snapshot().unwrap();
        fs::write(ws.join("alpha.txt"), "alpha").unwrap();
        let (_, after) = store.snapshot().unwrap();
        let attempt = Attempt {
            n: 1,
            session: "attempt-session".into(),
            root: ws,
            completed: false,
            changes: snapshot::changes(&before, &after),
            source: store,
            before,
            after,
            added: 1,
            removed: 0,
            checked: false,
            report: String::new(),
            error: Some("reviewer stopped".into()),
            usage: Usage::default(),
            adoption_unsafe: false,
            staging: None,
            _artifact_lock: None,
            _dir: WorkspaceCopy::Temporary(dir),
        };
        let data = tempfile::tempdir().unwrap();
        let dest = Store::open(root.path(), data.path()).unwrap();
        assert!(attempt.apply(&dest).is_err());
        attempt.apply_verified(&dest).unwrap();
        assert_eq!(fs::read_to_string(root.path().join("alpha.txt")).unwrap(), "alpha");
    }

    #[tokio::test]
    async fn internal_workspace_copies_are_not_workspace_content() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("central/sessions/.eviq-workspaces/race-live/ws");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("worker-only.txt"), "copy").unwrap();
        let locks = root.path().join("central/sessions/pending-locks");
        fs::create_dir_all(&locks).unwrap();
        fs::write(locks.join(".workspace-race-live.lock.tmp"), []).unwrap();
        fs::write(root.path().join("real.txt"), "project").unwrap();
        let project_locks = root.path().join("pending-locks");
        fs::create_dir(&project_locks).unwrap();
        fs::write(project_locks.join("tracked.txt"), "project content").unwrap();
        assert!(crate::snapshot::generated_artifact_in(root.path(), &nested));
        assert!(crate::snapshot::generated_artifact_in(root.path(), &locks.join(".workspace-race-live.lock.tmp")));
        assert!(!crate::snapshot::generated_artifact_in(root.path(), &project_locks.join("tracked.txt")));
        let copied = tempfile::tempdir().unwrap();
        copy_tree(root.path(), copied.path()).await.unwrap();
        assert!(copied.path().join("real.txt").exists());
        assert!(copied.path().join("pending-locks/tracked.txt").exists());
        assert!(!copied.path().join("central/sessions/.eviq-workspaces/race-live/ws/worker-only.txt").exists());
        assert!(!copied.path().join("central/sessions/pending-locks/.workspace-race-live.lock.tmp").exists());
    }

    #[tokio::test]
    async fn copies_preserve_empty_workspace_directories() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("empty/nested")).unwrap();
        fs::write(root.path().join("file.txt"), "content").unwrap();
        #[cfg(all(unix, not(target_os = "macos")))]
        let non_utf8 = {
            use std::os::unix::ffi::OsStringExt;
            let name = std::ffi::OsString::from_vec(vec![b'n', 0xff]);
            fs::create_dir_all(root.path().join(&name)).unwrap();
            name
        };
        let copied = tempfile::tempdir().unwrap();
        copy_tree(root.path(), copied.path()).await.unwrap();
        assert!(copied.path().join("empty/nested").is_dir());
        #[cfg(all(unix, not(target_os = "macos")))]
        assert!(copied.path().join(non_utf8).is_dir());
        assert_eq!(fs::read_to_string(copied.path().join("file.txt")).unwrap(), "content");
    }

    #[test]
    fn copied_files_are_independent_and_keep_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.txt");
        let dst = dir.path().join("dst.txt");
        fs::write(&src, "before").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&src, fs::Permissions::from_mode(0o640)).unwrap();
        }
        copy_file(&src, &dst).unwrap();
        fs::write(&src, "after").unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "before");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&dst).unwrap().permissions().mode() & 0o777, 0o640);
        }
    }

    #[tokio::test]
    async fn attempts_are_isolated_and_applied_exactly() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("keep.txt"), "same\n").unwrap();
        fs::write(root.path().join("edit.txt"), "old\n").unwrap();
        fs::write(root.path().join("gone.txt"), "bye\n").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        fs::create_dir(&ws).unwrap();
        copy_tree(root.path(), &ws).await.unwrap();
        let store = Store::open(&ws, &dir.path().join("data")).unwrap();
        let (_, before) = store.snapshot().unwrap();
        fs::write(ws.join("edit.txt"), "new\n").unwrap();
        fs::remove_file(ws.join("gone.txt")).unwrap();
        fs::create_dir_all(ws.join("sub")).unwrap();
        fs::write(ws.join("sub/added.txt"), "hi\n").unwrap();
        assert_eq!(fs::read_to_string(root.path().join("edit.txt")).unwrap(), "old\n", "the copy is private");
        let (_, after) = store.snapshot().unwrap();
        let mut a = Attempt {
            n: 1,
            session: "attempt-session".into(),
            root: ws.clone(),
            completed: false,
            changes: snapshot::changes(&before, &after),
            source: store,
            before,
            after,
            added: 0,
            removed: 0,
            checked: false,
            report: String::new(),
            error: None,
            usage: Usage::default(),
            adoption_unsafe: false,
            staging: None,
            _artifact_lock: None,
            _dir: WorkspaceCopy::Temporary(dir),
        };
        let data = tempfile::tempdir().unwrap();
        let dest = Store::open(root.path(), data.path()).unwrap();
        a.error = Some("Incomplete".into());
        assert!(a.apply(&dest).is_err());
        a.error = None;
        fs::write(root.path().join("edit.txt"), "mine\n").unwrap();
        assert!(a.apply(&dest).unwrap_err().to_string().contains("edit.txt"));
        assert!(root.path().join("gone.txt").exists());
        fs::write(root.path().join("edit.txt"), "old\n").unwrap();
        fs::write(ws.join("edit.txt"), "not reviewed\n").unwrap();
        a.apply(&dest).unwrap();
        assert_eq!(fs::read_to_string(root.path().join("edit.txt")).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(root.path().join("sub/added.txt")).unwrap(), "hi\n");
        assert!(!root.path().join("gone.txt").exists());
        assert_eq!(fs::read_to_string(root.path().join("keep.txt")).unwrap(), "same\n");

        let pending = tempfile::tempdir().unwrap();
        let staged = pending.path().join("pending/attempt-session");
        let artifact = staged.join("artifacts/worker-1/review.jsonl");
        fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        fs::write(&artifact, "exact review\n").unwrap();
        a.staging = Some(staged.clone());
        let parent_sessions = tempfile::tempdir().unwrap();
        let parent = Session::create(parent_sessions.path(), root.path()).unwrap();
        assert!(a.preserve_artifacts(&parent).unwrap());
        let copied = parent_sessions.path().join(format!("subagents/{}/attempt-1-attempt-session/worker-1/review.jsonl", parent.id));
        assert_eq!(fs::read_to_string(copied).unwrap(), "exact review\n");
        assert!(!staged.join("artifacts").exists(), "preserving moves artifacts out of pending staging");
    }

    #[test]
    fn interrupted_staging_is_reclaimed_but_live_staging_is_kept() {
        let sessions = tempfile::tempdir().unwrap();
        let stale = sessions.path().join("pending-subagents/stale");
        fs::create_dir_all(stale.join("artifacts")).unwrap();
        fs::write(stale.join("artifacts/transcript.jsonl"), "orphaned\n").unwrap();
        clean_staging(sessions.path());
        assert!(!stale.exists(), "an unlocked staging directory is interrupted work");

        let live = sessions.path().join("pending-subagents/live");
        fs::create_dir_all(live.join("artifacts")).unwrap();
        let guard = lock_staging(sessions.path(), "live").unwrap();
        assert!(lock_staging(sessions.path(), "live").is_err(), "publishing never replaces a live lock");
        clean_staging(sessions.path());
        assert!(live.exists(), "a locked staging directory belongs to a live attempt");
        drop(guard);
        clean_staging(sessions.path());
        assert!(!live.exists(), "once the attempt ends, staging is temporary");
    }

    #[tokio::test]
    async fn max_attempts_get_the_brief_and_a_team() {
        let dir = tempfile::tempdir().unwrap();
        let attempt_usage = Usage { input: 120, output: 30, ..Usage::default() };
        let review_usage = Usage { input: 45, output: 12, cache_read: 8, ..Usage::default() };
        let mut main = crate::agent::tests::agent_with_usage(
            dir.path(),
            vec![
                (vec![Block::Text { text: "done".into() }], attempt_usage),
                (vec![Block::Text { text: "Looks correct.\nVERDICT: approve".into() }], review_usage),
            ],
        );
        main.tools.add(crate::tools::computer::Computer::new());
        main.settings.check = Some("echo checked >> check.log".into());
        let request = format!("fix the bug in {}", main.root().join("request.txt").display());
        let got = run(&main, 1, &request, true, &Cancel::default(), &|_| {}).await.unwrap();
        let mut nested_usage = attempt_usage;
        nested_usage.add(review_usage);
        assert_eq!(got[0].usage, nested_usage);
        record_attempt_usage(&mut main, &got).unwrap();
        assert_eq!(main.session.delegated, nested_usage, "the Max review's usage rolls up through its attempt");
        assert_eq!(got[0].report, "done");
        assert!(got[0]._dir.path().starts_with(dir.path().join("data/sessions/.eviq-workspaces")), "{}", got[0]._dir.path().display());
        assert!(got[0].checked);
        assert_eq!(got[0].versions("check.log").unwrap().1, b"checked\n");
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        let first = seen[0].messages[0].text();
        assert!(first.starts_with("[Eviq Max: attempt 1 of 1") && first.contains(&got[0].root.join("request.txt").display().to_string()), "{first}");
        assert!(!first.contains(&main.root().display().to_string()), "{first}");
        assert!(seen[0].tools.iter().any(|t| t.name == "task"));
        assert!(seen[0].tools.iter().any(|t| t.name == "recall"));
        assert!(!seen[0].tools.iter().any(|t| matches!(t.name.as_str(), "computer" | "fetch")));
        assert_eq!(seen.len(), 2, "implementation, then its independent review");
        let review = seen[1].messages[0].text();
        assert!(review.contains("Review this Eviq Max change") && review.contains("```diff"), "{review}");
        assert!(review.contains(&got[0].root.join("request.txt").display().to_string()), "{review}");
        assert!(!review.contains(&main.root().display().to_string()), "{review}");
        assert!(review.contains("The diff above is the complete change, so you do not need git to see it."), "{review}");
        assert!(!review.contains("[Eviq Max: attempt"), "the reviewer sees the user request, not the worker brief: {review}");
        let staged = got[0].staging.as_ref().expect("max review artifacts are staged");
        assert!(staged.starts_with(dir.path().join("data/sessions/pending-subagents")), "{}", staged.display());
        assert!(staged.join("artifacts").is_dir(), "review transcript stayed out of the command-writable attempt copy");
        assert!(staged.join("artifacts/lead").join(format!("{}.jsonl", got[0].session)).is_file());
        assert!(got[0].preserve_artifacts(&main.session).unwrap());
        assert!(!staged.join("artifacts").exists());
        assert!(dir.path().join("data/sessions/subagents").join(&main.session.id).is_dir());
        assert!(
            dir.path()
                .join("data/sessions/subagents")
                .join(&main.session.id)
                .join(format!("attempt-{}-{}/lead/{}.jsonl", got[0].n, got[0].session, got[0].session))
                .is_file()
        );
        assert!(!brief(2, 3, "x").contains("most direct sound approach."));
    }

    #[test]
    fn rebase_paths_only_replaces_exact_path_boundaries() {
        let from = Path::new("/app");
        let to = Path::new("/tmp/ws");
        assert_eq!(rebase_paths("/app", from, to), "/tmp/ws");
        assert_eq!(rebase_paths("/app/x", from, to), "/tmp/ws/x");
        assert_eq!(rebase_paths("\"/app\"", from, to), "\"/tmp/ws\"");
        assert_eq!(rebase_paths("/apple", from, to), "/apple");
        assert_eq!(rebase_paths("/app.", from, to), "/app.");
    }

    #[tokio::test]
    async fn absolute_original_root_write_is_adopted_only_from_the_attempt_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ws/harmony.mxl").to_string_lossy().into_owned();
        let prompt = format!("Write the solution as {path}");
        let main = crate::agent::tests::agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool(
                    "write",
                    "write",
                    serde_json::json!({"path": path, "content": "adopted\n"}),
                )],
                vec![Block::Text { text: "Wrote the solution.".into() }],
            ],
        );
        let attempts = run(&main, 1, &prompt, false, &Cancel::default(), &|_| {}).await.unwrap();
        let attempt = &attempts[0];
        assert!(attempt.error.is_none(), "{:?}", attempt.error);
        assert_eq!(fs::read_to_string(attempt.root.join("harmony.mxl")).unwrap(), "adopted\n");
        assert!(!main.root().join("harmony.mxl").exists(), "the original workspace stays unchanged before adoption");

        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        let task = seen[0].messages[0].text();
        assert!(task.contains(&attempt.root.display().to_string()), "{task}");
        assert!(!task.contains(&main.root().display().to_string()), "{task}");
        drop(seen);

        attempt.apply(main.store.as_ref().unwrap()).unwrap();
        assert_eq!(fs::read_to_string(main.root().join("harmony.mxl")).unwrap(), "adopted\n");
    }

    #[tokio::test]
    async fn adoption_conflict_names_the_original_workspace_and_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ws/harmony.mxl").to_string_lossy().into_owned();
        let main = crate::agent::tests::agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool(
                    "write",
                    "write",
                    serde_json::json!({"path": path, "content": "attempt\n"}),
                )],
                vec![Block::Text { text: "Wrote the solution.".into() }],
            ],
        );
        let attempts = run(&main, 1, "write the file", false, &Cancel::default(), &|_| {}).await.unwrap();
        fs::write(main.root().join("harmony.mxl"), "concurrent edit\n").unwrap();
        let error = attempts[0].apply(main.store.as_ref().unwrap()).unwrap_err().to_string();
        assert!(error.contains("original workspace") && error.contains("modified while race attempts ran"), "{error}");
        assert!(error.contains(&main.root().display().to_string()) && error.contains("harmony.mxl"), "{error}");
    }

    #[tokio::test]
    async fn run_reports_attempt_start_and_finish_progress() {
        let dir = tempfile::tempdir().unwrap();
        let main = crate::agent::tests::agent(dir.path(), vec![vec![Block::Text { text: "finished".into() }]]);
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = std::sync::Arc::clone(&events);
        let progress = move |event| captured.lock().unwrap().push(event);
        let done = |_: &Attempt| {};
        run_with_progress(&main, 1, "do task", false, &Cancel::default(), &done, &progress).await.unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            [
                Progress::Started(1),
                Progress::Finished { n: 1, summary: "not verified; 0 files +0 -0".into() }
            ]
        );
    }

    #[tokio::test]
    async fn race_records_every_attempt_usage_and_preserves_both_lead_transcripts() {
        let dir = tempfile::tempdir().unwrap();
        let first = Usage { input: 11, output: 3, ..Usage::default() };
        let second = Usage { input: 17, output: 5, cache_read: 2, ..Usage::default() };
        let mut main = crate::agent::tests::agent_with_usage_and_stops(
            dir.path(),
            vec![
                (vec![Block::Text { text: "completed without changes".into() }], Stop::EndTurn, first),
                (vec![Block::Text { text: "reported provider failure".into() }], Stop::Other, second),
            ],
        );
        let attempts = run(&main, 2, "investigate", false, &Cancel::default(), &|_| {}).await.unwrap();
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts.iter().filter(|attempt| attempt.error.is_some()).count(), 1);
        let mut expected = first;
        expected.add(second);
        let mut captured = Usage::default();
        for attempt in &attempts {
            captured.add(attempt.usage);
        }
        assert_eq!(captured, expected);
        record_attempt_usage(&mut main, &attempts).unwrap();
        assert_eq!(main.session.delegated, expected);
        let log = fs::read_to_string(main.session.path().unwrap()).unwrap();
        assert_eq!(log.lines().filter(|line| line.contains(r#""t":"delegated""#)).count(), 2);

        let mut host = crate::agent::tests::Recorder::default();
        preserve_nonadopted_artifacts(&attempts, None, &main.session, &mut host);
        for attempt in &attempts {
            let lead = dir
                .path()
                .join("data/sessions/subagents")
                .join(&main.session.id)
                .join(format!("attempt-{}-{}/lead", attempt.n, attempt.session));
            assert!(lead.join(format!("{}.jsonl", attempt.session)).is_file(), "{}", lead.display());
        }
    }

    #[tokio::test]
    async fn max_review_rounds_keep_the_original_diff() {
        let dir = tempfile::tempdir().unwrap();
        let text = |s: &str| vec![crate::message::Block::Text { text: s.into() }];
        let mut main = crate::agent::tests::agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool(
                    "w",
                    "write",
                    serde_json::json!({"path": "b.txt", "content": "two
"}),
                )],
                vec![crate::agent::tests::tool(
                    "v",
                    "shell",
                    serde_json::json!({"command": "python3 -c 'assert open(\"b.txt\").read() == \"two\\n\"'"}),
                )],
                text("implemented and verified"),
                text(
                    "problem found
VERDICT: changes needed",
                ),
                text("repaired"),
                text(
                    "Looks correct.
VERDICT: approve",
                ),
            ],
        );
        main.settings.check = Some("python3 -c 'assert open(\"b.txt\").read() == \"two\\n\"'".into());
        let got = run(&main, 1, "fix the bug", true, &Cancel::default(), &|_| {}).await.unwrap();
        assert_eq!(got[0].report, "repaired", "error: {:?}", got[0].error);
        assert_eq!(
            got[0].versions("b.txt").unwrap().1,
            b"two
"
        );
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        assert_eq!(seen.len(), 6, "implementation edit, verification, implementation report, review, repair, second review");
        assert!(
            seen[3].messages[0]
                .text()
                .contains("The diff above is the complete change, so you do not need git to see it.")
        );
        let second_review = seen[5].messages[0].text();
        assert!(second_review.contains("b.txt") && second_review.contains("two"), "{second_review}");
    }

    #[tokio::test]
    async fn max_review_summary_evidence_does_not_claim_a_diff_is_attached() {
        let dir = tempfile::tempdir().unwrap();
        let mut main = crate::agent::tests::agent(
            dir.path(),
            vec![vec![Block::Text { text: "Already complete.\nVERDICT: approve".into() }]],
        );
        fs::write(main.root().join(crate::snapshot::COMPLETION_MARKER), "done\n").unwrap();
        let start = main.store.as_ref().unwrap().snapshot().unwrap().0;
        review_max_work(&mut main, "the existing task is complete", start).await.unwrap();
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        let review = seen[0].messages[0].text();
        assert!(review.contains("The workspace diff is empty"), "{review}");
        assert!(!review.contains("The diff above is the complete change, so you do not need git to see it."), "{review}");
    }

    #[tokio::test]
    async fn max_review_without_a_verdict_cannot_win() {
        let dir = tempfile::tempdir().unwrap();
        let text = |s: &str| vec![crate::message::Block::Text { text: s.into() }];
        let check = "python3 -c 'assert open(\"b.txt\").read() == \"two\\n\"'";
        let mut main = crate::agent::tests::agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool(
                    "w",
                    "write",
                    serde_json::json!({"path": "b.txt", "content": "two
"}),
                )],
                vec![crate::agent::tests::tool("v", "shell", serde_json::json!({"command": check}))],
                text("implemented and verified"),
                text("I inspected the diff but forgot the verdict."),
            ],
        );
        main.settings.check = Some(check.into());
        let got = run(&main, 1, "fix the bug", true, &Cancel::default(), &|_| {}).await.unwrap();
        assert_eq!(got[0].error.as_deref(), Some("Eviq Max review did not end with a verdict"));
    }

    #[tokio::test]
    async fn max_review_redacts_credentials_in_diffs() {
        let dir = tempfile::tempdir().unwrap();
        let text = |s: &str| vec![crate::message::Block::Text { text: s.into() }];
        let secret = "sk-abcdefghijklmnopqrstuvwxyz";
        let check = "python3 -c 'assert True'";
        let mut main = crate::agent::tests::agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool(
                    "w",
                    "write",
                    serde_json::json!({"path": "config.env", "content": format!("export OPENAI_API_KEY={secret}
")}),
                )],
                vec![crate::agent::tests::tool("v", "shell", serde_json::json!({"command": check}))],
                text("implemented and verified"),
                text(
                    "Looks correct.
VERDICT: approve",
                ),
            ],
        );
        main.settings.check = Some(check.into());
        let got = run(&main, 1, "fix the bug", true, &Cancel::default(), &|_| {}).await.unwrap();
        assert!(got[0].error.is_none(), "{:?}", got[0].error);
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        let review = seen[3].messages[0].text();
        assert!(!review.contains(secret), "{review}");
        assert!(review.contains("[redacted secret]"), "{review}");
    }

    #[tokio::test]
    async fn max_review_discards_hook_edits_from_scratch_copy() {
        let dir = tempfile::tempdir().unwrap();
        let text = |s: &str| vec![crate::message::Block::Text { text: s.into() }];
        let check = "python3 -c 'assert True'";
        let mut main = crate::agent::tests::agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool(
                    "w",
                    "write",
                    serde_json::json!({"path": "b.txt", "content": "two
"}),
                )],
                vec![crate::agent::tests::tool("v", "shell", serde_json::json!({"command": check}))],
                text("implemented and verified"),
                vec![crate::agent::tests::tool("r", "read", serde_json::json!({"path": "a.txt"}))],
                text(
                    "Looks correct.
VERDICT: approve",
                ),
            ],
        );
        main.settings.check = Some(check.into());
        main.settings.hooks = vec![crate::hook::Hook {
            on: crate::hook::When::BeforeTool,
            run: "if [ \"$EVIQ_TOOL\" = read ] && [ ! -e hook-ran ]; then echo hook > hook-ran; fi".into(),
            tools: vec![],
        }];
        let got = run(&main, 1, "fix the bug", true, &Cancel::default(), &|_| {}).await.unwrap();
        assert!(got[0].error.is_none(), "{:?}", got[0].error);
        assert!(got[0].versions("hook-ran").unwrap().1.is_empty());
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        assert_eq!(seen.len(), 5, "implementation, verification, report, and one scratch review");
        let review = seen[3].messages[0].text();
        assert!(review.contains("Run the project's tests or check with `shell` before your verdict and quote its summary line."));
    }

    #[tokio::test]
    async fn max_review_includes_prompt_hook_edits() {
        let dir = tempfile::tempdir().unwrap();
        let text = |s: &str| vec![crate::message::Block::Text { text: s.into() }];
        let mut main = crate::agent::tests::agent(
            dir.path(),
            vec![
                text("done"),
                text(
                    "Looks correct.
VERDICT: approve",
                ),
            ],
        );
        main.settings.hooks = vec![crate::hook::Hook {
            on: crate::hook::When::Prompt,
            run: "[ -e prompt-hook-ran ] || echo hook > prompt-hook-ran".into(),
            tools: vec![],
        }];
        let got = run(&main, 1, "fix the bug", true, &Cancel::default(), &|_| {}).await.unwrap();
        assert!(got[0].error.is_none(), "{:?}", got[0].error);
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "implementation, then review");
        let review = seen[1].messages[0].text();
        assert!(review.contains("prompt-hook-ran"), "{review}");
    }
    #[tokio::test]
    async fn max_reviews_completion_claims_with_an_empty_diff() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("ws")).unwrap();
        fs::write(dir.path().join("ws/ready.txt"), "ready\n").unwrap();
        let text = |s: &str| vec![crate::message::Block::Text { text: s.into() }];
        let mut main = crate::agent::tests::agent(
            dir.path(),
            vec![
                text("ready.txt already satisfies the request"),
                text(
                    "The existing file satisfies the request.
VERDICT: approve",
                ),
            ],
        );
        main.settings.hooks = vec![crate::hook::Hook {
            on: crate::hook::When::Prompt,
            run: "[ -e .eviq-task-complete ] || echo done > .eviq-task-complete".into(),
            tools: vec![],
        }];
        let got = run(&main, 1, "verify the existing state", true, &Cancel::default(), &|_| {}).await.unwrap();
        assert!(got[0].error.is_none(), "{:?}", got[0].error);
        assert!(got[0].root.join(crate::snapshot::COMPLETION_MARKER).exists(), "completion proof was not written");
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "implementer report, empty-diff review");
        let review = seen[1].messages[0].text();
        assert!(review.contains("workspace diff is empty"), "{review}");
    }

    #[test]
    #[cfg(unix)]
    fn max_review_state_shows_permissions_hidden_by_ignore_rules() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let file = root.path().join("script.sh");
        fs::write(&file, "echo ok\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let store = Store::open(root.path(), data.path()).unwrap();
        let (start, _) = store.snapshot().unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.path().join(".gitignore"), "script.sh\n").unwrap();
        let (diff, _) = reviewed_state(&store, start, 20_000).unwrap();
        let (diff, files, _) = diff.expect("permission change remains reviewable");
        assert_eq!(files, 2, "ignore rule plus hidden permission change");
        assert!(diff.contains("# mode changed: script.sh 600 -> 700"), "{diff}");
        assert!(!diff.contains("script.sh deleted"), "{diff}");
    }

    #[test]
    fn hidden_content_changes_make_an_attempt_ineligible_before_selection() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        fs::write(root.path().join("ignored.txt"), "before\n").unwrap();
        let store = Store::open(root.path(), data.path()).unwrap();
        let (start, _) = store.snapshot().unwrap();
        fs::write(root.path().join("ignored.txt"), "after\n").unwrap();
        fs::write(root.path().join(".gitignore"), "ignored.txt\n").unwrap();
        let err = reviewed_state(&store, start, 20_000).unwrap_err();
        assert!(err.to_string().contains("no longer tracked"), "{err:#}");
    }

    #[tokio::test]
    async fn race_attempt_task_queue_is_speculative() {
        let dir = tempfile::tempdir().unwrap();
        let central = tempfile::tempdir().unwrap();
        let mut central_tasks = crate::tasks::Tasks::open(central.path()).unwrap();
        let id = central_tasks.add("real central work", vec![]).unwrap();
        drop(central_tasks);
        let mut main = crate::agent::tests::agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool("t", "tasks", serde_json::json!({"action": "status", "id": id, "status": "done"}))],
                vec![crate::message::Block::Text { text: "attempt finished".into() }],
            ],
        );
        main.ctx.project = Some(central.path().to_path_buf());
        let got = run(&main, 1, "finish the task", false, &Cancel::default(), &|_| {}).await.unwrap();
        assert!(got[0].error.is_none(), "{:?}", got[0].error);
        let central_tasks = crate::tasks::Tasks::open(central.path()).unwrap();
        assert_eq!(
            central_tasks.list[0].status,
            crate::tasks::Status::Queued,
            "a rejected/speculative attempt must not close central work"
        );
    }

    #[test]
    fn persistent_best_selection_accepts_proof_only_completion() {
        let make = |completed: bool, changed: bool| {
            let dir = tempfile::tempdir().unwrap();
            let ws = dir.path().join("ws");
            fs::create_dir(&ws).unwrap();
            let source = Store::open(&ws, &dir.path().join("data")).unwrap();
            Attempt {
                n: 1,
                session: "attempt-session".into(),
                root: ws,
                completed,
                changes: if changed {
                    vec![snapshot::Change { path: "changed.txt".into(), kind: snapshot::ChangeKind::Added }]
                } else {
                    vec![]
                },
                source,
                before: Default::default(),
                after: Default::default(),
                added: usize::from(changed),
                removed: 0,
                checked: false,
                report: String::new(),
                error: None,
                usage: Usage::default(),
                adoption_unsafe: false,
                staging: None,
                _artifact_lock: None,
                _dir: WorkspaceCopy::Temporary(dir),
            }
        };
        let proof_only = make(true, false);
        let unproven_edit = make(false, true);
        let attempts = vec![proof_only, unproven_edit];
        assert!(best_for_adoption(&attempts, true).is_some_and(|a| a.completed));
        assert!(best_for_adoption(&attempts, false).is_some_and(|a| !a.changes.is_empty()));
    }

    #[test]
    fn adopted_attempt_preserves_unchanged_files_hidden_by_new_ignore_rules() {
        let attempt_root = tempfile::tempdir().unwrap();
        let attempt_data = tempfile::tempdir().unwrap();
        fs::write(attempt_root.path().join("ignored.txt"), "keep me\n").unwrap();
        let source = Store::open(attempt_root.path(), attempt_data.path()).unwrap();
        let (_, before) = source.snapshot().unwrap();
        fs::write(attempt_root.path().join(".gitignore"), "ignored.txt\n").unwrap();
        let (_, after) = source.snapshot().unwrap();
        assert!(!after.contains_key("ignored.txt"));

        let dest_root = tempfile::tempdir().unwrap();
        fs::write(dest_root.path().join("ignored.txt"), "keep me\n").unwrap();
        let dest_data = tempfile::tempdir().unwrap();
        let dest = Store::open(dest_root.path(), dest_data.path()).unwrap();
        let copy = tempfile::tempdir().unwrap();
        let attempt = Attempt {
            n: 1,
            session: "attempt-session".into(),
            root: attempt_root.path().to_path_buf(),
            completed: false,
            changes: snapshot::changes(&before, &after),
            source,
            before,
            after,
            added: 0,
            removed: 0,
            checked: false,
            report: String::new(),
            error: None,
            usage: Usage::default(),
            adoption_unsafe: false,
            staging: None,
            _artifact_lock: None,
            _dir: WorkspaceCopy::Temporary(copy),
        };
        attempt.apply(&dest).unwrap();
        assert_eq!(fs::read_to_string(dest_root.path().join("ignored.txt")).unwrap(), "keep me\n");
        assert_eq!(fs::read_to_string(dest_root.path().join(".gitignore")).unwrap(), "ignored.txt\n");
    }

    #[test]
    fn adopted_max_attempt_propagates_parallel_completion_proof() {
        let attempt = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(dest.path(), data.path()).unwrap();
        propagate_parallel_completion(attempt.path(), &store, 7).unwrap();
        assert!(!dest.path().join(crate::snapshot::COMPLETION_MARKER).exists());

        fs::write(attempt.path().join(crate::snapshot::COMPLETION_MARKER), "not proof\n").unwrap();
        propagate_parallel_completion(attempt.path(), &store, 7).unwrap();
        assert!(!dest.path().join(crate::snapshot::COMPLETION_MARKER).exists());

        fs::write(attempt.path().join(crate::snapshot::COMPLETION_MARKER), "done\n").unwrap();
        propagate_parallel_completion(attempt.path(), &store, 7).unwrap();
        assert_eq!(fs::read_to_string(dest.path().join(crate::snapshot::COMPLETION_MARKER)).unwrap(), "done\n");
    }

    #[test]
    fn worker_copies_link_dependencies_only_when_confined() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("node_modules")).unwrap();
        fs::write(root.path().join("node_modules/pkg.js"), "pkg").unwrap();
        let out = tempfile::tempdir().unwrap();

        let confined = out.path().join("confined");
        copy_tree_blocking_for_worker(root.path(), &confined, true).unwrap();
        assert!(confined.join("node_modules").is_symlink());
        assert_eq!(fs::read_to_string(confined.join("node_modules/pkg.js")).unwrap(), "pkg");

        let unconfined = out.path().join("unconfined");
        copy_tree_blocking_for_worker(root.path(), &unconfined, false).unwrap();
        assert!(!unconfined.join("node_modules").is_symlink());
        assert_eq!(fs::read_to_string(unconfined.join("node_modules/pkg.js")).unwrap(), "pkg");

        let nested_confined = out.path().join("nested-confined");
        copy_tree_blocking_for_worker(&confined, &nested_confined, true).unwrap();
        assert!(nested_confined.join("node_modules").is_symlink());
        assert_eq!(fs::read_to_string(nested_confined.join("node_modules/pkg.js")).unwrap(), "pkg");

        let nested_unconfined = out.path().join("nested-unconfined");
        copy_tree_blocking_for_worker(&confined, &nested_unconfined, false).unwrap();
        assert!(!nested_unconfined.join("node_modules").is_symlink());
        assert_eq!(fs::read_to_string(nested_unconfined.join("node_modules/pkg.js")).unwrap(), "pkg");
    }
}
