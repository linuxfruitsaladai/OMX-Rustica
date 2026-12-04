use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Reasoning effort. Controls how many pages we read and how much context the
/// writer sees. Lower modes use less CPU, bandwidth and tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Speed,
    #[default]
    Balanced,
    Quality,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Speed => "speed",
            Mode::Balanced => "balanced",
            Mode::Quality => "quality",
        }
    }
}

impl std::str::FromStr for Mode {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "speed" | "fast" => Ok(Mode::Speed),
            "balanced" | "normal" => Ok(Mode::Balanced),
            "quality" | "deep" => Ok(Mode::Quality),
            other => bail!("unknown mode '{other}' (expected speed, balanced or quality)"),
        }
    }
}

/// Backend protocol used to talk to a model provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    /// OpenAI chat completions protocol. Also used by Groq, OpenRouter,
    /// Ollama, LM Studio, Lemonade, vLLM and most local servers.
    #[default]
    Openai,
    Anthropic,
    Gemini,
    Ollama,
    Lmstudio,
    Lemonade,
    Custom,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Openai => "openai",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Gemini => "gemini",
            ProviderKind::Ollama => "ollama",
            ProviderKind::Lmstudio => "lmstudio",
            ProviderKind::Lemonade => "lemonade",
            ProviderKind::Custom => "custom",
        }
    }

    /// True when the provider speaks the OpenAI chat-completions dialect.
    pub fn is_openai_compatible(self) -> bool {
        matches!(
            self,
            ProviderKind::Openai
                | ProviderKind::Ollama
                | ProviderKind::Lmstudio
                | ProviderKind::Lemonade
                | ProviderKind::Custom
        )
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            ProviderKind::Openai => "https://api.openai.com/v1",
            ProviderKind::Anthropic => "https://api.anthropic.com/v1",
            ProviderKind::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            ProviderKind::Ollama => "http://127.0.0.1:11434/v1",
            ProviderKind::Lmstudio => "http://127.0.0.1:1234/v1",
            ProviderKind::Lemonade => "http://127.0.0.1:13305/api/v1",
            ProviderKind::Custom => "http://127.0.0.1:8080/v1",
        }
    }

    pub fn default_api_key(self) -> &'static str {
        match self {
            ProviderKind::Openai => "env:OPENAI_API_KEY",
            ProviderKind::Anthropic => "env:ANTHROPIC_API_KEY",
            ProviderKind::Gemini => "env:GEMINI_API_KEY",
            _ => "",
        }
    }
}

