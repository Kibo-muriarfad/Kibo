//! Dynamic model routing, adaptive reasoning, pricing metadata, and execution
//! lifecycle types for Kibo's Agent Orchestrator.
//!
//! Design guarantees:
//! - Manual model and reasoning selections are never silently overridden.
//! - `auto_classify = false` disables heuristic classification completely and
//!   uses the user's `default_complexity`.
//! - `max_escalations = 0` strictly forbids shifting complexity on revision or
//!   retry when callers pass the task's locked initial complexity.
//! - Free models (`$0.00` with [`PricingSource::Manual`]) are distinct from
//!   models with unknown pricing ([`PricingSource::Unknown`]).
//! - Reasoning compatibility is modeled per model with explicit supported levels
//!   and [`ReasoningSupport`] (`Supported`, `Unsupported`, `Unknown`).
//! - `Provider::Custom` configurations are isolated by normalized endpoint
//!   identity (origin + path SHA-256 prefix), never including credentials.

use super::{Provider, providers::Format};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt, fs,
    io::{self, Write},
    path::Path,
};

/// Real-time execution status of an orchestrated goal or job.
///
/// Kept intentionally distinct from persisted `plan::Phase` so a newly created
/// goal waiting for the user to press Send reports [`Self::Ready`], never
/// [`Self::Running`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    #[default]
    Idle,
    Ready,
    Running,
    Verifying,
    AwaitingApproval,
    Paused,
    Blocked,
    Completed,
    Failed,
    Cancelled,
}

impl ExecutionStatus {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Ready => "Ready — press Send",
            Self::Running => "Running",
            Self::Verifying => "Verifying",
            Self::AwaitingApproval => "Waiting approval",
            Self::Paused => "Paused",
            Self::Blocked => "Blocked",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Ready => "Ready",
            Self::Running => "Running",
            Self::Verifying => "Verifying",
            Self::AwaitingApproval => "Approval",
            Self::Paused => "Paused",
            Self::Blocked => "Blocked",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

impl fmt::Display for ExecutionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// The five configurable model assignment roles shown in `Chat / Orchestrator`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelRole {
    Orchestrator,
    Easy,
    Medium,
    Hard,
    Complex,
}

impl ModelRole {
    pub const ALL: [Self; 5] = [
        Self::Orchestrator,
        Self::Easy,
        Self::Medium,
        Self::Hard,
        Self::Complex,
    ];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Orchestrator => "Orchestrator Model",
            Self::Easy => "Easy Model",
            Self::Medium => "Medium Model",
            Self::Hard => "Hard Model",
            Self::Complex => "Complex Model",
        }
    }

    #[must_use]
    pub const fn short_title(self) -> &'static str {
        match self {
            Self::Orchestrator => "Orchestrator",
            Self::Easy => "Easy",
            Self::Medium => "Medium",
            Self::Hard => "Hard",
            Self::Complex => "Complex",
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Orchestrator => "Planning and managing tasks",
            Self::Easy => "Simple and repetitive tasks",
            Self::Medium => "Tasks requiring moderate reasoning",
            Self::Hard => "Multi-step reasoning and difficult tasks",
            Self::Complex => "Tasks requiring deepest reasoning",
        }
    }
}

impl fmt::Display for ModelRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short_title())
    }
}

/// Local complexity tier determined without spending LLM tokens.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TaskComplexity {
    Easy,
    #[default]
    Medium,
    Hard,
    Complex,
}

impl TaskComplexity {
    pub const ALL: [Self; 4] = [Self::Easy, Self::Medium, Self::Hard, Self::Complex];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Easy => "Easy",
            Self::Medium => "Medium",
            Self::Hard => "Hard",
            Self::Complex => "Complex",
        }
    }

    #[must_use]
    pub const fn as_role(self) -> ModelRole {
        match self {
            Self::Easy => ModelRole::Easy,
            Self::Medium => ModelRole::Medium,
            Self::Hard => ModelRole::Hard,
            Self::Complex => ModelRole::Complex,
        }
    }

    #[must_use]
    pub const fn escalate(self) -> Self {
        match self {
            Self::Easy => Self::Medium,
            Self::Medium => Self::Hard,
            Self::Hard | Self::Complex => Self::Complex,
        }
    }
}

impl fmt::Display for TaskComplexity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Execution stage of an orchestrated task attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStage {
    Outline,
    Draft,
    Review,
    Revision,
}

impl TaskStage {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Outline => "Outline",
            Self::Draft => "Draft",
            Self::Review => "Review",
            Self::Revision => "Revision",
        }
    }
}

impl fmt::Display for TaskStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Explicit per-model reasoning parameter compatibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningSupport {
    Supported,
    Unsupported,
    Unknown,
}

impl ReasoningSupport {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Supported => "Supported",
            Self::Unsupported => "Provider default",
            Self::Unknown => "Compatibility unknown",
        }
    }
}

/// Reasoning effort preference for a role. [`Self::Auto`] omits explicit
/// effort unless automatic reasoning adjustment selects one for a supported model.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    #[default]
    Auto,
    Low,
    Medium,
    High,
    Max,
}

impl ReasoningEffort {
    pub const ALL: [Self; 5] = [Self::Auto, Self::Low, Self::Medium, Self::High, Self::Max];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Max => "Max",
        }
    }

    /// API wire value sent to providers that support explicit reasoning effort.
    #[must_use]
    pub const fn as_api_str(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
            Self::Max => Some("max"),
        }
    }

    #[must_use]
    pub const fn for_complexity(complexity: TaskComplexity) -> Self {
        match complexity {
            TaskComplexity::Easy => Self::Low,
            TaskComplexity::Medium => Self::Medium,
            TaskComplexity::Hard => Self::High,
            TaskComplexity::Complex => Self::Max,
        }
    }

    #[must_use]
    pub const fn escalate(self) -> Self {
        match self {
            Self::Auto => Self::Medium,
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High | Self::Max => Self::Max,
        }
    }
}

