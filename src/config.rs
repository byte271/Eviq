//! User configuration. Read only from the user's own config directory and environment, never from
//! the workspace, so a cloned repository cannot redirect your API traffic or loosen permissions.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::policy::Mode;
use crate::provider::{Anthropic, Auth, OpenAi, Provider, Responses, Script, http};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// `anthropic`, `openai` (any OpenAI-compatible endpoint), `chatgpt` (ChatGPT plan, after
    /// `eviq login`), or a name from `PRESETS`.
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    /// Name of the environment variable holding the API key.
    pub api_key_env: Option<String>,
    /// Additional parent environment variable names to pass to tools.
    #[serde(default)]
    pub tool_env_allow: Vec<String>,
    pub mode: Option<Mode>,
    /// Seconds to wait for manual browser verification in the desktop Live view (1–900).
    pub captcha_timeout_secs: Option<u64>,
    /// Extra system instructions, inline or `@path`. Appended to Eviq's prompt, or replaces it
    /// when `system_prompt_replace = true`.
    pub system_prompt: Option<String>,
    pub system_prompt_replace: Option<bool>,
    /// `warm` (default): natural tone with occasional light humor. `plain`: strictly matter-of-fact.
    pub personality: Option<String>,
    /// Command prefixes that never ask, e.g. `["cargo test", "npm run"]`.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Extended-thinking budget in tokens (Anthropic); 0 disables it.
    pub thinking: Option<u32>,
    /// Reasoning effort: `low`, `medium`, `high` (default for current Claude models), `xhigh` or
    /// `max`; Eviq translates the level into each provider's supported form.
    #[serde(alias = "reasoning_effort")]
    pub effort: Option<String>,
    /// OpenAI wire protocol: `responses` (default on api.openai.com) or `chat` (Chat Completions,
    /// the default everywhere else).
    pub api: Option<String>,
    pub max_tokens: Option<u32>,
    /// Token budget for conversation history before folding starts.
    pub context: Option<usize>,
    /// Cap the history-folding window; unset defaults to 160,000 for hosted providers, and 0 disables the cap.
    pub working_context: Option<usize>,
    pub max_steps: Option<usize>,
    /// Command run after every step that changes files; failures are fed back to the model.
    pub check: Option<String>,
    /// Confine commands to writing the workspace, temp and cache directories (default true).
    pub sandbox: Option<bool>,
    /// Let sandboxed commands use the network without asking per call (default false).
    pub network: Option<bool>,
    /// Enable the isolated Linux computer tool. Off by default.
    pub computer: Option<bool>,
    /// Save isolated computer screenshots in the local action timeline. Off by default.
    pub computer_picture: Option<bool>,
    /// Absolute executable paths for applications allowed in the isolated computer session.
    #[serde(default)]
    pub computer_apps: std::collections::BTreeMap<String, PathBuf>,
    /// `ask` (default) asks before each subagent starts; `auto` starts them without asking.
    pub subagents: Option<String>,
    /// Sampling temperature; small-model mode defaults to 0.2 when unset.
    pub temperature: Option<f32>,
    /// Force the compact small-model protocol on/off; by default it is on for local endpoints.
    pub small_model: Option<bool>,
    /// MCP servers by name, using stdio or managed Streamable HTTP.
    #[serde(default)]
    pub mcp: std::collections::BTreeMap<String, crate::mcp::ServerConfig>,
    /// A fast, cheap model on the same endpoint (e.g. `claude-haiku-5-5`) that answers simple
    /// questions and suggests habits for you to confirm.
    pub scout: Option<String>,
    /// Send simple questions to the scout (default true when a scout is set).
    pub route: Option<bool>,
    /// Keybindings by action, e.g. `send_now = "ctrl+s"`; `/keys` lists the actions.
    #[serde(default)]
    pub keys: std::collections::BTreeMap<String, Keys>,
    /// Your commands at moments in a task: `[[hooks]]` with `on` and `run` (see `hook.rs`).
    #[serde(default)]
    pub hooks: Vec<crate::hook::Hook>,
    /// Act on `eviq!` and `eviq?` comments saved in any editor (default true).
    pub watch: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Keys {
    One(String),
    Many(Vec<String>),
}

impl Config {
    pub fn key_map(&self) -> std::collections::BTreeMap<String, Vec<String>> {
        self.keys
            .iter()
            .map(|(k, v)| {
                let v = match v {
                    Keys::One(s) => vec![s.clone()],
                    Keys::Many(v) => v.clone(),
                };
                (k.clone(), v)
            })
            .collect()
    }
}

