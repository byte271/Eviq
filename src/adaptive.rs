//! Model fingerprints and the runtime profile Eviq builds from them.
//!
//! A fingerprint starts with facts (provider, endpoint, server metadata) and fills gaps with
//! conservative name-based inference. The profile it produces is deliberately small: each field
//! changes real behavior, so adaptation stays measurable instead of becoming prompt decoration.

use crate::message::{Delta, Message, Request, Stop, ToolSpec};
use crate::provider::{Capability, Provider};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Claude,
    Gpt,
    Deepseek,
    Muse,
    Moonshot,
    Hermes,
    Qwen,
    Llama,
    Mistral,
    Gemini,
    Generic,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Claude => "claude",
            Family::Gpt => "gpt",
            Family::Deepseek => "deepseek",
            Family::Muse => "muse",
            Family::Moonshot => "moonshot",
            Family::Hermes => "hermes",
            Family::Qwen => "qwen",
            Family::Llama => "llama",
            Family::Mistral => "mistral",
            Family::Gemini => "gemini",
            Family::Generic => "generic",
        }
    }
}

/// The tool/protocol contract Eviq offers the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interface {
    /// Full tool schemas and normal multi-tool orchestration.
    NativeFull,
    /// Native tools, but shorter generation and tighter evidence requirements for cost-sensitive models.
    NativeCompact,
    /// Models that advertise tools but are not reliable enough for unconstrained multi-action turns.
    HybridCompact,
    /// Plain one-action protocol for small, quantized or narrow-context local models.
    PlainAction,
}

impl Interface {
    pub fn name(self) -> &'static str {
        match self {
            Interface::NativeFull => "native-full",
            Interface::NativeCompact => "native-compact",
            Interface::HybridCompact => "hybrid-compact",
            Interface::PlainAction => "plain-action",
        }
    }

    /// Whether the existing compact recovery harness should be active for this interface.
    pub fn compact(self) -> bool {
        matches!(self, Interface::HybridCompact | Interface::PlainAction)
    }
}

#[derive(Clone, Debug)]
pub struct Fingerprint {
    pub provider: String,
    pub model: String,
    pub family: Family,
    pub local: bool,
    pub context: Option<usize>,
    pub max_output: Option<u32>,
    pub native_tools: Option<bool>,
    /// Whether a live behavioral probe produced exactly one clean native tool call.
    pub behavioral_native_tools: Option<bool>,
    pub quantization: Option<String>,
    pub parameter_b: Option<f64>,
    pub reasoning: bool,
    pub coder: bool,
    pub confidence: u8,
    pub evidence: Vec<String>,
}

