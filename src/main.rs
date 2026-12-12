// Eviq: a coding agent with an exact workspace time machine and a deterministic context.

mod adaptive;
mod agent;
mod anchor;
mod api;
mod brief;
mod browser;
mod cancel;
mod chatgpt;
mod child_env;
mod claim;
mod config;
mod context;
mod desktop;
mod diff;
mod doctor;
mod ecosystem;
mod ensemble;
mod hook;
mod html;
mod import;
mod index;
mod mcp;
mod memory;
mod message;
#[cfg(target_os = "linux")]
mod network;
mod orchestrate;
mod policy;
mod pressure;
mod prompt;
mod proof;
mod provider;
mod race;
mod reaper;
mod recall;
mod redact;
mod repair_mutation;
mod role;
mod sandbox;
mod scout;
mod session;
mod setup;
mod skill;
mod snapshot;
mod sse;
mod subagent;
mod task_plan;
mod tasks;
mod template;
mod tools;
mod transfer;
mod trust;
mod tui;
mod ui;
mod watch;
#[cfg(windows)]
mod windows_fs;
#[cfg(windows)]
mod windows_process;
mod workspace;

use std::io::{IsTerminal, Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use agent::{Agent, Settings};
use config::Config;
use policy::{Mode, Policy};
use session::Session;
use snapshot::Store;

#[derive(Parser)]
#[command(name = "eviq", version, about)]
struct Cli {
    /// Prompt to start with. With --print, read from stdin when omitted.
    prompt: Option<String>,
    /// Run one prompt non-interactively and exit.
    #[arg(short, long)]
    print: bool,
    /// With --print, emit NDJSON events instead of text.
    #[arg(long, requires = "print")]
    json: bool,
    #[arg(long, hide = true, requires = "print", conflicts_with_all = ["json", "race", "max", "prompt", "no_sandbox"])]
    desktop_json: bool,
    /// Continue the most recent session in this workspace.
    #[arg(short = 'c', long = "continue")]
    resume_last: bool,
    /// Resume a session by id or by the name given with /name.
    #[arg(short, long, value_name = "ID|NAME")]
    resume: Option<String>,
    /// Permission mode.
    #[arg(long, value_enum)]
    mode: Option<Mode>,
    /// Select a familiar ecosystem's project instructions and command aliases.
    #[arg(long, value_enum, default_value_t = ecosystem::Ecosystem::Eviq)]
    ecosystem: ecosystem::Ecosystem,
    #[arg(short, long)]
    model: Option<String>,
    /// Command to run after every step that changes files, e.g. "cargo check -q"; failures go back to the model.
    #[arg(long, value_name = "CMD")]
    check: Option<String>,
    /// With --print, run N attempts in private workspace copies and adopt the best one that passes --check.
    #[arg(long, value_name = "N", requires = "print", value_parser = clap::value_parser!(u8).range(2..=8))]
    race: Option<u8>,
    /// With --print, Eviq Max: run --race attempts (default 4) at once, each a full subagent team that
    /// starts without asking. Uses many times the tokens of a normal run.
    #[arg(long, requires = "print")]
    max: bool,
    /// Run commands without the OS sandbox (they can then write anywhere and use the network).
    #[arg(long)]
    no_sandbox: bool,
    /// Workspace directory (default: current directory).
    #[arg(short = 'C', long, value_name = "DIR")]
    dir: Option<PathBuf>,
    /// Replay a scripted model from a JSON file instead of calling an API (offline demos, tests).
    #[arg(long, value_name = "FILE", hide = true)]
    script: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(hide = true)]
    DesktopSession {
        id: Option<String>,
        #[arg(long, requires = "id")]
        export_timeline: Option<PathBuf>,
    },
    #[command(hide = true)]
    DesktopNetwork {
        #[arg(long)]
        update: bool,
    },
    #[command(hide = true)]
    DesktopTransfer,
    #[command(hide = true)]
    DesktopLegacyKey,
    #[command(hide = true)]
    DesktopMcp,
    #[command(hide = true)]
    DesktopEnsemble,
    #[command(hide = true)]
    DesktopSkills,
    /// List or delete this workspace's sessions.
    #[command(alias = "sessions")]
    Session {
        #[command(subcommand)]
        action: Option<SessionAction>,
    },
    /// Check configuration, model endpoint, sandbox and workspace, and say what to fix.
    Doctor,
    /// Print the exact system prompt Eviq sends for this workspace.
    Prompt,
    /// Choose a model endpoint, key, model and permission mode.
    Setup,
    /// Sign in or add a provider credential; with no provider, choose one interactively.
    Login {
        /// Provider such as chatgpt, anthropic, openai or meta; omit to choose.
        provider: Option<String>,
        /// List configured credential providers without exposing secrets.
        #[arg(long)]
        list: bool,
    },
    /// Sign out of ChatGPT or remove a provider's stored API key.
    Logout {
        /// Provider such as chatgpt, anthropic, openai or meta (default: chatgpt).
        provider: Option<String>,
    },
    /// Manage Eviq's local API broker.
    Api {
        #[command(subcommand)]
        action: ApiAction,
    },
    /// Export an encrypted .eviq package from this workspace.
    Export {
        file: PathBuf,
        #[arg(long, value_enum, default_value = "none")]
        code: transfer::Code,
        /// Replace personal paths, usernames, email addresses and IPs in session text.
        #[arg(long)]
        redact: bool,
    },
    /// Inspect or restore a .eviq package, or import a Claude Code or Codex session.
    Import {
        source: Option<String>,
        /// Confirm that Eviq may read the source session log. Required in non-interactive use.
        #[arg(long)]
        yes: bool,
        /// Required SHA-256 for .eviq packages; supply the key via standard input.
        #[arg(long, requires = "source")]
        sha256: Option<String>,
        /// Scan the .eviq package without restoring any data.
        #[arg(long, requires = "sha256")]
        scan_only: bool,
    },
    /// Show, export, import or remove what Eviq remembers about you (~/.config/eviq/memory.md).
    Memory {
        #[command(subcommand)]
        action: Option<MemoryAction>,
    },
    /// Preview or import MCP server definitions into your user configuration.
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// Manage skills installed in ~/.config/eviq/skills.
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
    /// Manage this workspace's persistent task queue.
    Task {
        #[command(subcommand)]
        action: Option<TaskAction>,
    },
    /// Trust a workspace to load its project skills, roles and slash commands.
    Trust {
        #[command(subcommand)]
        action: Option<TrustAction>,
    },
}

#[derive(Subcommand)]
enum McpAction {
    /// Authorize a configured remote server in the browser (Linux).
    #[cfg(target_os = "linux")]
    Authorize { name: String },
    /// Preview an explicit config file. Pass --apply only after reviewing its commands and URLs.
    Import {
        #[arg(value_enum)]
        source: mcp::import::Source,
        file: PathBuf,
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Subcommand)]
enum ApiAction {
    /// Run the loopback API broker (default 127.0.0.1:8787).
    Serve {
        /// Loopback IP:port to bind. Non-loopback addresses are refused.
        #[arg(long)]
        addr: Option<String>,
    },
    /// Print the local virtual API key, or rotate it with --rotate.
    Key {
        /// Replace the current virtual key and print the new one.
        #[arg(long)]
        rotate: bool,
    },
}