impl std::fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ProviderKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().replace(['-', '_'], "").as_str() {
            "openai" | "openaicompatible" => Ok(ProviderKind::Openai),
            "anthropic" | "claude" => Ok(ProviderKind::Anthropic),
            "gemini" | "google" => Ok(ProviderKind::Gemini),
            "ollama" => Ok(ProviderKind::Ollama),
            "lmstudio" => Ok(ProviderKind::Lmstudio),
            "lemonade" => Ok(ProviderKind::Lemonade),
            "custom" => Ok(ProviderKind::Custom),
            other => bail!(
                "unknown provider type '{other}' (expected openai, anthropic, gemini, ollama, lmstudio, lemonade or custom)"
            ),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server: ServerConfig,
    pub search: SearchConfig,
    pub llm: LlmConfig,
    pub embedding: EmbeddingConfig,
    pub agent: AgentConfig,
    pub storage: StorageConfig,
    pub uploads: UploadsConfig,
    pub widgets: WidgetsConfig,
    pub media: MediaConfig,
    /// Explicit provider list. When empty, providers are derived from the
    /// legacy [llm] and [embedding] sections.
    pub providers: Vec<ProviderConfig>,
    pub defaults: DefaultsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    /// Tokio worker threads. Keep this small to reduce idle CPU and memory.
    pub workers: usize,
    /// Maximum number of answers computed at the same time.
    pub max_concurrent: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 3000,
            workers: 2,
            max_concurrent: 4,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    pub searxng_url: String,
    pub categories: Vec<String>,
    pub language: String,
    pub max_results: usize,
    pub timeout_secs: u64,
    /// Parallel page downloads. Lower is gentler on RAM and CPU.
    pub concurrency: usize,
    pub max_page_bytes: usize,
    pub max_page_chars: usize,
    pub chunks_per_page: usize,
    /// SearXNG engine override for news/discover queries.
    pub news_engines: Vec<String>,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            searxng_url: "http://127.0.0.1:8080".into(),
            categories: vec!["general".into()],
            language: "en".into(),
            max_results: 8,
            timeout_secs: 10,
            concurrency: 4,
            max_page_bytes: 1_500_000,
            max_page_chars: 12_000,
            chunks_per_page: 3,
            news_engines: vec!["bing news".into()],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    /// Any OpenAI-compatible endpoint.
    pub base_url: String,
    /// Literal key, env:VAR_NAME or ${VAR_NAME}. Empty = no auth header.
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub timeout_secs: u64,
    /// Ask for JSON mode during classification. Some local servers reject it.
    pub json_mode: bool,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".into(),
            api_key: "env:OPENAI_API_KEY".into(),
            model: "gpt-4o-mini".into(),
            temperature: 0.2,
            max_tokens: 2048,
            timeout_secs: 120,
            json_mode: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingConfig {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub batch_size: usize,
    pub timeout_secs: u64,
}

impl Default for EmbeddingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            base_url: "https://api.openai.com/v1".into(),
            api_key: "env:OPENAI_API_KEY".into(),
            model: "text-embedding-3-small".into(),
            batch_size: 32,
            timeout_secs: 60,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub mode: Mode,
    /// Chat turns kept in the prompt.
    pub max_history: usize,
    /// Source chunks handed to the writer.
    pub context_chunks: usize,
    /// Hard cap on research context characters.
    pub max_context_chars: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            mode: Mode::Balanced,
            max_history: 8,
            context_chunks: 10,
            max_context_chars: 24_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// Directory for the SQLite database and uploads index.
    pub data_dir: String,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: "./data".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UploadsConfig {
    pub enabled: bool,
    pub max_files: usize,
    pub max_bytes: usize,
    pub max_chars: usize,
    pub chunks_per_file: usize,
    pub chunk_chars: usize,
    pub chunk_overlap: usize,
}

impl Default for UploadsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_files: 4,
            max_bytes: 10 * 1024 * 1024,
            max_chars: 200_000,
            chunks_per_file: 60,
            chunk_chars: 2_400,
            chunk_overlap: 240,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WidgetsConfig {
    pub enabled: bool,
    pub weather: bool,
    pub stocks: bool,
    pub calculations: bool,
    pub timeout_secs: u64,
}

impl Default for WidgetsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            weather: true,
            stocks: true,
            calculations: true,
            timeout_secs: 8,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaConfig {
    pub enabled: bool,
    pub max_results: usize,
    pub timeout_secs: u64,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_results: 10,
            timeout_secs: 15,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ProviderKind,
    pub base_url: String,
    /// Literal key, env:VAR_NAME or ${VAR_NAME}. Empty = no auth header.
    pub api_key: String,
    pub chat_models: Vec<String>,
    pub embedding_models: Vec<String>,
    pub default_chat_model: Option<String>,
    pub default_embedding_model: Option<String>,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: "openai".into(),
            name: "OpenAI".into(),
            kind: ProviderKind::Openai,
            base_url: ProviderKind::Openai.default_base_url().into(),
            api_key: "env:OPENAI_API_KEY".into(),
            chat_models: Vec::new(),
            embedding_models: Vec::new(),
            default_chat_model: None,
            default_embedding_model: None,
        }
    }
}