/// The Claude model used when none is configured.
pub const DEFAULT_CLAUDE: &str = "claude-opus-5-5";

const OPENAI: &str = "https://api.openai.com/v1";

pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("EVIQ_CONFIG_DIR").map(PathBuf::from).or_else(|| dirs::config_dir().map(|d| d.join("eviq")))
}

pub fn data_dir() -> Result<PathBuf> {
    std::env::var_os("EVIQ_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|d| d.join("eviq")))
        .context("no data directory; set EVIQ_DATA_DIR")
}

/// OpenAI-compatible services selectable by name as `provider`: id, base URL, key variable.
/// Each base URL was checked to answer `GET /models`.
pub const PRESETS: [(&str, &str, &str); 17] = [
    ("meta", "https://api.meta.ai/v1", "MODEL_API_KEY"),
    ("tokenrouter", "https://api.tokenrouter.com/v1", "TOKENROUTER_API_KEY"),
    ("openrouter", "https://openrouter.ai/api/v1", "OPENROUTER_API_KEY"),
    ("gemini", "https://generativelanguage.googleapis.com/v1beta/openai", "GEMINI_API_KEY"),
    ("deepseek", "https://api.deepseek.com/v1", "DEEPSEEK_API_KEY"),
    ("groq", "https://api.groq.com/openai/v1", "GROQ_API_KEY"),
    ("mistral", "https://api.mistral.ai/v1", "MISTRAL_API_KEY"),
    ("xai", "https://api.x.ai/v1", "XAI_API_KEY"),
    ("together", "https://api.together.xyz/v1", "TOGETHER_API_KEY"),
    ("fireworks", "https://api.fireworks.ai/inference/v1", "FIREWORKS_API_KEY"),
    ("cerebras", "https://api.cerebras.ai/v1", "CEREBRAS_API_KEY"),
    ("moonshot", "https://api.moonshot.ai/v1", "MOONSHOT_API_KEY"),
    ("qwen", "https://dashscope-intl.aliyuncs.com/compatible-mode/v1", "DASHSCOPE_API_KEY"),
    ("zai", "https://api.z.ai/api/paas/v4", "ZAI_API_KEY"),
    ("minimax", "https://api.minimax.io/v1", "MINIMAX_API_KEY"),
    ("nvidia", "https://integrate.api.nvidia.com/v1", "NVIDIA_API_KEY"),
    ("huggingface", "https://router.huggingface.co/v1", "HF_TOKEN"),
];

/// Claude keys and Anthropic-protocol endpoints (Anthropic, and `/anthropic` routes offered by
/// other vendors) are recognizable before any request is made.
fn speaks_anthropic(key: Option<&str>, base: Option<&str>) -> bool {
    key.is_some_and(|k| k.starts_with("sk-ant-")) || base.is_some_and(|b| b.contains("anthropic"))
}

impl Config {
    /// The configured `system_prompt` text, reading `@path` (relative to the config directory).
    pub fn custom_prompt(&self) -> Result<Option<String>> {
        let Some(p) = &self.system_prompt else { return Ok(None) };
        let Some(path) = p.strip_prefix('@') else { return Ok(Some(p.clone())) };
        let path = config_dir().map_or_else(|| PathBuf::from(path), |d| d.join(path));
        Ok(Some(fs::read_to_string(&path).with_context(|| format!("system_prompt: reading {}", path.display()))?))
    }

    pub fn load() -> Result<Self> {
        let Some(path) = config_dir().map(|d| d.join("config.toml")) else { return Ok(Self::default()) };
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn provider(&self, script: Option<&std::path::Path>) -> Result<Provider> {
        if let Some(path) = script {
            return Ok(Provider::Script(Script::load(path)?));
        }
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let kind = env("EVIQ_PROVIDER").or_else(|| self.provider.clone()).or_else(|| {
            if env("ANTHROPIC_API_KEY").is_some() {
                Some("anthropic".into())
            } else if env("OPENAI_API_KEY").is_some() || self.base_url.is_some() {
                Some("openai".into())
            } else if env("MODEL_API_KEY").is_some() {
                Some("meta".into())
            } else {
                None
            }
        });
        let key = |default: &str| env("EVIQ_API_KEY").or_else(|| env(self.api_key_env.as_deref().unwrap_or(default)));
        let model = env("EVIQ_MODEL").or_else(|| self.model.clone());
        let base = env("EVIQ_BASE_URL").or_else(|| self.base_url.clone());
        let kind = match kind.as_deref() {
            Some("openai") if speaks_anthropic(key("OPENAI_API_KEY").as_deref(), base.as_deref()) => Some("anthropic".into()),
            _ => kind,
        };
        match kind.as_deref() {
            Some("anthropic") => Ok(Provider::Anthropic(Anthropic {
                http: http(),
                base: base.unwrap_or_else(|| "https://api.anthropic.com".into()),
                key: key("ANTHROPIC_API_KEY")
                    .or_else(|| crate::setup::stored_key("anthropic"))
                    .context("no Anthropic key; run `eviq setup` or set ANTHROPIC_API_KEY")?,
                model: model.unwrap_or_else(|| DEFAULT_CLAUDE.into()),
                effort: self.effort.clone(),
            })),
            Some("openai") => {
                let base = base.unwrap_or_else(|| OPENAI.into());
                let key = key("OPENAI_API_KEY").or_else(|| crate::setup::stored_key("openai"));
                let model = model.unwrap_or_else(|| "gpt-5".into());
                let responses = match self.api.as_deref() {
                    Some("responses") => true,
                    Some("chat") => false,
                    Some(other) => bail!("api must be `responses` or `chat`, not `{other}`"),
                    None => base.trim_end_matches('/') == OPENAI || base.trim_end_matches('/') == "https://api.meta.ai/v1",
                };
                match (responses, key) {
                    (true, Some(k)) => {
                        Ok(Provider::Responses(Responses { http: http(), base, model, effort: self.effort.clone(), auth: Auth::Key(k) }))
                    }
                    (_, key) => Ok(Provider::OpenAi(OpenAi { http: http(), base, key, model, effort: self.effort.clone() })),
                }
            }
            Some("meta") => {
                let base = base.unwrap_or_else(|| "https://api.meta.ai/v1".into());
                let key = key("MODEL_API_KEY")
                    .or_else(|| crate::setup::stored_key("meta"))
                    .context("no Meta Model API key; run `eviq setup` or set MODEL_API_KEY")?;
                let model = model.unwrap_or_else(|| "muse-ember-1.1".into());
                let responses = match self.api.as_deref() {
                    Some("responses") => true,
                    Some("chat") => false,
                    Some(other) => bail!("api must be `responses` or `chat`, not `{other}`"),
                    None => true,
                };
                if responses {
                    Ok(Provider::Responses(Responses { http: http(), base, model, effort: self.effort.clone(), auth: Auth::Key(key) }))
                } else {
                    Ok(Provider::OpenAi(OpenAi { http: http(), base, key: Some(key), model, effort: self.effort.clone() }))
                }
            }
            Some("chatgpt") => Ok(Provider::Responses(Responses {
                http: http(),
                base: crate::chatgpt::API.into(),
                model: model.context("set a model for chatgpt: `eviq login` picks one")?,
                effort: self.effort.clone(),
                auth: Auth::ChatGpt,
            })),
            Some(id) => {
                let Some(&(_, url, var)) = PRESETS.iter().find(|p| p.0 == id) else {
                    let ids: Vec<&str> = PRESETS.iter().map(|p| p.0).collect();
                    bail!("unknown provider `{id}`; use anthropic, openai, chatgpt or one of: {}", ids.join(", "))
                };
                Ok(Provider::OpenAi(OpenAi {
                    http: http(),
                    base: base.unwrap_or_else(|| url.into()),
                    key: Some(
                        key(var)
                            .or_else(|| crate::setup::stored_key(id))
                            .with_context(|| format!("no {id} key; run `eviq setup` or set {var}"))?,
                    ),
                    model: model.with_context(|| format!("set a model for {id}: `eviq setup`, EVIQ_MODEL, or `model` in config.toml"))?,
                    effort: self.effort.clone(),
                }))
            }
            None => bail!(
                "no model provider configured.\n  Run `eviq setup`, or set ANTHROPIC_API_KEY or OPENAI_API_KEY, or for a local model:\n    EVIQ_PROVIDER=openai EVIQ_BASE_URL=http://localhost:11434/v1 EVIQ_MODEL=qwen3-coder eviq"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn working_context_config_accepts_zero_nonzero_and_absent() {
        assert_eq!(toml::from_str::<Config>("working_context = 0").unwrap().working_context, Some(0));
        assert_eq!(toml::from_str::<Config>("working_context = 100000").unwrap().working_context, Some(100_000));
        assert_eq!(toml::from_str::<Config>("").unwrap().working_context, None);
    }
}
