//! Rustica core: a small, low-memory answer engine.
//!
//! Pipeline: classify the question -> search (SearXNG) -> scrape and chunk
//! pages -> rank with embeddings (optional) -> write a cited answer with an
//! OpenAI-compatible chat model.

pub mod agent;
pub mod config;
pub mod embed;
pub mod llm;
pub mod prompts;
pub mod provider;
pub mod scrape;
pub mod search;
pub mod store;
pub mod text;
pub mod uploads;
pub mod widgets;

pub use agent::{Answer, AnswerEvent, AskRequest, Engine, Source, SourceKind};
pub use config::{
    AgentConfig, Config, DefaultsConfig, EmbeddingConfig, LlmConfig, Mode, ProviderConfig,
    ProviderKind, SearchConfig, ServerConfig, UploadsConfig, WidgetsConfig,
};
pub use llm::Message;
pub use provider::{ChatClient, Embedder, ModelInfo, ModelRef, Registry};
pub use store::{Chat, FileRecord, StoredMessage};
pub use uploads::Extracted;
pub use widgets::{Widget, WidgetFlags, Widgets};