impl ProviderConfig {
    pub fn new(kind: ProviderKind, name: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            kind,
            base_url: kind.default_base_url().into(),
            api_key: kind.default_api_key().into(),
            ..Self::default()
        }
    }

    pub fn resolved_key(&self) -> String {
        resolve_secret(&self.api_key)
    }

    pub fn is_configured(&self) -> bool {
        let url = self.base_url.trim();
        !url.is_empty()
            && (url.starts_with("http://") || url.starts_with("https://"))
            && !self.id.trim().is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultsConfig {
    pub chat_provider: Option<String>,
    pub chat_model: Option<String>,
    pub embedding_provider: Option<String>,
    pub embedding_model: Option<String>,
    pub system_instructions: String,
}

impl Config {
    /// Load from an explicit path, then RUSTICA_CONFIG, then ./config.toml when
    /// it exists, then built-in defaults.
    pub fn load(explicit: Option<PathBuf>) -> Result<Self> {
        let default = Config::default_path();
        let path = explicit
            .or_else(|| env::var_os("RUSTICA_CONFIG").map(PathBuf::from))
            .or_else(|| default.is_file().then_some(default));
        let mut config = match path {
            Some(path) => {
                let raw = fs::read_to_string(&path)
                    .with_context(|| format!("reading config {}", path.display()))?;
                toml::from_str(&raw)
                    .with_context(|| format!("parsing config {}", path.display()))?
            }
            None => Config::default(),
        };
        config.apply_env();
        config.validate()?;
        Ok(config)
    }

    pub fn default_path() -> PathBuf {
        PathBuf::from("config.toml")
    }

    /// The config path that load would have used, if any.
    pub fn configured_path(explicit: Option<PathBuf>) -> Option<PathBuf> {
        explicit.or_else(|| env::var_os("RUSTICA_CONFIG").map(PathBuf::from))
    }

    pub fn template() -> &'static str {
        include_str!("../config.toml.example")
    }

    pub fn save_example(path: &Path, force: bool) -> Result<()> {
        if path.exists() && !force {
            bail!(
                "{} already exists (use --force to overwrite)",
                path.display()
            );
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
        }
        fs::write(path, Self::template()).with_context(|| format!("writing {}", path.display()))?;
        set_private_permissions(path);
        Ok(())
    }

    /// Persist the current configuration atomically with owner-only permissions.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
        }
        let encoded = toml::to_string_pretty(self).context("encoding config as TOML")?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, encoded).with_context(|| format!("writing {}", tmp.display()))?;
        set_private_permissions(&tmp);
        fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }

    pub fn data_dir(&self) -> PathBuf {
        PathBuf::from(self.storage.data_dir.trim())
    }

    /// Providers actually used at runtime. Legacy single-model configs are
    /// turned into one or two synthetic providers so the UI and API still see
    /// a provider list.
    pub fn effective_providers(&self) -> Vec<ProviderConfig> {
        let explicit: Vec<ProviderConfig> = self
            .providers
            .iter()
            .filter(|provider| provider.is_configured())
            .cloned()
            .collect();
        if !explicit.is_empty() {
            return explicit;
        }

        let chat_key = resolve_secret(&self.llm.api_key);
        let embed_key = resolve_secret(&self.embedding.api_key);
        let same_endpoint =
            self.llm.base_url.trim() == self.embedding.base_url.trim() && chat_key == embed_key;

        if same_endpoint {
            let mut provider = ProviderConfig {
                id: "default".into(),
                name: "Default provider".into(),
                kind: ProviderKind::Custom,
                base_url: self.llm.base_url.clone(),
                api_key: self.llm.api_key.clone(),
                chat_models: vec![self.llm.model.clone()],
                embedding_models: Vec::new(),
                default_chat_model: Some(self.llm.model.clone()),
                default_embedding_model: None,
            };
            if self.embedding.enabled {
                provider.embedding_models.push(self.embedding.model.clone());
                provider.default_embedding_model = Some(self.embedding.model.clone());
            }
            vec![provider]
        } else {
            let chat = ProviderConfig {
                id: "default-chat".into(),
                name: "Default chat provider".into(),
                kind: ProviderKind::Custom,
                base_url: self.llm.base_url.clone(),
                api_key: self.llm.api_key.clone(),
                chat_models: vec![self.llm.model.clone()],
                embedding_models: Vec::new(),
                default_chat_model: Some(self.llm.model.clone()),
                default_embedding_model: None,
            };
            if !self.embedding.enabled {
                return vec![chat];
            }
            let embedding = ProviderConfig {
                id: "default-embedding".into(),
                name: "Default embedding provider".into(),
                kind: ProviderKind::Custom,
                base_url: self.embedding.base_url.clone(),
                api_key: self.embedding.api_key.clone(),
                chat_models: Vec::new(),
                embedding_models: vec![self.embedding.model.clone()],
                default_chat_model: None,
                default_embedding_model: Some(self.embedding.model.clone()),
            };
            vec![chat, embedding]
        }
    }

    /// Resolve the default chat/embedding selection, honouring [defaults] and
    /// falling back to a sensible provider.
    pub fn effective_defaults(&self) -> DefaultsConfig {
        let providers = self.effective_providers();
        let mut defaults = self.defaults.clone();

        let chat_ok = defaults.chat_provider.as_deref().is_some_and(|id| {
            providers.iter().any(|provider| {
                provider.id == id
                    && provider
                        .chat_models
                        .iter()
                        .any(|model| Some(model.as_str()) == defaults.chat_model.as_deref())
            })
        });
        if !chat_ok {
            defaults.chat_provider = None;
            defaults.chat_model = None;
            for provider in &providers {
                if let Some(model) = provider
                    .default_chat_model
                    .as_ref()
                    .filter(|model| provider.chat_models.contains(model))
                    .or_else(|| provider.chat_models.first())
                {
                    defaults.chat_provider = Some(provider.id.clone());
                    defaults.chat_model = Some(model.clone());
                    break;
                }
            }
        }

        let embed_ok = defaults.embedding_provider.as_deref().is_some_and(|id| {
            providers.iter().any(|provider| {
                provider.id == id
                    && provider
                        .embedding_models
                        .iter()
                        .any(|model| Some(model.as_str()) == defaults.embedding_model.as_deref())
            })
        });
        if !embed_ok {
            defaults.embedding_provider = None;
            defaults.embedding_model = None;
            for provider in &providers {
                if let Some(model) = provider
                    .default_embedding_model
                    .as_ref()
                    .filter(|model| provider.embedding_models.contains(model))
                    .or_else(|| provider.embedding_models.first())
                {
                    defaults.embedding_provider = Some(provider.id.clone());
                    defaults.embedding_model = Some(model.clone());
                    break;
                }
            }
        }

        defaults
    }

    pub fn find_provider(&self, id: &str) -> Option<ProviderConfig> {
        self.effective_providers()
            .into_iter()
            .find(|provider| provider.id == id)
    }

    /// True when the configuration can answer a question without extra setup.
    ///
    /// This is intentionally stricter than [Config::validate]: the built-in
    /// defaults are valid TOML but still point at a placeholder OpenAI key.
    /// First-run onboarding uses this to decide whether the friendly setup
    /// wizard is needed.
    pub fn is_ready(&self) -> bool {
        if self.validate().is_err() {
            return false;
        }
        let defaults = self.effective_defaults();
        let Some(chat_provider) = defaults.chat_provider.as_deref() else {
            return false;
        };
        let Some(chat_model) = defaults.chat_model.as_deref() else {
            return false;
        };
        let Some(provider) = self.find_provider(chat_provider) else {
            return false;
        };
        if !provider.chat_models.iter().any(|model| model == chat_model) {
            return false;
        }
        if needs_key(provider.kind)
            && provider.resolved_key().trim().is_empty()
            && !is_local_url(&provider.base_url)
        {
            return false;
        }
        let search = self.search.searxng_url.trim();
        (search.starts_with("http://") || search.starts_with("https://"))
            && self.search.max_results > 0
    }

    pub fn validate(&self) -> Result<()> {
        if self.server.max_concurrent == 0 {
            bail!("server.max_concurrent must be at least 1");
        }
        if self.server.workers == 0 {
            bail!("server.workers must be at least 1");
        }
        if self.server.host.trim().is_empty() {
            bail!("server.host must not be empty");
        }
        if self.search.max_results == 0 {
            bail!("search.max_results must be at least 1");
        }
        if !self.search.searxng_url.starts_with("http://")
            && !self.search.searxng_url.starts_with("https://")
        {
            bail!("search.searxng_url must be an http(s) URL");
        }
        if self.agent.max_history == 0 || self.agent.context_chunks == 0 {
            bail!("agent.max_history and agent.context_chunks must be at least 1");
        }
        if self.llm.temperature < 0.0 || self.llm.temperature > 2.0 {
            bail!("llm.temperature must be between 0 and 2");
        }
        if self.llm.max_tokens == 0 {
            bail!("llm.max_tokens must be at least 1");
        }
        if self.uploads.max_files == 0 || self.uploads.max_bytes == 0 {
            bail!("uploads.max_files and uploads.max_bytes must be at least 1");
        }
        if self.uploads.chunk_chars == 0 {
            bail!("uploads.chunk_chars must be at least 1");
        }
        if self.uploads.chunk_overlap >= self.uploads.chunk_chars {
            bail!("uploads.chunk_overlap must be smaller than uploads.chunk_chars");
        }

        if !self.providers.is_empty() {
            let mut seen = std::collections::HashSet::new();
            for provider in &self.providers {
                if provider.id.trim().is_empty() || provider.name.trim().is_empty() {
                    bail!("each provider needs an id and a name");
                }
                if !provider.is_configured() {
                    bail!("provider '{}' has an invalid base_url", provider.id);
                }
                if !seen.insert(provider.id.trim()) {
                    bail!("duplicate provider id '{}'", provider.id);
                }
            }
        }

        let providers = self.effective_providers();
        if providers.is_empty() {
            bail!("configure at least one model provider");
        }
        let defaults = self.effective_defaults();
        if defaults.chat_provider.is_none() || defaults.chat_model.is_none() {
            bail!("no chat model is configured (add chat_models to a provider)");
        }
        for provider in &providers {
            if !provider.is_configured() {
                bail!("provider '{}' has an invalid base_url", provider.id);
            }
            if provider.chat_models.is_empty() && provider.embedding_models.is_empty() {
                bail!(
                    "provider '{}' has no models; add chat_models or embedding_models",
                    provider.name
                );
            }
        }
        Ok(())
    }

    fn apply_env(&mut self) {
        if let Some(value) = env::var_os("RUSTICA_SEARXNG_URL") {
            self.search.searxng_url = value.to_string_lossy().into_owned();
        }
        if let Some(value) = env::var_os("RUSTICA_LLM_BASE_URL") {
            self.llm.base_url = value.to_string_lossy().into_owned();
        }
        if let Some(value) = env::var_os("RUSTICA_LLM_MODEL") {
            self.llm.model = value.to_string_lossy().into_owned();
        }
        if let Some(value) = env::var_os("RUSTICA_LLM_API_KEY") {
            self.llm.api_key = value.to_string_lossy().into_owned();
        }
        if let Some(value) = env::var_os("RUSTICA_EMBEDDING_BASE_URL") {
            self.embedding.base_url = value.to_string_lossy().into_owned();
        }
        if let Some(value) = env::var_os("RUSTICA_EMBEDDING_MODEL") {
            self.embedding.model = value.to_string_lossy().into_owned();
        }
        if let Some(value) = env::var_os("RUSTICA_EMBEDDING_API_KEY") {
            self.embedding.api_key = value.to_string_lossy().into_owned();
        }
        if let Some(value) = env::var_os("RUSTICA_MODE") {
            if let Ok(mode) = value.to_string_lossy().parse::<Mode>() {
                self.agent.mode = mode;
            }
        }
        if let Some(value) = env::var_os("RUSTICA_DATA_DIR") {
            self.storage.data_dir = value.to_string_lossy().into_owned();
        }
    }
}