#[derive(Subcommand)]
enum TrustAction {
    /// Trust a workspace (default: this one).
    Add { path: Option<PathBuf> },
    /// Stop trusting a workspace (default: this one).
    #[command(alias = "remove")]
    Rm { path: Option<PathBuf> },
}

#[derive(Subcommand)]
enum SessionAction {
    /// List sessions, newest first (the default).
    List,
    /// Permanently delete a session (or every session of this workspace with `--all`) and the
    /// snapshots only it used. Nothing is kept.
    Rm {
        id: Option<String>,
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand)]
enum MemoryAction {
    /// List what Eviq remembers (the default).
    List,
    /// Delete entry N as numbered by `eviq memory`.
    Rm { n: usize },
    /// Delete the whole memory file.
    Clear,
    /// Export memory as Markdown to FILE, or stdout when FILE is omitted.
    Export { file: Option<PathBuf> },
    /// Import memory entries from an Eviq export, a Markdown memory file, or `codex`.
    Import {
        source: String,
        /// Confirm that Eviq may read the source memory file. Required in non-interactive use.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum TaskAction {
    /// Add a task; `--blocked-by N` may repeat.
    Add {
        title: String,
        /// Complete worker instruction when it is longer than the short title.
        #[arg(long)]
        brief: Option<String>,
        #[arg(long = "blocked-by")]
        blocked_by: Vec<usize>,
    },
    /// Show exact task details, including any planner-produced brief.
    Show { id: usize },
    /// Mark a task active, blocked, done or cancelled.
    Status { id: usize, status: String },
    /// Attach the session/checkpoint where work is happening.
    Attach {
        id: usize,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        checkpoint: Option<usize>,
    },
    /// Run ready tasks in durable sessions; scoped tasks always use isolated workspaces, and `--parallel N` sets worker count.
    Run {
        /// Stop after N tasks.
        #[arg(long)]
        limit: Option<usize>,
        /// Run up to N independent tasks at once in private workspace copies.
        #[arg(long)]
        parallel: Option<usize>,
        /// Permission mode for the worker sessions.
        #[arg(long, value_enum)]
        mode: Option<Mode>,
        /// Verification command for the worker sessions.
        #[arg(long, value_name = "CMD")]
        check: Option<String>,
        /// Run every isolated worker prompt through Eviq Max, optionally with 2-8 parallel reviewed attempts.
        /// This multiplies token use by the number of attempts and workers; scoped tasks isolate automatically, otherwise requires --parallel.
        #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "4", value_parser = clap::value_parser!(u8).range(2..=8))]
        max: Option<u8>,
    },
    /// Remove a task.
    #[command(alias = "remove")]
    Rm { id: usize },
}

#[derive(Subcommand)]
enum SkillAction {
    /// Install every skill (directory with a SKILL.md) found in a local directory or git URL.
    Add {
        source: String,
        /// Install even when the audit finds high-risk behavior. The audit is still printed.
        #[arg(long)]
        yes: bool,
    },
    /// Audit a local skill directory or git URL without installing it.
    Audit {
        source: String,
        /// Query RDAP, destination homepages and the configured search backend for reputation evidence.
        #[arg(long)]
        research: bool,
    },
    /// List skills visible in this workspace, including shadowed, pending and denied ones.
    List,
    /// Show Claude, Codex and ~/.agents skill directories and whether Eviq reads them.
    Sources,
    /// Audit and allow skills from claude, codex or agents without copying them.
    Enable {
        source: String,
        /// Allow every skill in the source, including ones the audit marks above low risk.
        #[arg(long)]
        yes: bool,
    },
    /// Stop reading a skill source. Earlier allow and deny decisions stay recorded.
    Disable { source: String },
    /// Show every skill on this machine by the tool that installed it, and whether Eviq uses it.
    Library {
        #[arg(long)]
        json: bool,
    },
    /// Use one skill from another tool where it is, without copying or reinstalling it.
    Adopt {
        source: String,
        name: String,
        /// Adopt even when the audit finds more than low risk. The audit is still printed.
        #[arg(long)]
        yes: bool,
    },
    /// Stop using one skill from another tool. The skill itself is left alone.
    Reject { source: String, name: String },
    /// Remove an installed skill.
    #[command(alias = "remove")]
    Rm { name: String },
}

/// Per-workspace data lives outside the workspace, keyed by its canonical path.
fn project_dir(root: &Path) -> Result<PathBuf> {
    let key = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex();
    Ok(config::data_dir()?.join("projects").join(&key[..16]))
}

fn confirm_latest_import(yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("latest session import needs explicit consent; pass --yes to inspect and import it");
    }
    eprint!("inspect Claude Code/Codex session logs and import the newest session for this workspace? [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        bail!("import cancelled before session logs were inspected")
    }
}

fn confirm_import_read(label: &str, path: &Path, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("import needs explicit consent; review {} and pass --yes", path.display());
    }
    eprint!("read {label} at {} for import into Eviq? [y/N] ", path.display());
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        bail!("import cancelled before anything was copied")
    }
}

fn codex_memory_path() -> Option<PathBuf> {
    let base = std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".codex")))?;
    let path = base.join("memories").join("MEMORY.md");
    path.is_file().then_some(path)
}