impl fmt::Display for ReasoningEffort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Per-model reasoning capability including the exact levels available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasoningCapability {
    pub support: ReasoningSupport,
    /// Explicitly selectable non-`Auto` levels for this model.
    pub levels: Vec<ReasoningEffort>,
}

impl ReasoningCapability {
    #[must_use]
    pub fn dropdown_options(&self) -> Vec<ReasoningEffort> {
        let mut opts = Vec::with_capacity(self.levels.len() + 1);
        opts.push(ReasoningEffort::Auto);
        opts.extend(self.levels.iter().copied());
        opts
    }

    #[must_use]
    pub fn supports_level(&self, effort: ReasoningEffort) -> bool {
        effort == ReasoningEffort::Auto || self.levels.contains(&effort)
    }
}

/// Origin of a model pricing entry so free models (`$0.00`) are distinct from unknown pricing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PricingSource {
    #[default]
    Unknown,
    Manual,
    Catalog,
}

impl PricingSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Manual => "manual",
            Self::Catalog => "catalog",
        }
    }
}

/// Optional per-model pricing metadata (USD per 1M tokens).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelPricing {
    pub input_per_million: f64,
    pub output_per_million: f64,
    pub source: PricingSource,
    pub updated_at: Option<i64>,
}

impl ModelPricing {
    #[must_use]
    pub fn manual(input_per_million: f64, output_per_million: f64, updated_at: i64) -> Self {
        Self {
            input_per_million,
            output_per_million,
            source: PricingSource::Manual,
            updated_at: Some(updated_at),
        }
    }

    /// True when the entry carries a real known tariff — including `$0.00` free models.
    #[must_use]
    pub fn is_known(self) -> bool {
        self.input_per_million.is_finite()
            && self.output_per_million.is_finite()
            && self.input_per_million >= 0.0
            && self.output_per_million >= 0.0
            && (self.source != PricingSource::Unknown
                || self.input_per_million > 0.0
                || self.output_per_million > 0.0)
    }

    #[must_use]
    pub fn blended_per_million(self) -> f64 {
        self.input_per_million + self.output_per_million
    }

    #[must_use]
    pub fn format_rate(self) -> String {
        if !self.is_known() {
            return "Unknown rate".to_owned();
        }
        let src = match self.source {
            PricingSource::Manual => "manual",
            PricingSource::Catalog => "catalog",
            PricingSource::Unknown => "saved",
        };
        if self.input_per_million == 0.0 && self.output_per_million == 0.0 {
            format!("Free ($0.00 / 1M, {src})")
        } else {
            format!(
                "${:.2} in / ${:.2} out per 1M ({src})",
                self.input_per_million, self.output_per_million
            )
        }
    }
}

/// Optional explicit reasoning compatibility override for one model id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ReasoningOverride {
    Flag(bool),
    Levels(Vec<ReasoningEffort>),
}

/// Per-role hybrid assignment. `provider: None` inherits active provider; `model: None` means Auto.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoleAssignment {
    /// Optional configured provider storage key (e.g. `"openai"`, `"anthropic"`, `"codex"`, `"claude"`, `"custom:..."`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning: ReasoningEffort,
}

impl RoleAssignment {
    #[must_use]
    pub fn is_reasoning_auto(&self) -> bool {
        self.reasoning == ReasoningEffort::Auto
    }
}

/// Per-provider (or per-Custom-endpoint) orchestration & model routing config.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderOrchestratorConfig {
    pub enabled: bool,
    pub orchestrator: RoleAssignment,
    pub easy: RoleAssignment,
    pub medium: RoleAssignment,
    pub hard: RoleAssignment,
    pub complex: RoleAssignment,
    pub auto_classify: bool,
    /// Used when `auto_classify` is `false`.
    pub default_complexity: TaskComplexity,
    pub auto_model_select: bool,
    pub auto_reasoning: bool,
    pub allow_fallback: bool,
    pub max_escalations: u8,
    /// Optional user-supplied or discovered USD pricing per 1M tokens, keyed by model id.
    pub model_pricing: BTreeMap<String, ModelPricing>,
    /// Optional explicit per-model reasoning compatibility overrides.
    pub reasoning_overrides: BTreeMap<String, ReasoningOverride>,
    /// Ordered runtime fallback model IDs tried on 429/5xx/timeout/context-overflow errors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_models: Vec<String>,
}

impl Default for ProviderOrchestratorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            orchestrator: RoleAssignment::default(),
            easy: RoleAssignment::default(),
            medium: RoleAssignment::default(),
            hard: RoleAssignment::default(),
            complex: RoleAssignment::default(),
            auto_classify: true,
            default_complexity: TaskComplexity::Medium,
            auto_model_select: true,
            auto_reasoning: true,
            allow_fallback: true,
            max_escalations: 2,
            model_pricing: BTreeMap::new(),
            reasoning_overrides: BTreeMap::new(),
            fallback_models: Vec::new(),
        }
    }
}

impl ProviderOrchestratorConfig {
    #[must_use]
    pub fn assignment(&self, role: ModelRole) -> &RoleAssignment {
        match role {
            ModelRole::Orchestrator => &self.orchestrator,
            ModelRole::Easy => &self.easy,
            ModelRole::Medium => &self.medium,
            ModelRole::Hard => &self.hard,
            ModelRole::Complex => &self.complex,
        }
    }

    #[must_use]
    pub fn pricing_for(&self, model_id: &str) -> Option<ModelPricing> {
        self.model_pricing
            .get(model_id)
            .copied()
            .filter(|p| p.is_known())
    }

    /// Selects the next untried fallback model when `err` is recoverable via runtime failover.
    #[must_use]
    pub fn next_fallback_model(
        &self,
        current_model: &str,
        tried: &[String],
        err: &str,
    ) -> Option<String> {
        if !self.allow_fallback || self.fallback_models.is_empty() {
            return None;
        }
        if !classify_provider_error(err).is_fallback_eligible() {
            return None;
        }
        self.fallback_models
            .iter()
            .map(|m| m.trim())
            .find(|m| {
                !m.is_empty()
                    && !m.eq_ignore_ascii_case(current_model.trim())
                    && !tried.iter().any(|t| t.eq_ignore_ascii_case(m))
            })
            .map(ToOwned::to_owned)
    }
}