impl Fingerprint {
    /// Builds the best available fingerprint. Facts from a server probe always beat name inference;
    /// name inference is marked as such so later behavior can be benchmarked against confidence.
    pub fn detect(provider: &Provider, capability: Option<&Capability>) -> Self {
        let model = provider.model_name().unwrap_or("model").to_string();
        let label = provider.label();
        let local = provider.is_local();
        let server_family = capability.and_then(|c| c.family.as_deref()).unwrap_or("").to_ascii_lowercase();
        let template = capability.and_then(|c| c.template.as_deref()).unwrap_or("").to_ascii_lowercase();
        let haystack = format!("{} {} {} {}", label.to_ascii_lowercase(), model.to_ascii_lowercase(), server_family, template);
        let mut evidence = vec![format!("provider label `{label}`")];
        if local {
            evidence.push("local endpoint".into());
        }

        let mut family = Family::Generic;
        let mut confidence = if local { 35 } else { 55 };
        for (needle, f) in [
            ("deepseek", Family::Deepseek),
            ("hermes", Family::Hermes),
            ("qwen", Family::Qwen),
            ("claude", Family::Claude),
            ("muse", Family::Muse),
            ("kimi", Family::Moonshot),
            ("moonshot", Family::Moonshot),
            ("gpt", Family::Gpt),
            ("llama", Family::Llama),
            ("mistral", Family::Mistral),
            ("mixtral", Family::Mistral),
            ("devstral", Family::Mistral),
            ("gemini", Family::Gemini),
        ] {
            if haystack.contains(needle) {
                family = f;
                confidence = if local { 70 } else { 85 };
                evidence.push(format!("model family marker `{needle}`"));
                break;
            }
        }

        let parameter_b = parameter_b(&model).or_else(|| capability.and_then(|c| c.parameter_size.as_deref()).and_then(parameter_b));
        if let Some(p) = parameter_b {
            evidence.push(format!("parameter size {p}B"));
        }
        if let Some(f) = capability.and_then(|c| c.family.as_deref()) {
            evidence.push(format!("server architecture `{f}`"));
        }
        if !template.is_empty() {
            evidence.push("server chat template".into());
        }
        if let Some(q) = capability.and_then(|c| c.quantization.clone()) {
            evidence.push(format!("quantization {q}"));
        }
        if let Some(c) = capability.and_then(|c| c.context) {
            evidence.push(format!("server context {c}"));
        }

        let server_thinking = capability.and_then(|c| c.thinking) == Some(true);
        let reasoning = server_thinking
            || haystack.contains("deepseek-r1")
            || haystack.contains("deepseek-v4")
            || haystack.contains("-r1")
            || haystack.contains("reasoning")
            || haystack.contains("muse-")
            || haystack.contains("kimi-k3")
            || haystack.contains("o1")
            || haystack.contains("o3")
            || haystack.contains("o4")
            || haystack.contains("gpt-5");
        let coder = haystack.contains("coder")
            || haystack.contains("code")
            || matches!(family, Family::Muse)
            || matches!(family, Family::Hermes | Family::Qwen) && local;
        if reasoning {
            evidence.push(if server_thinking { "server-reported thinking support".into() } else { "reasoning-model marker".into() });
        }
        if coder {
            evidence.push("coding-model marker".into());
        }

        Self {
            provider: label,
            model,
            family,
            local,
            context: capability.and_then(|c| c.context).or_else(|| infer_context(&haystack, local)),
            max_output: capability.and_then(|c| c.max_output),
            native_tools: capability
                .and_then(|c| c.native_tools)
                .or(if template.contains("tool") { Some(true) } else { None })
                .or(if local { None } else { Some(true) }),
            behavioral_native_tools: None,
            quantization: capability.and_then(|c| c.quantization.clone()),
            parameter_b,
            reasoning,
            coder,
            confidence,
            evidence,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct BehaviorProbe {
    tool_call: bool,
    clean: bool,
    output_tokens: u64,
    latency_ms: u64,
    unix: u64,
}

fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn behavior_path(config_dir: Option<&std::path::Path>, provider: &Provider, capability: Option<&Capability>) -> Option<std::path::PathBuf> {
    let dir = config_dir?;
    let model = provider.model_name()?;
    let mut key = format!("v6\0{}\0{}\0{}", provider.endpoint(), provider.label(), model);
    if let Some(c) = capability {
        key.push_str(&format!(
            "\0{}\0{}\0{}",
            c.quantization.as_deref().unwrap_or(""),
            c.parameter_size.as_deref().unwrap_or(""),
            c.template.as_deref().unwrap_or("")
        ));
    }
    let hash = blake3::hash(key.as_bytes()).to_hex().to_string();
    Some(dir.join("behavior").join(format!("{hash}.json")))
}

fn read_behavior(path: &std::path::Path) -> Option<BehaviorProbe> {
    let text = std::fs::read_to_string(path).ok()?;
    let probe: BehaviorProbe = serde_json::from_str(&text).ok()?;
    (now_unix().saturating_sub(probe.unix) < 7 * 24 * 60 * 60).then_some(probe)
}

/// Reads a previously completed behavioral probe without paying startup latency.
pub fn cached_native_tool_behavior(
    provider: &Provider,
    capability: Option<&Capability>,
    config_dir: Option<&std::path::Path>,
) -> Option<bool> {
    let path = behavior_path(config_dir, provider, capability)?;
    let probe = read_behavior(&path)?;
    Some(probe.tool_call && probe.clean)
}

/// Runs one cached canary repair to distinguish server-advertised tools from behavior the model
/// actually produces in a coding-repair context. Only completed probes are cached: a cold-model
/// timeout is infrastructure state, not evidence about the model.
pub async fn probe_native_tool_behavior(
    provider: &Provider,
    capability: Option<&Capability>,
    config_dir: Option<&std::path::Path>,
) -> Option<bool> {
    if !provider.is_local() || capability.and_then(|c| c.native_tools) != Some(true) {
        return None;
    }
    let path = behavior_path(config_dir, provider, capability);
    if let Some(probe) = path.as_deref().and_then(read_behavior) {
        return Some(probe.tool_call && probe.clean);
    }
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "path": {"type": "string"},
            "start_anchor": {"type": "string"},
            "end_anchor": {"type": "string"},
            "text": {"type": "string"}
        },
        "required": ["path", "start_anchor", "end_anchor", "text"]
    });
    let tools = vec![ToolSpec { name: "edit".into(), description: "Replace one inclusive anchored line range in a file.".into(), schema }];
    let req = Request {
        system: "You are being fingerprinted for coding-agent tool behavior. Use exactly one native tool call and no prose.".into(),
        messages: vec![Message::user_text(
            "The project check fails. In `src/calc.py`, line `12:abc|    return left - right` must become `    return left + right`. Use the edit tool exactly once with start_anchor `12:abc`, end_anchor `12:abc`, and the corrected text; do not explain.",
        )],
        tools,
        max_tokens: 96,
        thinking_budget: None,
        temperature: Some(0.0),
        require_tool: false,
        stop_at_fence: false,
        server_stop_sentinel: false,
        context_window: capability.and_then(|c| c.context).map(|c| c.min(16_000)),
        response_schema: None,
    };
    let started = std::time::Instant::now();
    let cancel = crate::cancel::Cancel::default();
    let mut native_delta = false;
    let mut sink = |d: Delta| {
        if matches!(d, Delta::ToolStart { .. }) {
            native_delta = true;
        }
    };
    let done = tokio::time::timeout(std::time::Duration::from_secs(12), provider.complete(&req, &mut sink, &cancel)).await.ok()?.ok()?;
    if done.stop == Stop::MaxTokens {
        return None;
    }
    let text = done.message.text();
    let uses: Vec<_> = done.message.tool_uses().collect();
    let probe_anchor = |v: Option<&str>| v.map(|s| s.trim().split('|').next().unwrap_or("").trim().to_string());
    let valid_canary = uses.len() == 1
        && uses[0].1 == "edit"
        && uses[0].2.get("path").and_then(serde_json::Value::as_str) == Some("src/calc.py")
        && probe_anchor(uses[0].2.get("start_anchor").and_then(serde_json::Value::as_str)).as_deref() == Some("12:abc")
        && probe_anchor(uses[0].2.get("end_anchor").and_then(serde_json::Value::as_str)).as_deref() == Some("12:abc")
        && uses[0].2.get("text").and_then(serde_json::Value::as_str).map(str::trim_start) == Some("return left + right");
    let probe = BehaviorProbe {
        tool_call: native_delta && valid_canary,
        clean: text.trim().is_empty(),
        output_tokens: done.usage.output,
        latency_ms: started.elapsed().as_millis() as u64,
        unix: now_unix(),
    };
    if let Some(path) = path
        && let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_ok()
        && let Ok(json) = serde_json::to_string(&probe)
    {
        let _ = std::fs::write(path, json);
    }
    Some(probe.tool_call && probe.clean)
}