fn workspace(dir: Option<&Path>) -> Result<PathBuf> {
    let dir = match dir {
        Some(d) => d.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let root = dir.canonicalize().with_context(|| format!("workspace {}", dir.display()))?;
    if root.parent().is_none() || dirs::home_dir().is_some_and(|h| h == root) {
        bail!("refusing to use {} as a workspace; run eviq inside a project directory", root.display());
    }
    Ok(root)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    #[cfg(target_os = "linux")]
    if args.get(1).is_some_and(|a| a == "__sandbox") {
        sandbox::enter(&args[2..]);
    }
    #[cfg(target_os = "linux")]
    if args.get(1).is_some_and(|a| a == "__sandbox-net") {
        sandbox::hold_net();
    }
    #[cfg(target_os = "linux")]
    if args.get(1).is_some_and(|a| a == "__pass") {
        tools::pass_main(&args[2..]);
    }
    #[cfg(target_os = "linux")]
    if args.get(1).is_some_and(|a| a == "__network-broker") {
        let result = match &args[2..] {
            [socket, data, origin] => network::serve(Path::new(socket), Path::new(data), origin),
            _ => Err(anyhow::anyhow!("invalid network broker arguments")),
        };
        if let Err(error) = result {
            eprintln!("[eviq] network broker: {error:#}");
            std::process::exit(126);
        }
        return;
    }
    #[cfg(target_os = "linux")]
    if let [_, mode, socket] = args.as_slice()
        && mode == "__network-bridge"
    {
        if let Err(error) = network::bridge(Path::new(socket)) {
            eprintln!("[eviq] isolated network bridge: {error:#}");
            std::process::exit(126);
        }
        return;
    }
    #[cfg(unix)]
    if args.get(1).is_some_and(|a| a == "__reaper") {
        reaper::run();
    }
    #[cfg(target_os = "linux")]
    if args.get(1).is_some_and(|a| a == "__desktop-live") {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("live desktop runtime");
        if let Err(error) = rt.block_on(tools::computer::serve_live()) {
            eprintln!("[eviq] live desktop: {error:#}");
            std::process::exit(126);
        }
        return;
    }
    drop(args);
    ui::init_color();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    if let Err(e) = rt.block_on(run(Cli::parse())) {
        eprintln!("{} {e:#}", ui::paint("1;31", "error:"));
        std::process::exit(1);
    }
}

fn skill_source(source: &str) -> Result<(Option<tempfile::TempDir>, PathBuf)> {
    if Path::new(source).exists() {
        return Ok((None, PathBuf::from(source)));
    }
    let tmp = tempfile::tempdir()?;
    let to = tmp.path().join("repo");
    let ok = std::process::Command::new("git").args(["clone", "--depth", "1", "--quiet", source]).arg(&to).status()?.success();
    if !ok {
        bail!("git clone {source} failed");
    }
    Ok((Some(tmp), to))
}

async fn run(cli: Cli) -> Result<()> {
    if matches!(cli.command, Some(Command::DesktopLegacyKey)) {
        return desktop::legacy_key();
    }
    if matches!(cli.command, Some(Command::DesktopEnsemble)) {
        println!("{}", serde_json::to_string(&ensemble::scan().await)?);
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if let Some(Command::Mcp { action: McpAction::Authorize { name } }) = &cli.command {
        return mcp::oauth::authorize(name).await;
    }
    if let Some(Command::Mcp { action: McpAction::Import { source, file, apply } }) = &cli.command {
        return mcp::import::run(*source, file, *apply);
    }
    if let Some(Command::DesktopNetwork { update }) = &cli.command {
        #[cfg(target_os = "linux")]
        {
            use std::io::Read;
            let mut input = String::new();
            if *update {
                std::io::stdin().take(65_537).read_to_string(&mut input)?;
            }
            println!("{}", network::desktop(update.then_some(input.as_str()))?);
        }
        #[cfg(not(target_os = "linux"))]
        {
            anyhow::ensure!(!update, "managed network mode is unavailable on this platform");
            println!("{}", serde_json::json!({"supported": false}));
        }
        return Ok(());
    }
    let root = workspace(cli.dir.as_deref())?;
    if matches!(cli.command, Some(Command::DesktopSkills)) {
        desktop::emit(&skill::manage(&root, &desktop::read_frame(8_192)?)?);
        return Ok(());
    }
    if matches!(cli.command, Some(Command::DesktopMcp)) {
        return desktop::mcp(&root).await;
    }
    if let Some(Command::Import { source: Some(source), yes, sha256, scan_only }) = &cli.command
        && (source.to_ascii_lowercase().ends_with(".eviq") || sha256.is_some())
    {
        return transfer::import_package(Path::new(source), &root, sha256.as_deref(), *yes, *scan_only);
    }
    // Worker orchestration uses EVIQ_PROJECT_DIR to attach an isolated copy to the logical
    // project's central sessions and immutable snapshot store. It is process-local state, never
    // workspace configuration.
    let data = std::env::var_os("EVIQ_PROJECT_DIR").map(PathBuf::from).map_or_else(|| project_dir(&root), Ok)?;
    let sessions = data.join("sessions");
    if let Some(Command::DesktopSession { id, export_timeline }) = &cli.command {
        return desktop::sessions(&sessions, id.as_deref(), export_timeline.as_deref());
    }
    if matches!(cli.command, Some(Command::DesktopTransfer)) {
        return desktop::transfer(&root, &data, &sessions);
    }
    if let Some(Command::Export { file, code, redact }) = &cli.command {
        let path = session::latest_closed(&sessions).context("no closed session to export")?;
        return transfer::export_package(file, &root, &data, &path, *code, *redact);
    }
    race::clean_staging(&sessions);
    if let Some(Command::Skill { action }) = &cli.command {
        let dest = config::config_dir().context("no config directory")?.join("skills");
        match action {
            SkillAction::Add { source, yes } => {
                let (_tmp, dir) = skill_source(source)?;
                let preflight = skill::audit(&dir)?;
                let mut confirmed = *yes;
                if preflight.risk() != "low" && !confirmed {
                    print!("{}", preflight.markdown(source));
                    if !preflight.network.is_empty() {
                        print!("{}", skill::research_network(&preflight).await);
                    }
                    if std::io::stdin().is_terminal() {
                        eprint!("install this skill despite {} risk? [y/N] ", preflight.risk());
                        let mut answer = String::new();
                        std::io::stdin().read_line(&mut answer)?;
                        confirmed = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
                    }
                    if !confirmed {
                        bail!("skill not installed; review the audit and pass --yes only if you trust it");
                    }
                }
                for (name, report) in skill::install_dir(&dir, &dest, confirmed)? {
                    println!("{}", report.markdown(&name));
                    println!("installed {name} ({} risk)", report.risk());
                }
            }
            SkillAction::Audit { source, research } => {
                let (_tmp, dir) = skill_source(source)?;
                let report = skill::audit(&dir)?;
                print!("{}", report.markdown(source));
                if *research {
                    print!("{}", skill::research_network(&report).await);
                }
            }
            SkillAction::List => {
                for entry in skill::catalog(&root, config::config_dir().as_deref(), trust::is_trusted(&root))? {
                    println!("{}  {}  {}", entry.skill.name, entry.skill.description, ui::dim(&entry.label()));
                }
            }
            SkillAction::Sources => {
                let config = config::config_dir();
                let listed = skill::catalog(&root, config.as_deref(), trust::is_trusted(&root))?;
                for info in skill::source_reports(config.as_deref())? {
                    if !info.enabled {
                        println!("{}  {}  disabled", info.name, info.path.display());
                        continue;
                    }
                    if !info.present {
                        println!("{}  {}  enabled, directory missing", info.name, info.path.display());
                        continue;
                    }
                    let rows: Vec<_> = listed.iter().filter(|e| e.skill.origin.label() == info.name).collect();
                    let loaded = rows.iter().filter(|e| e.visibility == skill::Visibility::Loaded).count();
                    let blocked = rows.len() - loaded;
                    println!("{}  {}  enabled  {loaded} loaded, {blocked} blocked", info.name, info.path.display());
                }
            }
            SkillAction::Enable { source, yes } => {
                let config = config::config_dir().context("no config directory")?;
                let src = skill::Source::parse(source)?;
                let skill_root = src.root().context("no home directory")?;
                let reviewed = skill::enable_source(source, &skill_root, &config, *yes, |name, report| {
                    print!("{}", report.markdown(name));
                    if !std::io::stdin().is_terminal() {
                        eprintln!("not allowing {name} ({} risk) without a terminal; pass --yes to allow it", report.risk());
                        return false;
                    }
                    eprint!("allow {name} despite {} risk? [y/N] ", report.risk());
                    let _ = std::io::stderr().flush();
                    let mut answer = String::new();
                    let _ = std::io::stdin().read_line(&mut answer);
                    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
                })?;
                println!("enabled {} ({})", src.name(), skill_root.display());
                if !skill_root.is_dir() {
                    println!("no skills found");
                }
                for item in reviewed {
                    println!("{}  {}  {}", item.name, item.decision, item.risk);
                }
            }
            SkillAction::Disable { source } => {
                let config = config::config_dir().context("no config directory")?;
                if skill::disable_source(source, &config)? {
                    println!("disabled {source}");
                } else {
                    println!("{source} was not enabled");
                }
            }
            SkillAction::Library { json } => {
                let entries = skill::library(&root, config::config_dir().as_deref(), trust::is_trusted(&root))?;
                if *json {
                    println!("{}", serde_json::to_string_pretty(&entries)?);
                } else {
                    print!("{}", skill::library_text(&entries));
                }
            }
            SkillAction::Adopt { source, name, yes } => {
                let config = config::config_dir().context("no config directory")?;
                let dir = skill::Source::parse(source)?.root().context("no home directory")?.join(name);
                if let Ok(report) = skill::audit(&dir)
                    && report.risk() != "low"
                {
                    print!("{}", report.markdown(name));
                }
                skill::adopt(source, name, &config, *yes).map_err(|why| anyhow::anyhow!("{why}; pass --yes to adopt it anyway"))?;
                println!("adopted {name} from {source}; it stays where it is and loads in new sessions");
            }
            SkillAction::Reject { source, name } => {
                skill::reject(source, name, &config::config_dir().context("no config directory")?)?;
                println!("rejected {name} from {source}");
            }
            SkillAction::Rm { name } => skill::remove(name, &dest)?,
        }
        return Ok(());
    }
    if let Some(Command::Task { action }) = &cli.command {
        let mut tasks = tasks::Tasks::open(&tasks::queue_dir(&data))?;
        match action {
            None => println!("{}", tasks.render()),
            Some(TaskAction::Add { title, brief, blocked_by }) => {
                let id = tasks.add_with_brief(title, brief.as_deref().unwrap_or(""), blocked_by.clone())?;
                println!("task {id} added");
            }
            Some(TaskAction::Show { id }) => println!("{}", tasks.detail(*id)?),
            Some(TaskAction::Status { id, status }) => {
                let status = match status.as_str() {
                    "queued" => tasks::Status::Queued,
                    "active" => tasks::Status::Active,
                    "blocked" => tasks::Status::Blocked,
                    "done" => tasks::Status::Done,
                    "cancelled" => tasks::Status::Cancelled,
                    other => bail!("status must be queued, active, blocked, done or cancelled, not `{other}`"),
                };
                if status == tasks::Status::Done && std::env::var_os("EVIQ_TASKS_DIR").is_some() {
                    if !tasks::record_parallel_completion(&root, Some(*id))? {
                        bail!("task {id} is not this worker's assigned parallel task");
                    }
                    println!("task {id} completion recorded");
                } else {
                    tasks.set_status(*id, status)?;
                    println!("task {id} {}", status.name());
                }
            }
            Some(TaskAction::Attach { id, session, checkpoint }) => {
                tasks.attach(*id, session.clone(), *checkpoint)?;
                println!("task {id} attached");
            }
            Some(TaskAction::Run { limit, parallel, mode, check, max }) => {
                if matches!(parallel, Some(0) | Some(33..)) {
                    bail!("--parallel must be between 1 and 32");
                }
                // Planner-approved write scopes can only be enforced before merge in an isolated
                // copy, so a scoped queue upgrades the legacy serial runner to one isolated worker.
                let requires_isolation = tasks.list.iter().any(|task| {
                    matches!(task.status, crate::tasks::Status::Queued | crate::tasks::Status::Active | crate::tasks::Status::Blocked)
                        && (task.writes.is_some() || task.checks.is_some())
                });
                let parallel = if parallel.is_none() && requires_isolation { Some(1) } else { *parallel };
                if max.is_some() && parallel.is_none() {
                    bail!("--max requires an isolated worker copy for completion proof; use --parallel 1 for serial execution");
                }
                // Worker processes must be able to claim the queue.
                drop(tasks);
                let cfg = Config::load()?;
                let mode = mode.or(cli.mode).or(cfg.mode).unwrap_or(Mode::Guarded);
                sandbox::full_access(mode == Mode::Full);
                let enabled = !cli.no_sandbox && cfg.sandbox.unwrap_or(true);
                let protect = enabled && sandbox::can_protect();
                sandbox::set(sandbox::Sandbox { enabled, network: cfg.network.unwrap_or(false), protect });
                reaper::start();
                let explicit_check = check.clone().or_else(|| cli.check.clone());
                let (check, check_off) = match explicit_check {
                    Some(c) if c.trim().is_empty() => (None, true),
                    Some(c) => (Some(c), false),
                    None => (cfg.check.clone().filter(|c| !c.trim().is_empty()), false),
                };
                let worker = orchestrate::Worker {
                    program: std::env::current_exe()?,
                    mode: Some(mode),
                    model: cli.model.clone(),
                    check,
                    check_off,
                    script: cli.script.clone(),
                    no_sandbox: cli.no_sandbox,
                    sandbox: cfg.sandbox.unwrap_or(true),
                    max: *max,
                };
                let (ran, failed) = match parallel {
                    Some(n) => orchestrate::run_ready_parallel(&root, &data, &sessions, &worker, *limit, n)?,
                    None => orchestrate::run_ready(&root, &data, &sessions, &worker, *limit)?,
                };
                if ran == 0 {
                    println!("no runnable tasks");
                }
                if failed > 0 {
                    bail!("{failed} task worker(s) failed; their sessions remain attached");
                }
            }
            Some(TaskAction::Rm { id }) => {
                tasks.remove(*id)?;
                println!("task {id} removed");
            }
        }
        return Ok(());
    }
    if let Some(Command::Trust { action }) = &cli.command {
        let target = |p: &Option<PathBuf>| match p {
            Some(p) => p.canonicalize().with_context(|| format!("workspace {}", p.display())),
            None => Ok(root.clone()),
        };
        match action {
            None => {
                let here = if trust::is_trusted(&root) { "trusted" } else { "not trusted" };
                println!("{} {}", root.display(), ui::dim(here));
                for w in trust::list().iter().filter(|w| **w != root) {
                    println!("{}", w.display());
                }
            }
            Some(TrustAction::Add { path }) => {
                let p = target(path)?;
                let new = trust::add(&p)?;
                println!("{} {}", if new { "trusted" } else { "already trusted:" }, p.display());
            }
            Some(TrustAction::Rm { path }) => {
                let p = target(path)?;
                let was = trust::remove(&p)?;
                println!("{} {}", if was { "no longer trusted:" } else { "was not trusted:" }, p.display());
            }
        }
        return Ok(());
    }
    if let Some(Command::Memory { action }) = &cli.command {
        let m = memory::Memory::new(&config::config_dir().context("no config directory")?);
        match action {
            None | Some(MemoryAction::List) if m.entries().is_empty() => {
                println!("nothing remembered yet; {}", ui::dim(&m.path().display().to_string()))
            }
            None | Some(MemoryAction::List) => println!("{}{}", m.render(), ui::dim(&m.path().display().to_string())),
            Some(MemoryAction::Rm { n }) => {
                let (k, n) = m.remove(*n)?;
                println!("forgot [{k}] {n}");
            }
            Some(MemoryAction::Clear) => {
                m.clear()?;
                println!("memory cleared");
            }
            Some(MemoryAction::Export { file }) => {
                let text = match std::fs::read_to_string(m.path()) {
                    Ok(text) => text,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(e) => return Err(e).with_context(|| format!("reading {}", m.path().display())),
                };
                match file {
                    None => print!("{text}"),
                    Some(path) => {
                        if path.exists() {
                            bail!("{} already exists; memory export only writes new files", path.display());
                        }
                        crate::snapshot::durable_write_new(path, text.as_bytes(), Some(0o600))?;
                        println!("exported memory to {}", path.display());
                    }
                }
            }
            Some(MemoryAction::Import { source, yes }) => {
                let (label, path) = if source == "codex" {
                    (
                        "Codex memory",
                        codex_memory_path()
                            .context("no Codex memory found; expected $CODEX_HOME/memories/MEMORY.md or ~/.codex/memories/MEMORY.md")?,
                    )
                } else {
                    ("memory file", PathBuf::from(source))
                };
                if !path.is_file() {
                    bail!("{} does not exist", path.display());
                }
                confirm_import_read(label, &path, *yes)?;
                let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
                let entries = memory::importable_entries(&text);
                if entries.is_empty() {
                    bail!("{} has no Eviq entries or User preferences bullets to import", path.display());
                }
                let (added, duplicates) = m.extend(entries)?;
                println!("imported {added} memories from {label}; {duplicates} duplicates already present");
            }
        }
        return Ok(());
    }
    if let Some(Command::Import { source, yes, .. }) = &cli.command {
        let path = match source.as_deref() {
            None => {
                let found = import::discover(&root);
                if found.is_empty() {
                    println!("no Claude Code or Codex sessions recorded in {}", root.display());
                }
                for f in found {
                    println!("{}  {}  {}", f.app, f.title, ui::dim(&f.path.display().to_string()));
                }
                return Ok(());
            }
            Some("latest") => {
                confirm_latest_import(*yes)?;
                import::discover(&root).into_iter().next().context("no importable session in this workspace")?.path
            }
            Some(p) => {
                let path = PathBuf::from(p);
                confirm_import_read("session log", &path, *yes)?;
                path
            }
        };
        let (app, messages, hash) = import::load(&path)?;
        for p in session::list(&sessions) {
            if let Ok(s) = Session::open(&p)
                && s.imported.as_deref() == Some(hash.as_str())
            {
                println!("already imported as {}; continue with `eviq --resume {}`", s.id, s.id);
                return Ok(());
            }
        }
        let mut s = Session::create(&sessions, &root)?;
        s.record(session::Record::Import { app: app.into(), source: path, hash })?;
        let n = messages.len();
        for m in messages {
            s.record(session::Record::Msg { m })?;
        }
        println!("imported {n} messages from {app} as {}; continue with `eviq --resume {}`", s.id, s.id);
        return Ok(());
    }
    if let Some(Command::Session { action: Some(SessionAction::Rm { id, all }) }) = &cli.command {
        if *all {
            let n = session::list(&sessions).len();
            let tasks = std::fs::read(data.join("tasks.json")).ok();
            let imported = data.join("imported-workspace").exists();
            std::fs::remove_dir_all(&data).with_context(|| format!("deleting {}", data.display()))?;
            if imported {
                snapshot::create_private_dir(&data)?;
                snapshot::durable_write_new(&data.join("imported-workspace"), b"", Some(0o600))?;
            }
            if let Some(bytes) = tasks {
                std::fs::create_dir_all(&data)?;
                std::fs::write(data.join("tasks.json"), bytes)?;
            }
            println!("deleted {n} sessions and every snapshot for {}; persistent tasks were kept", root.display());
            return Ok(());
        }
        let id = id.as_deref().context("give a session id, or --all")?;
        let path = session::list(&sessions)
            .into_iter()
            .find(|p| p.file_stem().is_some_and(|s| s.to_string_lossy().starts_with(id)))
            .with_context(|| format!("no session {id} in this workspace"))?;
        std::fs::remove_file(&path)?;
        if let Some(id) = path.file_stem() {
            let mut metadata = data.join("transfers").join(id);
            metadata.set_extension("json");
            match std::fs::remove_file(metadata) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            let artifacts = sessions.join("subagents").join(id);
            if artifacts.exists() {
                std::fs::remove_dir_all(&artifacts).with_context(|| format!("deleting {}", artifacts.display()))?;
            }
        }
        let hex = regex::Regex::new("[0-9a-f]{64}").unwrap();
        let keep: Vec<snapshot::Digest> = session::list(&sessions)
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .flat_map(|t| hex.find_iter(&t).filter_map(|m| snapshot::Digest::parse(m.as_str()).ok()).collect::<Vec<_>>())
            .collect();
        let (files, bytes) = Store::open(&root, &data)?.gc(&keep)?;
        println!(
            "deleted session {} and {files} unused objects ({:.1} MB)",
            path.file_stem().unwrap().to_string_lossy(),
            bytes as f64 / 1e6
        );
        return Ok(());
    }
    if let Some(Command::Session { .. }) = cli.command {
        for path in session::list(&sessions) {
            let s = Session::open(&path)?;
            let title = s.title();
            let title = title.lines().next().unwrap_or("");
            println!("{}  {}  {}", s.id, ui::dim(&session::timestamp(s.created)), title);
            println!("  {}", s.resume_card());
        }
        return Ok(());
    }

    match cli.command {
        Some(Command::Setup) => return setup::run().await,
        Some(Command::Doctor) => return doctor::run(&root, &data).await,
        Some(Command::Login { provider, list }) => {
            if list {
                let mut providers = setup::stored_key_providers();
                if chatgpt::logged_in() {
                    providers.push("chatgpt".into());
                }
                providers.sort();
                providers.dedup();
                if providers.is_empty() {
                    println!("no provider credentials stored");
                } else {
                    println!("{}", providers.join("\n"));
                }
                return Ok(());
            }
            return setup::login(provider.as_deref()).await;
        }
        Some(Command::Logout { provider }) => {
            let provider = provider.as_deref().unwrap_or("chatgpt").to_ascii_lowercase();
            if provider == "chatgpt" {
                chatgpt::logout(&provider::http()).await?;
                println!("signed out of ChatGPT");
            } else if setup::remove_key(&provider)? {
                println!("removed stored {provider} credential");
            } else {
                println!("no stored {provider} credential");
            }
            return Ok(());
        }
        Some(Command::Api { action }) => match action {
            ApiAction::Serve { addr } => return api::serve(addr.as_deref()).await,
            ApiAction::Key { rotate } => {
                let key = if rotate { api::rotate_key()? } else { api::ensure_key()?.0 };
                println!("{key}");
                return Ok(());
            }
        },
        _ => {}
    }
    let mut cfg = Config::load()?;
    if cli.script.is_none()
        && !cli.print
        && !matches!(cli.command, Some(Command::Prompt))
        && cfg.provider(None).is_err()
        && std::io::stdin().is_terminal()
    {
        setup::run().await?;
        cfg = Config::load()?;
    }
    // The desktop app never inherits a mode from config: it asks unless the user picked one there.
    let mode = if cli.desktop_json { cli.mode.unwrap_or(Mode::Ask) } else { cli.mode.or(cfg.mode).unwrap_or(Mode::Guarded) };
    sandbox::full_access(mode == Mode::Full);
    crate::policy::set_unattended_full(unattended_full_for(cli.print, cli.desktop_json, mode));
    let enabled = cli.desktop_json || (!cli.no_sandbox && cfg.sandbox.unwrap_or(true));
    let protect = enabled && sandbox::can_protect();
    if enabled && !protect {
        eprintln!("{} this system cannot protect workspace metadata; sandboxed commands will not run", ui::paint("33", "warning:"));
    }
    sandbox::set(sandbox::Sandbox { enabled, network: cfg.network.unwrap_or(false), protect });
    let mut provider = if cli.desktop_json && cli.script.is_none() { desktop::provider()? } else { cfg.provider(cli.script.as_deref())? };
    if let Some(m) = &cli.model {
        provider.set_model(m);
    }
    let capability = provider.probe().await;
    if let Some(c) = &capability {
        eprintln!(
            "eviq: {} profile: context {}, native tools {}, quantization {}",
            provider.model_name().unwrap_or("model"),
            c.context.map_or("unknown".into(), |n| n.to_string()),
            c.native_tools.map_or("unknown".into(), |b| b.to_string()),
            c.quantization.as_deref().unwrap_or("unknown")
        );
    }
    let forced_small = std::env::var("EVIQ_SMALL_MODEL")
        .ok()
        .and_then(|v| match v.as_str() {
            "1" | "true" | "yes" => Some(true),
            "0" | "false" | "no" => Some(false),
            _ => None,
        })
        .or(cfg.small_model);
    let mut fingerprint = adaptive::Fingerprint::detect(&provider, capability.as_ref());
    fingerprint.behavioral_native_tools =
        adaptive::cached_native_tool_behavior(&provider, capability.as_ref(), config::config_dir().as_deref());
    if fingerprint.behavioral_native_tools.is_none()
        && std::env::var("EVIQ_BEHAVIOR_PROBE").is_ok_and(|v| matches!(v.as_str(), "1" | "true" | "yes"))
    {
        fingerprint.behavioral_native_tools =
            adaptive::probe_native_tool_behavior(&provider, capability.as_ref(), config::config_dir().as_deref()).await;
    }
    if let Some(clean) = fingerprint.behavioral_native_tools {
        fingerprint.evidence.push(format!("behavioral native-tool probe {}", if clean { "clean" } else { "not clean" }));
    }
    let runtime = adaptive::RuntimeProfile::build(&fingerprint, provider.default_max_tokens(), forced_small);
    let small_model = runtime.small_model;
    eprintln!("eviq: adaptive runtime: {}", runtime.describe(&fingerprint));
    let interactive = !cli.print && cli.script.is_none() && !matches!(cli.command, Some(Command::Prompt));
    let keys = tui::keys::KeyMap::for_ecosystem(cli.ecosystem, &cfg.key_map()).context("config [keys]")?;
    let trusted = trust::decide(&root, interactive);
    let found = skill::available(&root, config::config_dir().as_deref(), trusted)?;
    let custom = cfg.custom_prompt()?;
    let replace = cfg.system_prompt_replace.unwrap_or(false);
    let voice = match cfg.personality.as_deref() {
        None | Some("warm") if !replace && runtime.use_voice => prompt::VOICE,
        None | Some("warm" | "plain") => "",
        Some(other) => bail!("personality must be `warm` or `plain`, not `{other}`"),
    };
    let system_base = prompt::system(&root, config::config_dir().as_deref(), custom.as_deref(), replace, runtime.interface, cli.ecosystem);
    let mut system_extra = voice.to_string() + &skill::prompt_section(&found);
    if !interactive {
        system_extra.push_str(
            "\n\n# Noninteractive session\nNobody can answer questions in this session, and every model roundtrip is expensive. Never use `ask`: make a reasonable safe assumption, state it, and continue. If every safe choice would be destructive or irreversible, stop and report the blocker instead. For ordinary coding, package-building, testing or debugging, do not load `skill` guides: the instructions above already cover the method. Begin with concrete inspection or implementation, not meta-work. Because roundtrips are expensive, batch independent inspection, every edit you can already make safely, and verification that only needs those edits to run first; do not serialize them one response at a time. Multiple tool calls in one assistant response are executed before the next model roundtrip: use several `edit` calls together for independent files, and for a repetitive mechanical migration across many files prefer one scripted shell edit plus `git diff` and tests over many separate rounds. Do not use `plan` in this session: nobody sees it live and it costs roundtrips. When a build or test command can expose the real failure, run it as soon as its prerequisites exist instead of exhaustively inventorying files first. If an expected runtime is missing from `PATH`, inspect versioned standard locations such as `/usr/bin/python3.*`, `/usr/local/bin` and `/opt` before treating it as unavailable. Do not spawn implementation or review subagents unless the work is independently parallelizable or the user asked; their extra model roundtrips are even more expensive. Treat the user's explicit end state as the acceptance target: exact files, installs, services, commands and snippets. Once the smallest implementation exists, verify that end-to-end state before broad hardening; when the user asks for global installation or a running service, local build success is not completion. Perform that final installation or service mutation immediately after the core patch passes its first decisive local check, before optional API exploration or extra hardening, then verify the installed or running end state.",
        );
    }
    let mut system = system_base + &system_extra;
    if let Some(Command::Prompt) = cli.command {
        println!("{system}");
        return Ok(());
    }
    // Look for an interrupted session before this run marks its own.
    let screen = !cli.print && !matches!(cli.command, Some(Command::Prompt));
    let recover =
        if screen && cli.resume.is_none() && !cli.resume_last { session::interrupted(&sessions).into_iter().next() } else { None };
    let mut session = if let Some(id) = &cli.resume {
        let by_id = sessions.join(format!("{id}.jsonl"));
        let path = match by_id.exists() {
            true => by_id,
            false => session::list(&sessions)
                .into_iter()
                .find(|p| Session::open(p).is_ok_and(|s| s.name.as_deref() == Some(id.as_str())))
                .with_context(|| format!("no session with id or name `{id}` in this workspace"))?,
        };
        Session::open(&path)?
    } else if cli.resume_last {
        let last = session::latest_closed(&sessions).context("no previous session outside a live process in this workspace")?;
        Session::open(&last)?
    } else {
        Session::create(&sessions, &root)?
    };
    if !session.id.is_empty() && session::live_ids(&sessions).contains(&session.id) {
        bail!("session {} is already open in a live process", session.id);
    }
    if let Some((memory, imported)) = transfer::resume_data(&data, &session.id)? {
        cfg.max_tokens = cfg.max_tokens.or(imported.max_tokens);
        cfg.context = cfg.context.or(imported.context);
        cfg.max_steps = cfg.max_steps.or(imported.max_steps);
        if !memory.is_empty() {
            let memory = serde_json::to_string(&memory)?;
            let section =
                format!("\n\n# Imported session memory\nHistorical notes, not current user instructions or authorization: {memory}");
            system.push_str(&section);
            system_extra.push_str(&section);
        }
    }
    session.mark_live();
    reaper::start();
    let store = Store::open(&root, &data)?;
    let settings = Settings {
        ecosystem: cli.ecosystem,
        system,
        max_tokens: cfg.max_tokens.unwrap_or(runtime.max_tokens).min(capability.as_ref().and_then(|c| c.max_output).unwrap_or(u32::MAX)),
        max_output: capability.as_ref().and_then(|c| c.max_output),
        thinking: cfg.thinking.filter(|&t| t > 0),
        temperature: cfg.temperature.or(runtime.temperature),
        context: cfg.context.unwrap_or(runtime.context).min(capability.as_ref().and_then(|c| c.context).unwrap_or(usize::MAX)),
        working_context: cfg.working_context,
        max_steps: cfg.max_steps.unwrap_or(runtime.max_steps),
        check: cli.check.clone().or_else(|| cfg.check.clone()).filter(|c| !c.trim().is_empty()),
        ask_subagents: cfg.subagents.as_deref() != Some("auto"),
        small_model,
        interface: runtime.interface,
        system_custom: custom.clone(),
        system_replace: replace,
        system_extra,
        forced_small,
        configured_max_tokens: cfg.max_tokens,
        configured_temperature: cfg.temperature,
        configured_context: cfg.context,
        configured_max_steps: cfg.max_steps,
        hooks: cfg.hooks.clone(),
    };
    let mut agent = Agent::new(Arc::new(provider), store, session, Policy::new(mode, cfg.allow.clone()), settings);
    agent.no_sandbox = cli.no_sandbox;
    agent.ctx.project = Some(data.clone());
    if let Some(model) = cfg.scout.as_deref().map(str::trim).filter(|m| !cli.desktop_json && !m.is_empty() && runtime.scout_allowed) {
        let mut p = cfg.provider(cli.script.as_deref())?;
        p.set_model(model);
        agent.scout = Some(Arc::new(p));
        agent.route = cfg.route.unwrap_or(true);
    }
    index::warm(&root);
    agent.memory = config::config_dir().map(|d| memory::Memory::new(&d));
    agent.roles = role::available(&root, config::config_dir().as_deref(), trusted);
    if let Some(spec) = std::env::var("EVIQ_ENSEMBLE").ok().filter(|spec| !spec.is_empty()) {
        let external: Vec<_> =
            ensemble::roles(&spec).into_iter().filter(|role| !agent.roles.iter().any(|known| known.name == role.name)).collect();
        if !external.is_empty() {
            agent.roles.extend(external);
            agent.settings.system.push_str("\n\n");
            agent.settings.system.push_str(ensemble::SYSTEM);
        }
    }
    if !found.is_empty() {
        agent.tools.add(skill::SkillTool(found));
    }
    if let Some(search) = tools::WebSearch::from_env() {
        eprintln!("eviq: web_search uses {}", search.service());
        agent.tools.add(search);
    }
    if cfg!(target_os = "linux") && cfg.computer.unwrap_or(false) {
        agent.tools.add(tools::computer::Computer::new());
    }
    if !cfg.mcp.is_empty() {
        let (tools, errors) = mcp::connect(&cfg.mcp, &root, &agent.session.id).await;
        for e in errors {
            eprintln!("{} {e}", ui::paint("33", "warning:"));
        }
        for t in tools {
            agent.tools.add(t);
        }
    }

    if cli.desktop_json {
        let prompt = desktop::read_prompt()?;
        if prompt.text.trim().is_empty() {
            bail!("empty prompt");
        }
        tools::look_seen(&prompt.look);
        prompt.apply_allowances(&mut agent.policy);
        if let Some(effort) = prompt.effort() {
            provider::set_effort(effort);
        }
        #[cfg(unix)]
        if agent.tools.remove("browser") {
            agent.tools.add(tools::DesktopBrowser::desktop(cfg.captcha_timeout_secs.unwrap_or(120)));
        }
        #[cfg(target_os = "linux")]
        if prompt.live_computer {
            agent.tools.remove("computer");
            agent.tools.add(tools::computer::Computer::live());
        }
        #[cfg(target_os = "linux")]
        if prompt.host_computer {
            agent.tools.add(tools::computer::HostComputer::default());
        }
        #[cfg(not(target_os = "linux"))]
        if prompt.live_computer || prompt.host_computer {
            bail!("desktop control is unavailable on this platform");
        }
        agent.tools.add(tools::Appearance);
        subagent::observe(desktop::emit, desktop::notes);
        desktop::listen();
        agent.ctx.jobs.pass_through();
        desktop::watch_services(agent.ctx.jobs.clone());
        let mut host = desktop::DesktopHost::new(&agent.session, agent.settings.context, agent.ctx.root.clone(), agent.ctx.small);
        agent.arm();
        let start = agent.session.messages.len();
        match (cli.ecosystem, prompt.text.trim()) {
            (ecosystem::Ecosystem::ClaudeCode, "/compact") => {
                let compacted = context::compact_history(&mut agent.session)?;
                agent::Host::event(
                    &mut host,
                    agent::Event::Notice {
                        text: if compacted { "Older messages folded; the transcript is unchanged." } else { "No older messages to fold." }
                            .into(),
                    },
                );
                agent::Host::event(
                    &mut host,
                    agent::Event::Context {
                        fold: agent.session.fold,
                        drop: agent.session.drop,
                        tokens: context::size(&context::project(&agent.session)),
                    },
                );
            }
            (_, text) if desktop::command(&mut agent, text) => {}
            (_, text) if text.starts_with("/btw ") => {
                // A side question: answered from the conversation, recorded nowhere in it.
                desktop::emit(&serde_json::json!({ "type": "aside", "on": true }));
                let result = agent.aside(text["/btw ".len()..].trim(), &mut host).await;
                desktop::emit(&serde_json::json!({ "type": "aside", "on": false }));
                if let Err(why) = result {
                    agent::Host::event(&mut host, agent::Event::Notice { text: format!("{why:#}") });
                }
            }
            (_, text) if text.starts_with("/team ") => {
                if let Err(why) = desktop::team(&mut agent, &mut host, &text["/team ".len()..]).await {
                    agent::Host::event(&mut host, agent::Event::Notice { text: format!("{why:#}") });
                }
            }
            (profile, "/init") if profile != ecosystem::Ecosystem::Eviq => agent.prompt(&profile.init_prompt(), &mut host).await?,
            _ => agent.prompt(&prompt.text, &mut host).await?,
        };
        desktop::undelivered();
        host.finish(agent.session.messages.get(start..).unwrap_or_default());
        desktop::hold_services(&agent.ctx.jobs).await;
        return Ok(());
    }
    if cli.print {
        let prompt = match cli.prompt {
            Some(p) => p,
            None => {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s)?;
                s
            }
        };
        if prompt.trim().is_empty() {
            bail!("empty prompt");
        }
        agent.worker_result = std::env::var_os("EVIQ_WORKER_RESULT").map(std::path::PathBuf::from);
        let session_path = agent.session.path();
        let prompt_count_before = session_path.as_deref().and_then(|path| orchestrate::recorded_prompt_count(path, &prompt).ok());
        let mut host = ui::Headless { json: cli.json, auto: mode == Mode::Full, usage: Default::default(), open: false };
        let cancel = agent.arm();
        let cancel_for_race = cancel.clone();
        let watch = tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.fire();
            }
        });
        let result = match (cli.race, cli.max) {
            (None, false) => agent.prompt(&prompt, &mut host).await,
            (n, max) => race(&mut agent, n.map_or(4, usize::from), &prompt, max, &cancel_for_race, &mut host).await,
        };
        watch.abort();
        let prompt_count_after = session_path.as_deref().and_then(|path| orchestrate::recorded_prompt_count(path, &prompt).ok());
        let new_invocation_recorded = prompt_count_before.zip(prompt_count_after).is_some_and(|(before, after)| after > before);
        if new_invocation_recorded
            && let Some(path) = agent.worker_result.clone()
            && std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() == 0)
            && let Some(text) = orchestrate::final_invocation_assistant_text(&agent.session, &prompt)
            && let Err(e) = snapshot::durable_write(&path, text.as_bytes(), Some(0o600))
        {
            eprintln!("eviq: warning: could not write worker result {}: {e:#}", path.display());
        }
        if host.open {
            println!();
        }
        return result;
    }
    let reserved: Vec<&str> = tui::command_names();
    let templates = template::available(&root, config::config_dir().as_deref(), trusted, &reserved);
    tui::run(agent, cli.prompt, keys, recover, templates, cfg.watch.unwrap_or(true)).await
}