/// Classification of provider transport/API errors for runtime model failover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallbackErrorClass {
    RateLimited,
    TransientServer,
    Timeout,
    ContextOverflow,
    /// Hard daily/weekly/monthly/billing quota limit — user owns quota risk; do not silently burn another provider.
    QuotaExhausted,
    AuthOrFatal,
}

impl FallbackErrorClass {
    #[must_use]
    pub const fn is_fallback_eligible(self) -> bool {
        !matches!(self, Self::AuthOrFatal | Self::QuotaExhausted)
    }
}

#[must_use]
pub fn classify_provider_error(err: &str) -> FallbackErrorClass {
    if crate::agents::providers::is_hard_quota_error(err) {
        return FallbackErrorClass::QuotaExhausted;
    }
    let lower = err.to_ascii_lowercase();
    if lower.contains("429") || lower.contains("rate limit") || lower.contains("too many requests") {
        FallbackErrorClass::RateLimited
    } else if lower.contains("context length")
        || lower.contains("maximum context")
        || lower.contains("token limit")
        || lower.contains("prompt is too long")
    {
        FallbackErrorClass::ContextOverflow
    } else if lower.contains("timed out") || lower.contains("timeout") || lower.contains("deadline") {
        FallbackErrorClass::Timeout
    } else if lower.contains("500")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("overloaded")
        || lower.contains("temporarily unavailable")
    {
        FallbackErrorClass::TransientServer
    } else {
        FallbackErrorClass::AuthOrFatal
    }
}

/// Stable storage key for a [`Provider`] and optional endpoint URL.
///
/// For `Provider::Custom`, distinct endpoint origins/paths receive distinct
/// keys via a SHA-256 digest prefix. Credentials, query strings, and fragments
/// are deliberately excluded.
#[must_use]
pub fn storage_key(provider: Provider, endpoint_url: &str) -> String {
    match provider {
        Provider::OpenAI => "openai".to_owned(),
        Provider::Anthropic => "anthropic".to_owned(),
        Provider::Glm => "glm".to_owned(),
        Provider::DeepSeek => "deepseek".to_owned(),
        Provider::Codex => "codex".to_owned(),
        Provider::Claude => "claude".to_owned(),
        Provider::Custom => {
            let trimmed = endpoint_url.trim();
            // Accept an already-computed custom endpoint storage key directly.
            if trimmed.starts_with("custom:") && trimmed.len() == "custom:".len() + 12 {
                return trimmed.to_owned();
            }
            let normalized = normalize_endpoint_identity(trimmed);
            if normalized.is_empty() {
                return "custom".to_owned();
            }
            let mut hasher = Sha256::new();
            hasher.update(b"kibo-orchestrator-custom/");
            hasher.update(normalized.as_bytes());
            let hex_digest = hex::encode(hasher.finalize());
            format!("custom:{}", &hex_digest[..12])
        }
    }
}

fn normalize_endpoint_identity(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        let path = parsed.path().trim_end_matches('/');
        format!("{}://{host}{port}{path}", parsed.scheme().to_ascii_lowercase())
    } else {
        trimmed
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_ascii_lowercase()
    }
}

/// Persistent per-provider / per-endpoint orchestrator settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrchestratorStore {
    pub version: u32,
    pub providers: BTreeMap<String, ProviderOrchestratorConfig>,
}

impl OrchestratorStore {
    pub const CURRENT_VERSION: u32 = 3;

    #[must_use]
    pub fn custom_keys(&self) -> Vec<String> {
        self.providers
            .keys()
            .filter(|k| k.as_str() == "custom" || k.starts_with("custom:"))
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn get(&self, provider: Provider) -> ProviderOrchestratorConfig {
        self.get_for(provider, "")
    }

    #[must_use]
    pub fn get_for(&self, provider: Provider, endpoint_url: &str) -> ProviderOrchestratorConfig {
        let key = storage_key(provider, endpoint_url);
        self.providers.get(&key).cloned().unwrap_or_default()
    }

    pub fn set(&mut self, provider: Provider, config: ProviderOrchestratorConfig) {
        self.set_for(provider, "", config);
    }

    pub fn set_for(
        &mut self,
        provider: Provider,
        endpoint_url: &str,
        config: ProviderOrchestratorConfig,
    ) {
        self.version = Self::CURRENT_VERSION;
        self.providers
            .insert(storage_key(provider, endpoint_url), config);
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let raw = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err),
        };
        serde_json::from_slice(&raw).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid orchestrator config: {err}"),
            )
        })
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let mut copy = self.clone();
        copy.version = Self::CURRENT_VERSION;
        let data = serde_json::to_vec_pretty(&copy).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("failed to serialize orchestrator config: {err}"),
            )
        })?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&data)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

/// Result of resolving model + reasoning + cost transparency for a single task.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedAssignment {
    pub role: ModelRole,
    pub base_complexity: TaskComplexity,
    pub complexity: TaskComplexity,
    /// Optional configured provider storage key when this tier routes to another provider.
    pub provider_key: Option<String>,
    pub model: String,
    pub model_available: Option<bool>,
    pub reasoning: ReasoningEffort,
    /// `Some(...)` only when reasoning effort should be sent on the wire.
    pub effective_reasoning: Option<ReasoningEffort>,
    pub model_is_auto: bool,
    pub reasoning_is_auto: bool,
    pub reasoning_capability: ReasoningCapability,
    pub pricing: Option<ModelPricing>,
    pub escalated_steps: u8,
    pub reason: String,
}

impl ResolvedAssignment {
    #[must_use]
    pub fn reasoning_badge(&self) -> &'static str {
        self.effective_reasoning
            .map_or("Provider default", ReasoningEffort::label)
    }

    #[must_use]
    pub fn manual_reasoning_omitted(&self) -> bool {
        self.reasoning != ReasoningEffort::Auto && self.effective_reasoning.is_none()
    }
}