fn needs_key(kind: ProviderKind) -> bool {
    matches!(
        kind,
        ProviderKind::Openai
            | ProviderKind::Anthropic
            | ProviderKind::Gemini
            | ProviderKind::Custom
    )
}

fn is_local_url(base_url: &str) -> bool {
    let Ok(url) = url::Url::parse(base_url.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    if matches!(
        host,
        "localhost" | "127.0.0.1" | "0.0.0.0" | "::1" | "[::1]"
    ) {
        return true;
    }
    let Some(ip) = url.host() else {
        return false;
    };
    match ip {
        url::Host::Ipv4(ip) => ip.is_loopback() || ip.is_private(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
        url::Host::Domain(_) => false,
    }
}

/// Resolve env:VAR or ${VAR} secrets. An unset variable becomes an empty
/// string, which means "send no auth header".
pub fn resolve_secret(value: &str) -> String {
    let value = value.trim();
    if let Some(name) = value.strip_prefix("env:") {
        return env::var(name).unwrap_or_default();
    }
    if value.starts_with("${") && value.ends_with('}') && value.len() > 4 {
        let name = &value[4..value.len() - 1];
        return env::var(name).unwrap_or_default();
    }
    value.to_string()
}

fn set_private_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes() {
        assert_eq!("speed".parse::<Mode>().unwrap(), Mode::Speed);
        assert_eq!("QUALITY".parse::<Mode>().unwrap(), Mode::Quality);
        assert!("turbo".parse::<Mode>().is_err());
    }

    #[test]
    fn parses_provider_kinds() {
        assert_eq!(
            "openai".parse::<ProviderKind>().unwrap(),
            ProviderKind::Openai
        );
        assert_eq!(
            "LM-Studio".parse::<ProviderKind>().unwrap(),
            ProviderKind::Lmstudio
        );
        assert!("wat".parse::<ProviderKind>().is_err());
    }

    #[test]
    fn resolves_env_secrets() {
        env::set_var("RUSTICA_TEST_KEY", "secret-value");
        assert_eq!(resolve_secret("env:RUSTICA_TEST_KEY"), "secret-value");
        env::remove_var("RUSTICA_TEST_KEY");
        assert_eq!(resolve_secret("literal"), "literal");
        assert_eq!(resolve_secret("env:RUSTICA_TEST_MISSING"), "");
    }

    #[test]
    fn derives_providers_from_legacy_config() {
        let config = Config::default();
        let providers = config.effective_providers();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].chat_models, vec!["gpt-4o-mini"]);
        assert_eq!(
            providers[0].embedding_models,
            vec!["text-embedding-3-small"]
        );
        let defaults = config.effective_defaults();
        assert_eq!(defaults.chat_provider.as_deref(), Some("default"));
        assert_eq!(defaults.chat_model.as_deref(), Some("gpt-4o-mini"));
        assert_eq!(
            defaults.embedding_model.as_deref(),
            Some("text-embedding-3-small")
        );
    }

    #[test]
    fn derives_two_providers_when_endpoints_differ() {
        let mut config = Config::default();
        config.embedding.base_url = "http://127.0.0.1:11434/v1".into();
        config.embedding.api_key = "".into();
        config.llm.api_key = "env:OPENAI_API_KEY".into();
        let providers = config.effective_providers();
        assert_eq!(providers.len(), 2);
        let defaults = config.effective_defaults();
        assert_eq!(defaults.chat_provider.as_deref(), Some("default-chat"));
        assert_eq!(
            defaults.embedding_provider.as_deref(),
            Some("default-embedding")
        );
    }

    #[test]
    fn explicit_providers_win() {
        let config = Config {
            providers: vec![ProviderConfig {
                id: "local".into(),
                name: "Ollama".into(),
                kind: ProviderKind::Ollama,
                base_url: "http://127.0.0.1:11434/v1".into(),
                api_key: String::new(),
                chat_models: vec!["llama3.2".into()],
                embedding_models: vec![],
                default_chat_model: Some("llama3.2".into()),
                default_embedding_model: None,
            }],
            ..Config::default()
        };
        let defaults = config.effective_defaults();
        assert_eq!(defaults.chat_provider.as_deref(), Some("local"));
        assert_eq!(defaults.chat_model.as_deref(), Some("llama3.2"));
        assert!(defaults.embedding_provider.is_none());
        assert!(config.validate().is_ok());
    }

    #[test]
    fn readiness_needs_a_working_provider_and_search() {
        let mut config = Config::default();
        assert!(!config.is_ready());

        config.providers = vec![ProviderConfig {
            id: "local".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434/v1".into(),
            api_key: String::new(),
            chat_models: vec!["llama3.2".into()],
            embedding_models: Vec::new(),
            default_chat_model: Some("llama3.2".into()),
            default_embedding_model: None,
        }];
        config.defaults.chat_provider = Some("local".into());
        config.defaults.chat_model = Some("llama3.2".into());
        config.defaults.embedding_provider = None;
        config.defaults.embedding_model = None;
        config.search.searxng_url = "http://127.0.0.1:8080".into();
        assert!(config.is_ready());

        config.search.searxng_url = String::new();
        assert!(!config.is_ready());
        config.search.searxng_url = "http://127.0.0.1:8080".into();

        config.providers[0].kind = ProviderKind::Openai;
        config.providers[0].base_url = "https://api.openai.com/v1".into();
        config.providers[0].api_key = String::new();
        assert!(!config.is_ready());
        config.providers[0].api_key = "sk-test".into();
        assert!(config.is_ready());
    }

    #[test]
    fn rejects_invalid_config() {
        let mut config = Config::default();
        config.search.max_results = 0;
        assert!(config.validate().is_err());
        config.search.max_results = 5;
        config.server.workers = 2;
        assert!(config.validate().is_ok());
        config.providers = vec![ProviderConfig {
            id: "x".into(),
            base_url: "not-a-url".into(),
            chat_models: vec!["m".into()],
            ..ProviderConfig::default()
        }];
        assert!(config.validate().is_err());
    }

    #[test]
    fn saves_and_reloads_private_config() {
        let dir = std::env::temp_dir().join(format!("rustica-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let mut config = Config::default();
        config.llm.model = "test-model".into();
        config.save_to(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("test-model"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let loaded: Config = toml::from_str(&raw).unwrap();
        assert_eq!(loaded.llm.model, "test-model");
        std::fs::remove_dir_all(&dir).ok();
    }
}