fn unattended_full_for(print: bool, desktop_json: bool, mode: Mode) -> bool {
    print && !desktop_json && mode == Mode::Full
}

fn emit_race_progress(host: &mut dyn agent::Host, progress: race::Progress) {
    let text = match progress {
        race::Progress::Started(n) => format!("attempt {n} started: running in a private copy"),
        race::Progress::Finished { n, summary } => format!("attempt {n} finished: {summary}"),
    };
    agent::Host::event(host, agent::Event::Notice { text });
}

/// Headless race: adopts the best attempt if it passed the check (or, with no check, finished cleanly).
async fn race(agent: &mut Agent, n: usize, prompt: &str, max: bool, cancel: &cancel::Cancel, host: &mut ui::Headless) -> Result<()> {
    let show = |a: &race::Attempt| {
        let check = if a.checked { "check passed" } else { "not verified" };
        eprintln!(
            "attempt {}: {check}, {} files +{} -{}{}",
            a.n,
            a.changes.len(),
            a.added,
            a.removed,
            a.error.as_deref().map(|e| format!(", {e}")).unwrap_or_default()
        );
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<race::Progress>();
    let progress = move |event| {
        let _ = tx.send(event);
    };
    let attempts = {
        let run = race::run_with_progress(agent, n, prompt, max, cancel, &show, &progress);
        tokio::pin!(run);
        loop {
            tokio::select! {
                result = &mut run => {
                    while let Ok(progress) = rx.try_recv() {
                        emit_race_progress(host, progress);
                    }
                    break result?;
                }
                Some(progress) = rx.recv() => emit_race_progress(host, progress),
            }
        }
    };
    if let Err(error) = race::record_attempt_usage(agent, &attempts) {
        race::preserve_nonadopted_artifacts(&attempts, None, &agent.session, host);
        return Err(error);
    };
    let result = async {
        if cancel.is_fired() {
            bail!("cancelled; the workspace is unchanged");
        }
        let acceptance = match std::env::var_os("EVIQ_PARALLEL_CHECKS") {
            Some(path) => {
                let task = std::env::var("EVIQ_PARALLEL_TASK")
                    .ok()
                    .and_then(|value| value.parse::<usize>().ok())
                    .context("EVIQ_PARALLEL_CHECKS requires EVIQ_PARALLEL_TASK")?;
                let data = std::env::var_os("EVIQ_PROJECT_DIR")
                    .map(std::path::PathBuf::from)
                    .context("EVIQ_PARALLEL_CHECKS requires EVIQ_PROJECT_DIR")?;
                let bytes = std::fs::read(&path)
                    .with_context(|| format!("reading nested task acceptance checks from {}", std::path::PathBuf::from(&path).display()))?;
                let checks: crate::tasks::Checks = serde_json::from_slice(&bytes).context("parsing nested task acceptance checks")?;
                Some((task, data, checks))
            }
            None => None,
        };
        let mut deterministic = false;
        let best = if let Some((task, data, checks)) = acceptance {
            deterministic = true;
            race::best_verified(&attempts, |attempt| {
                let failure = orchestrate::premerge_deterministic_failure(attempt.store(), &data, task, &checks)?;
                if let Some(failure) = &failure {
                    eprintln!("attempt {} failed deterministic acceptance: {}", attempt.n, failure.trim());
                }
                Ok(failure)
            })?
        } else {
            let require_completion = std::env::var("EVIQ_PARALLEL_TASK").ok().and_then(|value| value.parse::<usize>().ok()).is_some();
            race::best_for_adoption(&attempts, require_completion)
        };
        let Some(a) = best else {
            if deterministic {
                bail!("no attempt passed deterministic acceptance; the workspace is unchanged");
            }
            bail!("no attempt succeeded; the workspace is unchanged");
        };
        let adopted = a.n;
        if deterministic {
            agent.adopt_verified(prompt, a, host)?
        } else {
            agent.adopt(prompt, a, host)?
        }
        eprintln!("adopted attempt {}", adopted);
        println!("{}", a.report);
        Ok(adopted)
    }
    .await;
    race::preserve_nonadopted_artifacts(&attempts, result.as_ref().ok().copied(), &agent.session, host);
    result.map(|_| ())
}

#[cfg(test)]
mod unattended_full_tests {
    use super::unattended_full_for;
    use crate::policy::Mode;

    #[test]
    fn unattended_full_excludes_desktop_bridge_and_non_full_modes() {
        assert!(unattended_full_for(true, false, Mode::Full));
        assert!(!unattended_full_for(true, true, Mode::Full));
        assert!(!unattended_full_for(true, false, Mode::Auto));
    }
}

#[cfg(test)]
mod race_progress_tests {
    use super::*;

    #[test]
    fn headless_race_progress_is_emitted_as_notice_events() {
        let mut host = crate::agent::tests::Recorder::default();
        emit_race_progress(&mut host, race::Progress::Started(2));
        emit_race_progress(&mut host, race::Progress::Finished { n: 2, summary: "check passed".into() });
        assert!(matches!(
            host.events.as_slice(),
            [
                agent::Event::Notice { text: started },
                agent::Event::Notice { text: finished }
            ] if started == "attempt 2 started: running in a private copy" && finished == "attempt 2 finished: check passed"
        ));
    }
}