/// Honest per-model reasoning capability including allowed levels.
///
/// Never claims guaranteed support simply because the wire format is
/// `Format::Responses` — arbitrary models remain [`ReasoningSupport::Unknown`]
/// unless confirmed by user override or explicit reasoning model families.
#[must_use]
pub fn model_reasoning_capability(
    provider: Provider,
    format: Format,
    model_id: &str,
    overrides: &BTreeMap<String, ReasoningOverride>,
) -> ReasoningCapability {
    let all_levels = || {
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Max,
        ]
    };
    if provider.cli().is_some() || matches!(format, Format::Messages) {
        return ReasoningCapability {
            support: ReasoningSupport::Unsupported,
            levels: Vec::new(),
        };
    }
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return ReasoningCapability {
            support: ReasoningSupport::Unknown,
            levels: all_levels(),
        };
    }
    if let Some(explicit) = overrides.get(trimmed) {
        return match explicit {
            ReasoningOverride::Flag(true) => ReasoningCapability {
                support: ReasoningSupport::Supported,
                levels: all_levels(),
            },
            ReasoningOverride::Flag(false) => ReasoningCapability {
                support: ReasoningSupport::Unsupported,
                levels: Vec::new(),
            },
            ReasoningOverride::Levels(levels) => {
                let filtered: Vec<ReasoningEffort> = levels
                    .iter()
                    .copied()
                    .filter(|e| *e != ReasoningEffort::Auto)
                    .collect();
                if filtered.is_empty() {
                    ReasoningCapability {
                        support: ReasoningSupport::Unsupported,
                        levels: Vec::new(),
                    }
                } else {
                    ReasoningCapability {
                        support: ReasoningSupport::Supported,
                        levels: filtered,
                    }
                }
            }
        };
    }
    let lower = trimmed.to_ascii_lowercase();
    if ["o1", "o3", "o4", "r1", "reason", "thinking", "glm-4.5", "glm-4.6", "glm-5"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return ReasoningCapability {
            support: ReasoningSupport::Supported,
            levels: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
        };
    }
    ReasoningCapability {
        support: ReasoningSupport::Unknown,
        levels: all_levels(),
    }
}

/// Pure initial complexity classification (zero LLM tokens).
///
/// Deliberately excludes revision/retry counts and inflated draft bodies so
/// callers lock a task's starting complexity once.
#[must_use]
pub fn classify_base_complexity(
    is_outline: bool,
    is_review: bool,
    prompt_len: usize,
) -> TaskComplexity {
    if is_outline {
        return TaskComplexity::Complex;
    }
    if is_review {
        return if prompt_len > 2_400 {
            TaskComplexity::Complex
        } else if prompt_len > 1_200 {
            TaskComplexity::Hard
        } else {
            TaskComplexity::Medium
        };
    }
    if prompt_len > 3_200 {
        TaskComplexity::Complex
    } else if prompt_len > 1_600 {
        TaskComplexity::Hard
    } else if prompt_len > 600 {
        TaskComplexity::Medium
    } else {
        TaskComplexity::Easy
    }
}

/// Score a model id lightly only as a fallback when no pricing/capability hint exists.
fn tier_hint_score(model_id: &str, complexity: TaskComplexity) -> i32 {
    let lower = model_id.to_ascii_lowercase();
    let light = ["mini", "nano", "flash", "lite", "small", "fast", "haiku", "luna"]
        .iter()
        .any(|kw| lower.contains(kw));
    let heavy = ["pro", "max", "opus", "ultra", "reason", "thinking", "carbon", "o1", "o3", "r1"]
        .iter()
        .any(|kw| lower.contains(kw));
    match complexity {
        TaskComplexity::Easy => {
            if light {
                3
            } else if heavy {
                -2
            } else {
                0
            }
        }
        TaskComplexity::Medium => {
            if !light && !heavy {
                2
            } else if light {
                1
            } else {
                0
            }
        }
        TaskComplexity::Hard => {
            if heavy {
                2
            } else if !light {
                1
            } else {
                -1
            }
        }
        TaskComplexity::Complex => {
            if heavy {
                3
            } else if light {
                -2
            } else {
                0
            }
        }
    }
}

/// Selects an automatic model for `complexity` without equating "most expensive"
/// with "highest quality" for `Complex` tasks.
fn pick_auto_model(
    cfg: &ProviderOrchestratorConfig,
    available_models: &[String],
    complexity: TaskComplexity,
    session_model: &str,
    allow_fallback: bool,
) -> (String, String) {
    if available_models.is_empty() {
        return (
            session_model.to_owned(),
            "using active session model (no dynamic catalog loaded)".to_owned(),
        );
    }

    // Only prices for models in the active catalog count toward coverage.
    let mut priced: Vec<(&String, ModelPricing)> = available_models
        .iter()
        .filter_map(|id| cfg.pricing_for(id).map(|p| (id, p)))
        .collect();
    if complexity == TaskComplexity::Easy && !priced.is_empty() {
        priced.sort_by(|a, b| {
            a.1.blended_per_million()
                .total_cmp(&b.1.blended_per_million())
                .then_with(|| a.0.cmp(b.0))
        });
        let cheapest = priced[0];
        return (
            cheapest.0.clone(),
            format!(
                "Lowest known rate · {}/{} models priced",
                priced.len(),
                available_models.len()
            ),
        );
    }

    // For Medium tasks with >= 3 priced models, pick the middle priced option;
    // otherwise fall back to neutral capability/session match (never blindly duplicating Complex).
    if complexity == TaskComplexity::Medium && priced.len() >= 3 {
        priced.sort_by(|a, b| {
            a.1.blended_per_million()
                .total_cmp(&b.1.blended_per_million())
                .then_with(|| a.0.cmp(b.0))
        });
        let mid = priced[priced.len() / 2];
        return (
            mid.0.clone(),
            format!("balanced known rate ({})", mid.1.format_rate()),
        );
    }

    // For Complex (or Medium with < 3 priced models), use capability hints + session fallback,
    // NEVER assuming the highest price equals the highest quality.
    let best = available_models
        .iter()
        .max_by(|a, b| {
            tier_hint_score(a, complexity)
                .cmp(&tier_hint_score(b, complexity))
                .then_with(|| {
                    let a_eq = a.as_str() == session_model;
                    let b_eq = b.as_str() == session_model;
                    a_eq.cmp(&b_eq)
                })
                .then_with(|| b.cmp(a))
        })
        .cloned()
        .unwrap_or_default();
    let price_note = cfg
        .pricing_for(&best)
        .map(ModelPricing::format_rate)
        .unwrap_or_else(|| "cost unknown".to_owned());
    if tier_hint_score(&best, complexity) <= 0 && !session_model.is_empty() && allow_fallback {
        let sess_price = cfg
            .pricing_for(session_model)
            .map(ModelPricing::format_rate)
            .unwrap_or_else(|| "cost unknown".to_owned());
        return (
            session_model.to_owned(),
            format!("session model fallback ({sess_price})"),
        );
    }
    (
        best,
        format!("capability match for {complexity} ({price_note})"),
    )
}