#[derive(Clone, Debug)]
pub struct RuntimeProfile {
    pub interface: Interface,
    pub small_model: bool,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
    pub context: usize,
    pub max_steps: usize,
    pub use_voice: bool,
    pub scout_allowed: bool,
    pub rationale: Vec<String>,
}

impl RuntimeProfile {
    /// Converts a fingerprint into concrete execution settings. Explicit user configuration is
    /// applied by the caller after this construction, so it always wins over inference.
    pub fn build(fp: &Fingerprint, provider_default_max_tokens: u32, forced_small: Option<bool>) -> Self {
        let quant_bits = fp.quantization.as_deref().and_then(quant_bits);
        let tiny_params = fp.parameter_b.is_some_and(|p| p < 8.0);
        let small_params = fp.parameter_b.is_some_and(|p| p < 20.0);
        let narrow_context = fp.context.is_some_and(|c| c <= 32_768);
        let very_narrow_context = fp.context.is_some_and(|c| c <= 16_384);
        let weak_quant = quant_bits.is_some_and(|b| b <= 3.5);
        let tools_behaviorally_rejected = fp.behavioral_native_tools == Some(false);
        let mut rationale = Vec::new();

        let interface = if let Some(small) = forced_small {
            rationale.push(format!("explicit small_model override `{small}`"));
            if small { Interface::PlainAction } else { Interface::NativeFull }
        } else if !fp.local {
            if fp.family == Family::Deepseek || fp.family == Family::Gemini || fp.model.contains("haiku") || fp.model.contains("mini") {
                rationale.push(if fp.reasoning {
                    "cost-sensitive hosted reasoning model".into()
                } else {
                    "cost-sensitive hosted model".into()
                });
                Interface::NativeCompact
            } else {
                rationale.push("hosted model with native tools".into());
                Interface::NativeFull
            }
        } else if fp.family == Family::Hermes
            && fp.native_tools == Some(true)
            && !tools_behaviorally_rejected
            && fp.context.is_some_and(|c| c >= 65_536)
            && !weak_quant
            && !tiny_params
        {
            rationale.push("Hermes tool-use tuning with server-reported native tools and broad context".into());
            Interface::HybridCompact
        } else if fp.native_tools == Some(true)
            && !tools_behaviorally_rejected
            && fp.coder
            && fp.parameter_b.is_some_and(|p| p >= 20.0)
            && fp.context.is_some_and(|c| c >= 8_192)
            && !weak_quant
        {
            rationale.push("local coding model with server-reported native tools".into());
            Interface::HybridCompact
        } else if very_narrow_context || weak_quant || tiny_params {
            rationale.push("narrow context, low quantization, or very small parameter count".into());
            Interface::PlainAction
        } else if narrow_context || small_params || fp.native_tools == Some(false) {
            rationale.push("small local model or unreliable/absent native tools".into());
            Interface::PlainAction
        } else if fp.native_tools == Some(true) && !tools_behaviorally_rejected && fp.context.is_some_and(|c| c >= 65_536) && !small_params
        {
            rationale.push("large local coding model with server-reported native tools".into());
            Interface::HybridCompact
        } else {
            rationale.push("uncertain local capability; conservative compact protocol".into());
            Interface::PlainAction
        };

        let compact = interface.compact();
        let full_context_cap = if matches!(fp.family, Family::Muse | Family::Gemini | Family::Moonshot) { 768_000 } else { 160_000 };
        let context = if fp.local {
            fp.context.unwrap_or(16_000).min(if compact { 32_768 } else { full_context_cap })
        } else if compact {
            fp.context.map_or(16_000, |c| (c * 3 / 4).clamp(2_048, 16_000))
        } else if interface == Interface::NativeCompact {
            fp.context.map_or(96_000, |c| (c * 3 / 4).clamp(32_000, 96_000))
        } else {
            fp.context.map_or(120_000, |c| (c * 3 / 4).clamp(32_000, full_context_cap))
        };
        let max_tokens = if fp.local {
            let headroom = u32::try_from(context / 4).unwrap_or(u32::MAX).max(1);
            fp.max_output.unwrap_or(provider_default_max_tokens).min(headroom)
        } else if compact {
            512
        } else if fp.reasoning {
            fp.max_output.unwrap_or(32_768).min(65_536)
        } else if interface == Interface::NativeCompact {
            provider_default_max_tokens.min(8_192)
        } else {
            provider_default_max_tokens
        };
        let max_steps = if compact {
            60
        } else if interface == Interface::NativeCompact {
            120
        } else {
            200
        };

        Self {
            interface,
            small_model: compact,
            max_tokens,
            temperature: compact.then_some(if fp.coder { 0.1 } else { 0.2 }),
            context,
            max_steps,
            use_voice: !compact,
            scout_allowed: !compact,
            rationale,
        }
    }

