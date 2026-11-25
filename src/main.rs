//! Eviq: a coding agent with an exact workspace time machine and a deterministic context.

mod agent;
mod anchor;
mod cancel;
mod config;
mod context;
mod import;
mod mcp;
mod memory;
mod model;
mod paircode;
mod pip;
mod policy;
mod prompt;
mod provider;
mod race;
mod redact;
mod repl;
mod roles;
mod sandbox;
mod serve;
mod session;
mod setup;
mod skills;
mod slash;
mod sse;
mod store;
mod tools;
mod ui;

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use agent::{Agent, Settings};
use config::Config;
use policy::{Mode, Policy};
use session::Session;
use store::Store;

#[derive(Parser)]
#[command(name = "eviq", version, about = "Eviq by Eusophic. A coding agent that can rewind anything. No telemetry, ever.")]
struct Cli {
    /// Prompt to start with. With --print, read from stdin when omitted.
    prompt: Option<String>,
    /// Run one prompt non-interactively and exit.
    #[arg(short, long)]
    print: bool,
    /// With --print, emit NDJSON events instead of text.
    #[arg(long, requires = "print")]
    json: bool,
    /// Continue the most recent session in this workspace.
    #[arg(short = 'c', long = "continue")]
    resume_last: bool,
    /// Resume a session by id.
    #[arg(short, long, value_name = "ID")]
    resume: Option<String>,
    /// Permission mode.
    #[arg(long, value_enum)]
    mode: Option<Mode>,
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
    /// List sessions for this workspace.
    Sessions {
        #[command(subcommand)]
        action: Option<SessionAction>,
    },
    /// Print the exact system prompt Eviq sends for this workspace.
    Prompt,
    /// Choose a model endpoint, key, model and permission mode.
    Setup,
    /// Import a Claude Code or Codex session for this workspace: `latest`, a log path, or nothing to list them.
    Import { source: Option<String> },
    /// Show what Eviq remembers about you (~/.config/eviq/memory.md), or remove entries.
    Memory {
        #[command(subcommand)]
        action: Option<MemoryAction>,
    },
    /// Let another device drive this workspace over HTTP, authenticated by a bearer token.
    Serve {
        #[arg(long, default_value_t = 7420)]
        port: u16,
        /// Also listen on every interface at PORT+1, over TLS with a pinned self-signed certificate.
        #[arg(long)]
        lan: bool,
        /// Replace the token (and the --lan certificate), so every paired device is locked out.
        #[arg(long)]
        rotate: bool,
        /// Let the system sleep as usual. By default it stays awake while serving (the display may turn off).
        #[arg(long)]
        allow_sleep: bool,
    },
    /// Manage skills installed in ~/.config/eviq/skills.
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
}

#[derive(Subcommand)]
enum SessionAction {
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
    /// Delete entry N as numbered by `eviq memory`.
    Rm { n: usize },
    /// Delete the whole memory file.
    Clear,
}

#[derive(Subcommand)]
enum SkillAction {
    /// Install every skill (directory with a SKILL.md) found in a local directory or git URL.
    Add { source: String },
    /// List skills available in this workspace.
    List,
    /// Remove an installed skill.
    Remove { name: String },
}