/// Preview **exactly one role's** configured resolution without substituting
/// `default_complexity` from execution mode.
#[must_use]
pub fn resolve_role_preview(
    cfg: &ProviderOrchestratorConfig,
    provider: Provider,
    format: Format,
    session_model: &str,
    available_models: &[String],
    role: ModelRole,
) -> ResolvedAssignment {
    let role_complexity = match role {
        ModelRole::Orchestrator | ModelRole::Complex => TaskComplexity::Complex,
        ModelRole::Easy => TaskComplexity::Easy,
        ModelRole::Medium => TaskComplexity::Medium,
        ModelRole::Hard => TaskComplexity::Hard,
    };
    let mut preview_cfg = cfg.clone();
    preview_cfg.auto_classify = true;
    preview_cfg.max_escalations = 0;
    resolve_for_task(
        &preview_cfg,
        provider,
        format,
        session_model,
        available_models,
        role,
        role_complexity,
        0,
    )
}

/// Resolve the effective model, reasoning effort, availability, and cost info.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn resolve_for_task(
    cfg: &ProviderOrchestratorConfig,
    provider: Provider,
    format: Format,
    session_model: &str,
    available_models: &[String],
    requested_role: ModelRole,
    base_complexity: TaskComplexity,
    prior_attempts: u8,
) -> ResolvedAssignment {
    if !cfg.enabled {
        let capability =
            model_reasoning_capability(provider, format, session_model, &cfg.reasoning_overrides);
        let available = (!available_models.is_empty())
            .then(|| available_models.iter().any(|m| m == session_model));
        return ResolvedAssignment {
            role: requested_role,
            base_complexity,
            complexity: base_complexity,
            provider_key: None,
            model: session_model.to_owned(),
            model_available: available,
            reasoning: ReasoningEffort::Auto,
            effective_reasoning: None,
            model_is_auto: true,
            reasoning_is_auto: true,
            reasoning_capability: capability,
            pricing: cfg.pricing_for(session_model),
            escalated_steps: 0,
            reason: "orchestrator disabled — using active session model".to_owned(),
        };
    }

    let starting_complexity = if requested_role == ModelRole::Orchestrator {
        TaskComplexity::Complex
    } else if cfg.auto_classify {
        base_complexity
    } else {
        cfg.default_complexity
    };

    // Only escalate on prior attempts when explicitly permitted by max_escalations > 0.
    let escalated_steps = if cfg.auto_model_select || cfg.auto_reasoning {
        prior_attempts.min(cfg.max_escalations)
    } else {
        0
    };
    let mut effective_complexity = starting_complexity;
    if cfg.auto_model_select {
        for _ in 0..escalated_steps {
            effective_complexity = effective_complexity.escalate();
        }
    }

    let role = if requested_role == ModelRole::Orchestrator {
        ModelRole::Orchestrator
    } else if cfg.auto_classify || escalated_steps > 0 {
        effective_complexity.as_role()
    } else {
        cfg.default_complexity.as_role()
    };

    let assignment = cfg.assignment(role);
    let provider_key = assignment
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    let (model, model_is_auto, mut reason) = if let Some(manual) = assignment
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        (manual.to_owned(), false, format!("manual {role} model"))
    } else if cfg.auto_model_select {
        let (picked, why) = pick_auto_model(
            cfg,
            available_models,
            effective_complexity,
            session_model,
            cfg.allow_fallback,
        );
        (picked, true, why)
    } else {
        (
            session_model.to_owned(),
            true,
            "automatic model selection disabled — using session model".to_owned(),
        )
    };

    if escalated_steps > 0 && model_is_auto && cfg.auto_model_select {
        reason.push_str(&format!(" (escalated +{escalated_steps})"));
    }

    let model_available = if available_models.is_empty() || model.is_empty() {
        None
    } else {
        Some(available_models.iter().any(|m| m == &model))
    };

    let (cap_provider, cap_format) = match provider_key.as_deref() {
        Some(k) if k.eq_ignore_ascii_case("openai") => (Provider::OpenAI, Format::Responses),
        Some(k) if k.eq_ignore_ascii_case("anthropic") => (Provider::Anthropic, Format::Messages),
        Some(k) if k.eq_ignore_ascii_case("glm") => (Provider::Glm, Format::Chat),
        Some(k) if k.eq_ignore_ascii_case("deepseek") => (Provider::DeepSeek, Format::Chat),
        Some(k) if k.eq_ignore_ascii_case("custom") => (Provider::Custom, Format::Chat),
        Some(k) if k.eq_ignore_ascii_case("codex") => (Provider::Codex, Format::Responses),
        Some(k) if k.eq_ignore_ascii_case("claude") => (Provider::Claude, Format::Messages),
        _ => (provider, format),
    };
    let capability =
        model_reasoning_capability(cap_provider, cap_format, &model, &cfg.reasoning_overrides);
    let (reasoning, reasoning_is_auto, effective_reasoning) = if !assignment.is_reasoning_auto() {
        let manual = assignment.reasoning;
        let send = (capability.support != ReasoningSupport::Unsupported
            && capability.supports_level(manual))
        .then_some(manual);
        (manual, false, send)
    } else if cfg.auto_reasoning && capability.support == ReasoningSupport::Supported {
        let mut effort = if role == ModelRole::Orchestrator {
            ReasoningEffort::High
        } else {
            ReasoningEffort::for_complexity(effective_complexity)
        };
        for _ in 0..escalated_steps {
            effort = effort.escalate();
        }
        // Clamp auto-picked effort to the highest level this model advertises.
        let chosen = if capability.supports_level(effort) {
            effort
        } else {
            capability.levels.last().copied().unwrap_or(effort)
        };
        (ReasoningEffort::Auto, true, Some(chosen))
    } else {
        (ReasoningEffort::Auto, true, None)
    };

    ResolvedAssignment {
        role,
        base_complexity: starting_complexity,
        complexity: effective_complexity,
        provider_key,
        pricing: cfg.pricing_for(&model),
        model,
        model_available,
        reasoning,
        effective_reasoning,
        model_is_auto,
        reasoning_is_auto,
        reasoning_capability: capability,
        escalated_steps,
        reason,
    }
}