    pub fn describe(&self, fp: &Fingerprint) -> String {
        format!(
            "{} family {}, interface {}, confidence {}%, context {}, max output {}, evidence: {}; rationale: {}",
            fp.provider,
            fp.family.name(),
            self.interface.name(),
            fp.confidence,
            self.context,
            self.max_tokens,
            fp.evidence.join("; "),
            self.rationale.join("; ")
        )
    }
}

pub(crate) fn parameter_b(text: &str) -> Option<f64> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut best = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if i < bytes.len()
                && bytes[i] == b'b'
                && (i + 1 == bytes.len() || !bytes[i + 1].is_ascii_alphabetic())
                && let Ok(n) = lower[start..i].parse::<f64>()
                && (0.1..=2000.0).contains(&n)
            {
                best = Some(best.map_or(n, |old: f64| old.max(n)));
            }
        } else {
            i += 1;
        }
    }
    best
}

fn quant_bits(q: &str) -> Option<f64> {
    let q = q.to_ascii_lowercase();
    for prefix in ["q", "iq"] {
        if let Some(rest) = q.strip_prefix(prefix) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            if let Ok(bits) = digits.parse::<f64>() {
                return Some(bits);
            }
        }
    }
    if let Some(rest) = q.strip_prefix('f') {
        rest.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<f64>().ok()
    } else {
        None
    }
}