/// Per-workspace data lives outside the workspace, keyed by its canonical path.
fn project_dir(root: &Path) -> Result<PathBuf> {
    let key = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex();
    Ok(config::data_dir()?.join("projects").join(&key[..16]))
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
    drop(args);
    ui::init_color();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    if let Err(e) = rt.block_on(run(Cli::parse())) {
        eprintln!("{} {e:#}", ui::paint("1;31", "error:"));
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let root = workspace(cli.dir.as_deref())?;
    let data = project_dir(&root)?;
    let sessions = data.join("sessions");
    if let Some(Command::Skill { action }) = &cli.command {
        let dest = config::config_dir().context("no config directory")?.join("skills");
        match action {
            SkillAction::Add { source } => {
                for name in skills::install(source, &dest)? {
                    println!("installed {name}");
                }
            }
            SkillAction::List => {
                for s in skills::with_guides(skills::discover(&skills::roots(&root, config::config_dir().as_deref()))) {
                    let from = if s.builtin.is_some() { "built-in".to_string() } else { s.dir.display().to_string() };
                    println!("{}  {}  {}", s.name, s.description, ui::dim(&from));
                }
            }
            SkillAction::Remove { name } => skills::remove(name, &dest)?,
        }
        return Ok(());
    }
    if let Some(Command::Memory { action }) = &cli.command {
        let m = memory::Memory::new(&config::config_dir().context("no config directory")?);
        match action {
            None if m.entries().is_empty() => println!("nothing remembered yet; {}", ui::dim(&m.path().display().to_string())),
            None => println!("{}{}", m.render(), ui::dim(&m.path().display().to_string())),
            Some(MemoryAction::Rm { n }) => {
                let (k, n) = m.remove(*n)?;
                println!("forgot [{k}] {n}");
            }
            Some(MemoryAction::Clear) => {
                m.clear()?;
                println!("memory cleared");
            }
        }
        return Ok(());
    }
    if let Some(Command::Import { source }) = &cli.command {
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
            Some("latest") => import::discover(&root).into_iter().next().context("no importable session in this workspace")?.path,
            Some(p) => PathBuf::from(p),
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
    if let Some(Command::Sessions { action: Some(SessionAction::Rm { id, all }) }) = &cli.command {
        if *all {
            let n = session::list(&sessions).len();
            std::fs::remove_dir_all(&data).with_context(|| format!("deleting {}", data.display()))?;
            println!("deleted {n} sessions and every snapshot for {}", root.display());
            return Ok(());
        }
        let id = id.as_deref().context("give a session id, or --all")?;
        let path = session::list(&sessions)
            .into_iter()
            .find(|p| p.file_stem().is_some_and(|s| s.to_string_lossy().starts_with(id)))
            .with_context(|| format!("no session {id} in this workspace"))?;
        std::fs::remove_file(&path)?;
        let hex = regex::Regex::new("[0-9a-f]{64}").unwrap();
        let keep: Vec<store::Digest> = session::list(&sessions)
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .flat_map(|t| hex.find_iter(&t).filter_map(|m| store::Digest::parse(m.as_str()).ok()).collect::<Vec<_>>())
            .collect();
        let (files, bytes) = Store::open(&root, &data)?.gc(&keep)?;
        println!(
            "deleted session {} and {files} unused objects ({:.1} MB)",
            path.file_stem().unwrap().to_string_lossy(),
            bytes as f64 / 1e6
        );
        return Ok(());
    }
    if let Some(Command::Sessions { .. }) = cli.command {
        for path in session::list(&sessions) {
            let s = Session::open(&path)?;
            println!("{}  {}  {}", s.id, ui::dim(&session::timestamp(s.created)), s.title().lines().next().unwrap_or(""));
        }
        return Ok(());
    }

    if let Some(Command::Setup) = cli.command {
        return setup::run().await;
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
    let mode = cli.mode.or(cfg.mode).unwrap_or(Mode::Guarded);
    sandbox::full_access(mode == Mode::Full);
    sandbox::set(sandbox::Sandbox {
        enabled: !cli.no_sandbox && cfg.sandbox.unwrap_or(true) && cfg!(any(target_os = "linux", target_os = "macos")),
        network: cfg.network.unwrap_or(false),
    });
    let found = skills::with_guides(skills::discover(&skills::roots(&root, config::config_dir().as_deref())));
    let custom = cfg.custom_prompt()?;
    let replace = cfg.system_prompt_replace.unwrap_or(false);
    let voice = match cfg.personality.as_deref() {
        None | Some("warm") if !replace => prompt::VOICE,
        None | Some("warm" | "plain") => "",
        Some(other) => bail!("personality must be `warm` or `plain`, not `{other}`"),
    };
    let system =
        prompt::system(&root, config::config_dir().as_deref(), custom.as_deref(), replace) + voice + &skills::prompt_section(&found);
    if let Some(Command::Prompt) = cli.command {
        println!("{system}");
        return Ok(());
    }
    let mut provider = cfg.provider(cli.script.as_deref())?;
    if let Some(m) = &cli.model {
        provider.set_model(m);
    }
    let session = if let Some(id) = &cli.resume {
        Session::open(&sessions.join(format!("{id}.jsonl")))?
    } else if cli.resume_last {
        let last = session::list(&sessions).into_iter().next().context("no previous session in this workspace")?;
        Session::open(&last)?
    } else {
        Session::create(&sessions, &root)?
    };
    let store = Store::open(&root, &data)?;
    let settings = Settings {
        system,
        max_tokens: cfg.max_tokens.unwrap_or(32_000),
        thinking: cfg.thinking.filter(|&t| t > 0),
        context: cfg.context.unwrap_or(120_000),
        max_steps: cfg.max_steps.unwrap_or(200),
        check: cli.check.clone().or_else(|| cfg.check.clone()).filter(|c| !c.trim().is_empty()),
        ask_subagents: cfg.subagents.as_deref() != Some("auto"),
    };
    let mut agent = Agent::new(Arc::new(provider), store, session, Policy::new(mode, cfg.allow.clone()), settings);
    agent.memory = config::config_dir().map(|d| memory::Memory::new(&d));
    agent.roles = roles::discover(&roles::roots(&root, config::config_dir().as_deref()));
    if !found.is_empty() {
        agent.tools.add(skills::SkillTool(found));
    }
    if cfg.computer.unwrap_or(false) {
        agent.tools.add(tools::computer::Computer::new());
    }
    if !cfg.mcp.is_empty() {
        let (tools, errors) = mcp::connect(&cfg.mcp, &root).await;
        for e in errors {
            eprintln!("{} {e}", ui::paint("33", "warning:"));
        }
        for t in tools {
            agent.tools.add(t);
        }
    }

    if let Some(Command::Serve { port, lan, rotate, allow_sleep }) = cli.command {
        let dir = config::config_dir().context("no config directory")?;
        let token = serve::token(&dir, rotate)?;
        let local = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.with_context(|| format!("binding 127.0.0.1:{port}"))?;
        println!("Eviq is listening. Open http://127.0.0.1:{port}/#token={token}");
        let lan = match lan {
            false => None,
            true => {
                let tls = serve::tls(&dir, rotate)?;
                let lan_port = port.checked_add(1).context("--port is too high for --lan")?;
                let listener =
                    tokio::net::TcpListener::bind(("0.0.0.0", lan_port)).await.with_context(|| format!("binding 0.0.0.0:{lan_port}"))?;
                let ip = serve::lan_ip().context("no network address found for --lan")?;
                let link = format!("eviq://pair?v=1&h={ip}&p={lan_port}&f={}&t={token}", tls.fingerprint);
                println!("Other devices: TLS on {ip}:{lan_port}, certificate SHA-256 {}", tls.fingerprint);
                println!("Pairing link (contains the token): {link}");
                let code = match (ip, base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &tls.fingerprint)) {
                    (std::net::IpAddr::V4(v4), Ok(fp)) => {
                        let token_bytes: Option<Vec<u8>> =
                            (0..token.len()).step_by(2).map(|i| u8::from_str_radix(token.get(i..i + 2)?, 16).ok()).collect();
                        match (<[u8; 32]>::try_from(fp.as_slice()), token_bytes.as_deref().map(<[u8; 32]>::try_from)) {
                            (Ok(fp), Some(Ok(t))) => Some(
                                paircode::encode(&paircode::payload(v4, lan_port, &fp, &t))
                                    .iter()
                                    .map(|b| format!("{b:02x}"))
                                    .collect::<String>(),
                            ),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                Some((listener, tls.acceptor, serde_json::json!({"link": link, "code": code})))
            }
        };
        let _awake = match allow_sleep {
            true => None,
            false => {
                let helper = serve::stay_awake();
                println!(
                    "{}",
                    match helper {
                        Some(_) => "Keeping this machine awake while serving; the display can still turn off.",
                        None => "Could not keep this machine awake here; it may sleep and drop connections.",
                    }
                );
                helper
            }
        };
        let info = serde_json::json!({"workspace": root.display().to_string(), "mode": format!("{mode:?}").to_lowercase()});
        return serve::run(agent, local, lan, token, info).await;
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
        if host.open {
            println!();
        }
        return result;
    }
    repl::run(agent, cli.prompt).await
}

/// Headless race: adopts the best attempt if it passed the check (or, with no check, finished cleanly).
async fn race(agent: &mut Agent, n: usize, prompt: &str, max: bool, cancel: &cancel::Cancel, host: &mut ui::Headless) -> Result<()> {
    let show = |a: &race::Attempt| {
        let check = a.check.map_or("no check", |ok| if ok { "check passed" } else { "check failed" });
        eprintln!(
            "attempt {}: {check}, {} files +{} -{}{}",
            a.n,
            a.changes.len(),
            a.added,
            a.removed,
            a.error.as_deref().map(|e| format!(", {e}")).unwrap_or_default()
        );
    };
    let attempts = race::run(agent, n, prompt, max, cancel, &show).await?;
    let best = attempts.first().filter(|a| a.error.is_none() && a.check != Some(false) && !a.changes.is_empty());
    let Some(a) = best else { bail!("no attempt succeeded; the workspace is unchanged") };
    let root = agent.root().to_path_buf();
    agent.adopt(prompt, &a.report, || race::apply(a, &root), host)?;
    eprintln!("adopted attempt {}", a.n);
    println!("{}", a.report);
    Ok(())
}