/// Runtime state of a single task row in the Agent Activity view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskRunState {
    Pending,
    Running,
    Verifying,
    Paused,
    Blocked,
    Cancelled,
    Failed,
    Skipped,
    Completed,
}

impl TaskRunState {
    #[must_use]
    pub const fn icon(self) -> &'static str {
        match self {
            Self::Pending => "○",
            Self::Running | Self::Verifying => "◉",
            Self::Paused => "⏸",
            Self::Blocked | Self::Failed => "⚠",
            Self::Cancelled => "×",
            Self::Skipped => "↷",
            Self::Completed => "✓",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Running => "Running",
            Self::Verifying => "Verifying",
            Self::Paused => "Paused",
            Self::Blocked => "Blocked",
            Self::Cancelled => "Cancelled",
            Self::Failed => "Failed",
            Self::Skipped => "Skipped",
            Self::Completed => "Completed",
        }
    }
}

/// Recorded model/reasoning assignment for a task stage attempt shown in Agent Activity.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskRunRecord {
    pub role: ModelRole,
    pub stage: TaskStage,
    pub task_index: Option<usize>,
    pub attempt: u32,
    pub label: String,
    pub model: String,
    pub requested_reasoning: ReasoningEffort,
    /// Effort included in the request. None delegates the choice to the provider.
    pub effective_reasoning: Option<ReasoningEffort>,
    pub reasoning_support: ReasoningSupport,
    pub state: TaskRunState,
    pub reported_tokens: u64,
    pub estimated_tokens: u64,
    pub cost_usd: Option<f64>,
}

impl TaskRunRecord {
    #[must_use]
    pub fn reasoning_badge(&self) -> &'static str {
        self.effective_reasoning
            .map_or("Provider default", ReasoningEffort::label)
    }

    #[must_use]
    pub fn manual_reasoning_omitted(&self) -> bool {
        self.requested_reasoning != ReasoningEffort::Auto && self.effective_reasoning.is_none()
    }
}

/// Format elapsed seconds as `MM:SS` (or `HH:MM:SS` when >= 1 hour).
#[must_use]
pub fn format_elapsed(secs: i64) -> String {
    let total = secs.max(0);
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let rem = total % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{rem:02}")
    } else {
        format!("{mins:02}:{rem:02}")
    }
}

/// Format a Unicode block progress bar (`████████░░░░`).
#[must_use]
pub fn progress_bar(percent: u8, width: usize) -> String {
    let clamped = percent.min(100) as usize;
    let cells = width.max(1);
    let filled = (clamped.saturating_mul(cells)) / 100;
    let empty = cells.saturating_sub(filled);
    let mut out = String::with_capacity(cells * 3);
    for _ in 0..filled {
        out.push('█');
    }
    for _ in 0..empty {
        out.push('░');
    }
    out
}