fn infer_context(haystack: &str, local: bool) -> Option<usize> {
    if haystack.contains("claude") {
        Some(200_000)
    } else if haystack.contains("gpt-5") {
        Some(400_000)
    } else if haystack.contains("deepseek") {
        Some(128_000)
    } else if haystack.contains("muse-") || haystack.contains("kimi-k3.1") {
        Some(1_048_576)
    } else if haystack.contains("gemini") {
        Some(1_000_000)
    } else if local {
        None
    } else {
        Some(128_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_sizes_are_extracted() {
        assert_eq!(parameter_b("qwen3-coder-30b-a3b"), Some(30.0));
        assert_eq!(parameter_b("hermes-3-llama-3.1-8b"), Some(8.0));
        assert_eq!(parameter_b("claude-opus-5-5"), None);
    }

    #[test]
    fn quantization_is_compared_by_bits() {
        assert_eq!(quant_bits("Q4_K_M"), Some(4.0));
        assert_eq!(quant_bits("IQ2_XXS"), Some(2.0));
        assert_eq!(quant_bits("F16"), Some(16.0));
    }

    #[test]
    fn forced_small_wins() {
        let fp = Fingerprint {
            provider: "openai/test".into(),
            model: "test".into(),
            family: Family::Generic,
            local: false,
            context: Some(200_000),
            max_output: None,
            native_tools: Some(true),
            behavioral_native_tools: None,
            quantization: None,
            parameter_b: None,
            reasoning: false,
            coder: false,
            confidence: 50,
            evidence: vec![],
        };
        let p = RuntimeProfile::build(&fp, 16_000, Some(true));
        assert_eq!(p.interface, Interface::PlainAction);
        assert!(p.small_model);
    }
    fn openai(model: &str, base: &str) -> crate::provider::Provider {
        crate::provider::Provider::OpenAi(crate::provider::OpenAi {
            http: reqwest::Client::new(),
            base: base.into(),
            key: None,
            model: model.into(),
            effort: None,
        })
    }

    #[test]
    fn hosted_deepseek_is_cost_controlled_native() {
        let p = openai("deepseek-chat", "https://api.deepseek.com/v1");
        let fp = Fingerprint::detect(&p, None);
        let runtime = RuntimeProfile::build(&fp, 8_000, None);
        assert_eq!(fp.family, Family::Deepseek);
        assert_eq!(runtime.interface, Interface::NativeCompact);
        assert!(!runtime.small_model);
    }

    #[test]
    fn deepseek_v41_flash_is_treated_as_a_reasoning_model() {
        let p = openai("deepseek/deepseek-v4.1-flash-1017-free", "https://api.tokenrouter.com/v1");
        let fp = Fingerprint::detect(&p, None);
        assert_eq!(fp.family, Family::Deepseek);
        assert!(fp.reasoning);
    }

    #[test]
    fn muse_ember_uses_native_tools_and_its_full_long_context() {
        let p = openai("muse-ember-1.1", "https://api.meta.ai/v1");
        let fp = Fingerprint::detect(&p, None);
        let runtime = RuntimeProfile::build(&fp, 32_000, None);
        assert_eq!(fp.family, Family::Muse);
        assert_eq!(fp.context, Some(1_048_576));
        assert!(fp.reasoning);
        assert!(fp.coder);
        assert_eq!(runtime.interface, Interface::NativeFull);
        assert_eq!(runtime.context, 768_000);
        assert_eq!(runtime.max_tokens, 32_768);
    }

    #[test]
    fn hosted_reasoning_output_budget_uses_known_limit_or_bounded_default() {
        let provider = openai("muse-ember-1.1", "https://api.meta.ai/v1");
        let facts = crate::provider::Capability { max_output: Some(24_576), ..Default::default() };
        let fp = Fingerprint::detect(&provider, Some(&facts));
        assert_eq!(RuntimeProfile::build(&fp, 4_096, None).max_tokens, 24_576);

        let facts = crate::provider::Capability { max_output: Some(80_000), ..Default::default() };
        let fp = Fingerprint::detect(&provider, Some(&facts));
        assert_eq!(RuntimeProfile::build(&fp, 4_096, None).max_tokens, 65_536);
    }

    #[test]
    fn hosted_nonreasoning_output_budget_keeps_provider_default() {
        let provider = openai("ordinary-coder", "https://api.example.com/v1");
        let fp = Fingerprint::detect(&provider, None);
        assert!(!fp.reasoning);
        assert_eq!(RuntimeProfile::build(&fp, 12_000, None).max_tokens, 12_000);
    }

    #[test]
    fn kimi_k31_pro_uses_native_tools_and_server_reported_long_context() {
        let p = openai("moonshotai/kimi-k3.1-pro", "https://integrate.api.nvidia.com/v1");
        let capability = crate::provider::Capability {
            context: Some(1_048_576),
            native_tools: Some(true),
            quantization: None,
            family: Some("moonshotai".into()),
            parameter_size: None,
            template: None,
            thinking: Some(true),
            max_output: None,
        };
        let fp = Fingerprint::detect(&p, Some(&capability));
        let runtime = RuntimeProfile::build(&fp, 32_000, None);
        assert_eq!(fp.family, Family::Moonshot);
        assert!(fp.reasoning);
        assert_eq!(runtime.interface, Interface::NativeFull);
        assert_eq!(runtime.context, 768_000);
    }

    #[test]
    fn tiny_quantized_local_model_uses_plain_action() {
        let p = openai("qwen3-coder-7b", "http://localhost:11434/v1");
        let capability = crate::provider::Capability {
            context: Some(32_768),
            native_tools: Some(true),
            quantization: Some("Q3_K_M".into()),
            family: Some("qwen3".into()),
            parameter_size: Some("7B".into()),
            template: Some("tools".into()),
            thinking: None,
            max_output: None,
        };
        let fp = Fingerprint::detect(&p, Some(&capability));
        let runtime = RuntimeProfile::build(&fp, 4_096, None);
        assert_eq!(fp.parameter_b, Some(7.0));
        assert_eq!(runtime.interface, Interface::PlainAction);
        assert!(runtime.small_model);
    }

    #[test]
    fn small_tool_tuned_hermes_uses_plain_actions() {
        let p = openai("hermes3:3b", "http://localhost:11434/v1");
        let capability = crate::provider::Capability {
            context: Some(131_072),
            native_tools: Some(true),
            quantization: Some("Q4_K_M".into()),
            family: Some("llama".into()),
            parameter_size: Some("3B".into()),
            template: Some("tools".into()),
            thinking: None,
            max_output: None,
        };
        let fp = Fingerprint::detect(&p, Some(&capability));
        let runtime = RuntimeProfile::build(&fp, 4_096, None);
        assert_eq!(fp.family, Family::Hermes);
        assert_eq!(runtime.interface, Interface::PlainAction);
    }

    #[test]
    fn local_coding_model_uses_reported_context_and_output_with_compact_tools() {
        let provider = openai("qwen3-coder-local", "http://localhost:18080/v1");
        let mut facts = crate::provider::Capability {
            context: Some(16_384),
            max_output: Some(2_048),
            parameter_size: Some("30.53B".into()),
            native_tools: Some(true),
            ..Default::default()
        };
        let profile =
            |facts: &crate::provider::Capability| RuntimeProfile::build(&Fingerprint::detect(&provider, Some(facts)), 4_096, None);
        let runtime = profile(&facts);
        assert_eq!(runtime.interface, Interface::HybridCompact);
        assert_eq!(runtime.context, 16_384);
        assert_eq!(runtime.max_tokens, 2_048);
        facts.max_output = None;
        assert_eq!(profile(&facts).max_tokens, 4_096);
    }

    #[test]
    fn large_capable_local_model_uses_hybrid_native_tools() {
        let p = openai("hermes-coder-32b", "http://localhost:11434/v1");
        let capability = crate::provider::Capability {
            context: Some(131_072),
            native_tools: Some(true),
            quantization: Some("Q6_K".into()),
            family: Some("llama".into()),
            parameter_size: Some("32B".into()),
            template: Some("tools".into()),
            thinking: None,
            max_output: None,
        };
        let fp = Fingerprint::detect(&p, Some(&capability));
        let runtime = RuntimeProfile::build(&fp, 4_096, None);
        assert_eq!(fp.family, Family::Hermes);
        assert_eq!(runtime.interface, Interface::HybridCompact);
        assert!(runtime.small_model);
    }
}