/// Format an integer with comma thousands separators (`12,450`).
#[must_use]
pub fn format_tokens(count: u64) -> String {
    let digits = count.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Produces a deterministic JSON string with object keys sorted recursively,
/// independent of `serde_json`'s map ordering features.
#[must_use]
pub fn canonical_json(value: &serde_json::Value) -> String {
    fn write_canon(v: &serde_json::Value, out: &mut String) {
        match v {
            serde_json::Value::Object(map) => {
                out.push('{');
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if let Ok(ks) = serde_json::to_string(k) {
                        out.push_str(&ks);
                    }
                    out.push(':');
                    if let Some(val) = map.get(k) {
                        write_canon(val, out);
                    }
                }
                out.push('}');
            }
            serde_json::Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_canon(item, out);
                }
                out.push(']');
            }
            _ => {
                if let Ok(s) = serde_json::to_string(v) {
                    out.push_str(&s);
                }
            }
        }
    }
    let mut out = String::new();
    write_canon(value, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn max_escalations_zero_never_jumps_easy_to_complex() {
        let cfg = ProviderOrchestratorConfig {
            max_escalations: 0,
            ..Default::default()
        };
        let catalog = vec!["alpha-mini".to_owned(), "alpha-pro".to_owned()];
        let base = classify_base_complexity(false, false, 120);
        assert_eq!(base, TaskComplexity::Easy);

        let resolved = resolve_for_task(
            &cfg,
            Provider::OpenAI,
            Format::Responses,
            "alpha-mini",
            &catalog,
            ModelRole::Easy,
            base,
            3,
        );
        assert_eq!(resolved.complexity, TaskComplexity::Easy);
        assert_eq!(resolved.role, ModelRole::Easy);
        assert_eq!(resolved.model, "alpha-mini");
        assert_eq!(resolved.escalated_steps, 0);
    }

    #[test]
    fn auto_classify_false_respects_default_complexity_while_role_preview_stays_independent() {
        let mut cfg = ProviderOrchestratorConfig {
            auto_classify: false,
            default_complexity: TaskComplexity::Easy,
            max_escalations: 0,
            ..Default::default()
        };
        cfg.easy.model = Some("locked-easy".into());
        cfg.complex.model = Some("locked-complex".into());
        let catalog = vec!["locked-easy".to_owned(), "locked-complex".to_owned()];

        let exec_resolved = resolve_for_task(
            &cfg,
            Provider::OpenAI,
            Format::Responses,
            "locked-complex",
            &catalog,
            ModelRole::Complex,
            TaskComplexity::Complex,
            0,
        );
        assert_eq!(exec_resolved.role, ModelRole::Easy);
        assert_eq!(exec_resolved.model, "locked-easy");

        // Role preview shows Complex's OWN assignment, NOT Easy!
        let preview_complex = resolve_role_preview(
            &cfg,
            Provider::OpenAI,
            Format::Responses,
            "locked-easy",
            &catalog,
            ModelRole::Complex,
        );
        assert_eq!(preview_complex.role, ModelRole::Complex);
        assert_eq!(preview_complex.model, "locked-complex");
    }

    #[test]
    fn free_pricing_is_distinct_from_unknown_and_complex_never_picks_by_highest_price() {
        let mut cfg = ProviderOrchestratorConfig::default();
        cfg.model_pricing
            .insert("free-local".into(), ModelPricing::manual(0.0, 0.0, 100));
        cfg.model_pricing
            .insert("expensive-plain".into(), ModelPricing::manual(50.0, 100.0, 100));
        assert!(cfg.pricing_for("free-local").is_some());
        assert!(cfg.pricing_for("free-local").unwrap().format_rate().contains("Free"));
        assert!(cfg.pricing_for("unpriced").is_none());

        let catalog = vec!["free-local".to_owned(), "expensive-plain".to_owned()];
        // Easy chooses lowest known rate (Free $0.00).
        let easy = resolve_for_task(
            &cfg,
            Provider::OpenAI,
            Format::Responses,
            "expensive-plain",
            &catalog,
            ModelRole::Easy,
            TaskComplexity::Easy,
            0,
        );
        assert_eq!(easy.model, "free-local");
        assert_eq!(easy.reason, "Lowest known rate · 2/2 models priced");
        let partial = resolve_role_preview(
            &cfg,
            Provider::OpenAI,
            Format::Responses,
            "unpriced",
            &["free-local".into(), "unpriced".into(), "other".into()],
            ModelRole::Easy,
        );
        assert_eq!(partial.reason, "Lowest known rate · 1/3 models priced");

        // Complex must NOT force "expensive-plain" merely because it costs more!
        let complex = resolve_for_task(
            &cfg,
            Provider::OpenAI,
            Format::Responses,
            "free-local",
            &catalog,
            ModelRole::Complex,
            TaskComplexity::Complex,
            0,
        );
        assert_eq!(complex.model, "free-local");
        assert!(!complex.reason.contains("highest"));
    }

    #[test]
    fn reasoning_capability_reports_unknown_for_unconfirmed_responses_models_and_respects_levels() {
        let mut overrides = BTreeMap::new();
        // Arbitrary Responses model is NOT blindly assumed Supported anymore.
        let unconfirmed =
            model_reasoning_capability(Provider::OpenAI, Format::Responses, "custom-gpt-x", &overrides);
        assert_eq!(unconfirmed.support, ReasoningSupport::Unknown);

        // Explicit level subset override restricts dropdown options.
        overrides.insert(
            "custom-gpt-x".into(),
            ReasoningOverride::Levels(vec![ReasoningEffort::Low, ReasoningEffort::Medium]),
        );
        let limited =
            model_reasoning_capability(Provider::OpenAI, Format::Responses, "custom-gpt-x", &overrides);
        assert_eq!(limited.support, ReasoningSupport::Supported);
        assert_eq!(
            limited.dropdown_options(),
            vec![ReasoningEffort::Auto, ReasoningEffort::Low, ReasoningEffort::Medium]
        );
        assert!(!limited.supports_level(ReasoningEffort::Max));
        let mut cfg = ProviderOrchestratorConfig::default();
        cfg.reasoning_overrides = overrides.clone();
        cfg.easy.model = Some("custom-gpt-x".into());
        cfg.easy.reasoning = ReasoningEffort::Max;
        let preview = |cfg: &ProviderOrchestratorConfig| {
            resolve_role_preview(
                cfg,
                Provider::OpenAI,
                Format::Responses,
                "",
                &[],
                ModelRole::Easy,
            )
        };
        let omitted = preview(&cfg);
        assert_eq!(omitted.reasoning, ReasoningEffort::Max);
        assert_eq!(omitted.effective_reasoning, None);
        assert!(omitted.manual_reasoning_omitted());
        assert_eq!(omitted.reasoning_badge(), "Provider default");
        cfg.easy.reasoning = ReasoningEffort::Low;
        let supported = preview(&cfg);
        assert!(!supported.manual_reasoning_omitted());
        assert_eq!(supported.effective_reasoning, Some(ReasoningEffort::Low));
        cfg.easy.reasoning = ReasoningEffort::Auto;
        assert!(!preview(&cfg).manual_reasoning_omitted());

        assert_eq!(
            model_reasoning_capability(Provider::Anthropic, Format::Messages, "claude-x", &overrides)
                .support,
            ReasoningSupport::Unsupported
        );
        assert_eq!(
            model_reasoning_capability(Provider::Codex, Format::Chat, "codex-x", &overrides).support,
            ReasoningSupport::Unsupported
        );
    }

    #[test]
    fn custom_api_endpoints_are_isolated_without_exposing_credentials() {
        let k1 = storage_key(
            Provider::Custom,
            "https://one.example/v1/chat/completions?token=secret1",
        );
        let k2 = storage_key(
            Provider::Custom,
            "https://two.example/v1/chat/completions?token=secret1",
        );
        let k1_same = storage_key(
            Provider::Custom,
            "https://one.example/v1/chat/completions?token=different",
        );
        assert_ne!(k1, k2);
        assert_eq!(k1, k1_same);
        assert!(!k1.contains("secret1"));
        assert_eq!(storage_key(Provider::Custom, &k1), k1);
    }

    #[test]
    fn store_persists_per_provider_and_resets_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orchestrator.json");
        let mut store = OrchestratorStore::default();
        let mut openai = ProviderOrchestratorConfig::default();
        openai.orchestrator.model = Some("model-o".into());
        openai.orchestrator.reasoning = ReasoningEffort::High;
        store.set(Provider::OpenAI, openai);

        let mut custom = ProviderOrchestratorConfig::default();
        custom.complex.model = Some("model-c".into());
        custom.model_pricing
            .insert("model-c".into(), ModelPricing::manual(0.5, 1.5, 42));
        store.set_for(Provider::Custom, "https://c.example/v1/chat/completions", custom);
        store.save(&path).unwrap();

        let loaded = OrchestratorStore::load(&path).unwrap();
        assert_eq!(
            loaded.get(Provider::OpenAI).orchestrator.model.as_deref(),
            Some("model-o")
        );
        assert_eq!(
            loaded
                .get_for(Provider::Custom, "https://c.example/v1/chat/completions")
                .complex
                .model
                .as_deref(),
            Some("model-c")
        );
        assert_eq!(loaded.custom_keys().len(), 1);
    }

    #[test]
    fn formatting_helpers_and_wire_body() {
        use crate::agents::{Turn, providers::Call};

        assert_eq!(format_elapsed(154), "02:34");
        assert_eq!(format_elapsed(3665), "01:01:05");
        assert_eq!(progress_bar(60, 10), "██████░░░░");
        assert_eq!(format_tokens(12_450), "12,450");
        assert_eq!(ExecutionStatus::Ready.label(), "Ready — press Send");

        let turns = [Turn {
            role: "user",
            content: "hello",
        }];
        let mut openai = Provider::OpenAI.profile();
        openai.model = "test-model".into();
        openai.reasoning_effort = Some(ReasoningEffort::High);
        let call = Call::chat(&openai, &turns).unwrap();
        let body: serde_json::Value = serde_json::from_str(call.body_for_test()).unwrap();
        assert_eq!(body["reasoning"]["effort"], "high");

        openai.reasoning_effort = Some(ReasoningEffort::Auto);
        let auto_call = Call::chat(&openai, &turns).unwrap();
        let auto_body: serde_json::Value = serde_json::from_str(auto_call.body_for_test()).unwrap();
        assert!(auto_body.get("reasoning").is_none());

        let mut deepseek = Provider::DeepSeek.profile();
        deepseek.model = "test-chat".into();
        deepseek.reasoning_effort = Some(ReasoningEffort::Low);
        let ds_call = Call::chat(&deepseek, &turns).unwrap();
        let ds_body: serde_json::Value = serde_json::from_str(ds_call.body_for_test()).unwrap();
        assert_eq!(ds_body["reasoning_effort"], "low");

        let mut anthropic = Provider::Anthropic.profile();
        anthropic.model = "test-msg".into();
        anthropic.reasoning_effort = Some(ReasoningEffort::Max);
        let msg_call = Call::chat(&anthropic, &turns).unwrap();
        let msg_body: serde_json::Value = serde_json::from_str(msg_call.body_for_test()).unwrap();
        assert!(msg_body.get("reasoning_effort").is_none());
        assert!(msg_body.get("reasoning").is_none());
    }

    #[test]
    fn runtime_fallback_chain_respects_quota_and_auth_errors() {
        let mut cfg = ProviderOrchestratorConfig::default();
        cfg.fallback_models = vec!["claude-sonnet".to_owned(), "gpt-4o-mini".to_owned()];

        assert_eq!(
            classify_provider_error("You hit your weekly usage limit"),
            FallbackErrorClass::QuotaExhausted
        );
        assert!(
            !FallbackErrorClass::QuotaExhausted.is_fallback_eligible(),
            "hard quota limit must not silently fall back to another paid provider"
        );
        assert_eq!(
            cfg.next_fallback_model("gpt-4o", &[], "HTTP 429 rate limit exceeded"),
            Some("claude-sonnet".to_owned())
        );
        assert_eq!(
            cfg.next_fallback_model(
                "claude-sonnet",
                &["gpt-4o".to_owned()],
                "HTTP 503 service temporarily unavailable"
            ),
            Some("gpt-4o-mini".to_owned())
        );
        // Auth errors must not trigger silent fallback.
        assert_eq!(
            cfg.next_fallback_model("gpt-4o", &[], "HTTP 401 invalid api key"),
            None
        );

    }

    #[test]
    fn four_tier_escalation_and_cross_provider_role_assignment_roundtrip() {
        assert_eq!(TaskComplexity::Easy.escalate(), TaskComplexity::Medium);
        assert_eq!(TaskComplexity::Medium.escalate(), TaskComplexity::Hard);
        assert_eq!(TaskComplexity::Hard.escalate(), TaskComplexity::Complex);
        assert_eq!(TaskComplexity::Complex.escalate(), TaskComplexity::Complex);
        assert_eq!(ModelRole::ALL.len(), 5);
        assert_eq!(TaskComplexity::ALL.len(), 4);
        assert_eq!(classify_base_complexity(false, false, 2_000), TaskComplexity::Hard);
        assert_eq!(classify_base_complexity(false, false, 3_600), TaskComplexity::Complex);

        let mut cfg = ProviderOrchestratorConfig::default();
        cfg.hard.provider = Some("anthropic".into());
        cfg.hard.model = Some("claude-sonnet-4-5".into());
        cfg.hard.reasoning = ReasoningEffort::High;

        let json = serde_json::to_string(&cfg).unwrap();
        let decoded: ProviderOrchestratorConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.hard.provider.as_deref(), Some("anthropic"));
        assert_eq!(decoded.hard.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(decoded.hard.reasoning, ReasoningEffort::High);

        let preview = resolve_role_preview(
            &decoded,
            Provider::Anthropic,
            Format::Messages,
            "",
            &[],
            ModelRole::Hard,
        );
        assert_eq!(preview.role, ModelRole::Hard);
        assert_eq!(preview.provider_key.as_deref(), Some("anthropic"));
        assert_eq!(preview.model, "claude-sonnet-4-5");
    }
}
