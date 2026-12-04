use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{header, HeaderValue, Response, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::StreamExt;
use rustica_core::agent::{AnswerEvent, AskRequest};
use rustica_core::config::{Mode, ProviderConfig, ProviderKind};
use rustica_core::search::SearchClient;
use rustica_core::store::{MessagePayload, NewChunk, Store};
use rustica_core::text::truncate_chars;
use rustica_core::uploads;
use rustica_core::{Config, Engine, ModelRef, Registry};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, RwLock, Semaphore};
use tokio_stream::wrappers::ReceiverStream;

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const STYLE_CSS: &str = include_str!("../web/style.css");
const FAVICON_SVG: &str = include_str!("../web/favicon.svg");
const SETUP_HTML: &str = include_str!("../web/setup.html");
const SETUP_JS: &str = include_str!("../web/setup.js");
const SETUP_CSS: &str = include_str!("../web/setup.css");

#[derive(Clone)]
struct AppState {
    engine: Arc<RwLock<Engine>>,
    config: Arc<RwLock<Config>>,
    config_path: Option<PathBuf>,
    store: Option<Arc<Store>>,
    slots: Arc<Semaphore>,
    setup_required: Arc<AtomicBool>,
}

pub async fn run(
    config: Config,
    config_path: Option<PathBuf>,
    setup_required: bool,
    auto_open: bool,
) -> Result<()> {
    let store = match Store::open(config.data_dir().join("rustica.db")) {
        Ok(store) => Some(Arc::new(store)),
        Err(err) => {
            tracing::warn!("persistence disabled: {err:#}");
            None
        }
    };
    let engine = Engine::with_store(config.clone(), store.clone())?;
    let state = AppState {
        engine: Arc::new(RwLock::new(engine)),
        config: Arc::new(RwLock::new(config.clone())),
        config_path,
        store,
        slots: Arc::new(Semaphore::new(config.server.max_concurrent.max(1))),
        setup_required: Arc::new(AtomicBool::new(setup_required)),
    };

    let app = Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/style.css", get(style_css))
        .route("/favicon.svg", get(favicon))
        .route("/setup", get(setup_page))
        .route("/setup.js", get(setup_js))
        .route("/setup.css", get(setup_css))
        .route("/api/setup/status", get(setup_status))
        .route("/api/setup/detect", post(setup_detect))
        .route("/api/setup/models", post(setup_models))
        .route("/api/setup/search", post(setup_search))
        .route("/api/setup/complete", post(setup_save))
        .route("/api/health", get(health))
        .route("/api/config", get(config_view))
        .route("/api/config/setup-complete", post(setup_complete))
        .route("/api/settings", put(update_settings))
        .route("/api/providers", get(list_providers))
        .route("/api/providers/{id}/models", get(provider_models))
        .route("/api/chats", get(list_chats).post(create_chat))
        .route(
            "/api/chats/{id}",
            get(chat_detail).patch(rename_chat).delete(delete_chat),
        )
        .route("/api/chat", post(chat))
        .route("/api/search", post(search))
        .route("/api/suggestions", post(suggestions))
        .route("/api/discover", post(discover))
        .route("/api/media", post(media))
        .route("/api/images", post(images))
        .route("/api/videos", post(videos))
        .route("/api/weather", get(weather))
        .route("/api/uploads", get(list_uploads).post(upload_documents))
        .route("/api/uploads/{id}", delete(delete_upload))
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
        .with_state(state);

    let address = format!("{}:{}", config.server.host, config.server.port);
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .with_context(|| format!("binding {address}"))?;
    tracing::info!(
        "Rustica listening on http://{} (model {}, workers capped at {})",
        listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or(address),
        config.llm.model,
        config.server.workers
    );

    if setup_required {
        let browser_host = match config.server.host.trim() {
            "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
            "::1" => "[::1]",
            host => host,
        };
        let setup_url = format!("http://{browser_host}:{}/setup", config.server.port);
        println!();
        println!("  Welcome to Rustica! First-time setup is ready:");
        println!("  {setup_url}");
        println!();
        if auto_open {
            println!("  A browser should open automatically. If it does not, copy the link above.");
        } else {
            println!("  Open the link above in a browser to finish setup.");
        }
        println!("  This guided setup takes about two minutes; nothing leaves your computer");
        println!("  except the model/search requests you choose to configure.");
        println!();
        if auto_open {
            open_browser(&setup_url);
        }
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("HTTP server error")
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutting down");
}

async fn index(State(state): State<AppState>) -> Response<Body> {
    if state.setup_required.load(Ordering::Relaxed) {
        return setup_redirect();
    }
    page(INDEX_HTML, "text/html; charset=utf-8", "no-cache")
}

fn setup_redirect() -> Response<Body> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    response
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static("/setup"));
    response
}

fn open_browser(url: &str) {
    if std::env::var_os("RUSTICA_NO_BROWSER").is_some() {
        return;
    }
    #[cfg(target_os = "macos")]
    let (command, args) = ("open", vec![url]);
    #[cfg(target_os = "windows")]
    let (command, args) = ("cmd", vec!["/C", "start", "", url]);
    #[cfg(all(unix, not(target_os = "macos")))]
    let (command, args) = ("xdg-open", vec![url]);
    let _ = std::process::Command::new(command)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

async fn app_js() -> Response<Body> {
    page(APP_JS, "text/javascript; charset=utf-8", "no-cache")
}

async fn style_css() -> Response<Body> {
    page(STYLE_CSS, "text/css; charset=utf-8", "no-cache")
}

async fn favicon() -> Response<Body> {
    page(FAVICON_SVG, "image/svg+xml", "public, max-age=86400")
}

fn page(content: &'static str, content_type: &'static str, cache: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::from(content));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data: https:; media-src 'self' https:;              style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self';              frame-src 'self' https:; base-uri 'none'; form-action 'self'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

async fn setup_page() -> Response<Body> {
    page(SETUP_HTML, "text/html; charset=utf-8", "no-cache")
}

async fn setup_js() -> Response<Body> {
    page(SETUP_JS, "text/javascript; charset=utf-8", "no-cache")
}

async fn setup_css() -> Response<Body> {
    page(SETUP_CSS, "text/css; charset=utf-8", "no-cache")
}

async fn setup_status(State(state): State<AppState>) -> Json<Value> {
    let config = state.config.read().await;
    let path = state
        .config_path
        .clone()
        .unwrap_or_else(Config::default_path);
    Json(json!({
        "needs_setup": state.setup_required.load(Ordering::Relaxed),
        "config_path": path.display().to_string(),
        "searxng_url": config.search.searxng_url,
        "mode": config.agent.mode,
        "uploads": config.uploads.enabled,
        "widgets": config.widgets.enabled,
        "media": config.media.enabled,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

const LOCAL_MODEL_CANDIDATES: &[(&str, ProviderKind, &str)] = &[
    ("Ollama", ProviderKind::Ollama, "http://127.0.0.1:11434/v1"),
    (
        "LM Studio",
        ProviderKind::Lmstudio,
        "http://127.0.0.1:1234/v1",
    ),
    (
        "Lemonade",
        ProviderKind::Lemonade,
        "http://127.0.0.1:13305/api/v1",
    ),
    (
        "Local OpenAI-compatible server",
        ProviderKind::Openai,
        "http://127.0.0.1:8000/v1",
    ),
];

async fn setup_detect() -> Json<Value> {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_millis(900))
        .build()
    {
        Ok(client) => client,
        Err(_) => return Json(json!({ "found": [] })),
    };
    let probes = LOCAL_MODEL_CANDIDATES.iter().map(|(name, kind, base_url)| {
        let client = client.clone();
        let name = *name;
        let kind = *kind;
        async move {
            let url = format!("{}/models", base_url.trim_end_matches('/'));
            let response = client.get(url).send().await.ok()?;
            if !response.status().is_success() {
                return None;
            }
            let value: Value = response.json().await.ok()?;
            let mut models: Vec<String> = value
                .get("data")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.get("id").and_then(Value::as_str))
                        .map(str::to_string)
                        .filter(|model| !model.trim().is_empty())
                        .take(50)
                        .collect()
                })
                .unwrap_or_default();
            if models.is_empty() {
                return None;
            }
            models.sort();
            models.dedup();
            Some(json!({
                "name": name,
                "type": kind,
                "base_url": base_url,
                "models": models,
            }))
        }
    });
    let found: Vec<Value> = futures_util::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .collect();
    Json(json!({ "found": found }))
}

#[derive(Debug, Deserialize)]
struct SetupProbe {
    #[serde(rename = "type")]
    kind: ProviderKind,
    base_url: String,
    #[serde(default)]
    api_key: String,
}

async fn setup_models(
    State(state): State<AppState>,
    Json(request): Json<SetupProbe>,
) -> Response<Body> {
    let base_url = match normalize_base_url(&request.base_url) {
        Ok(url) => url,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, message),
    };
    let mut probe = state.config.read().await.clone();
    probe.providers = vec![ProviderConfig {
        id: "setup".into(),
        name: "Setup check".into(),
        kind: request.kind,
        base_url,
        api_key: request.api_key,
        chat_models: vec!["setup-probe".into()],
        embedding_models: Vec::new(),
        default_chat_model: Some("setup-probe".into()),
        default_embedding_model: None,
    }];
    probe.llm.model = "setup-probe".into();
    probe.embedding.enabled = false;
    probe.media.enabled = false;
    probe.widgets.enabled = false;
    probe.uploads.enabled = false;
    probe.defaults.chat_provider = Some("setup".into());
    probe.defaults.chat_model = Some("setup-probe".into());
    probe.defaults.embedding_provider = None;
    probe.defaults.embedding_model = None;
    if let Err(err) = probe.validate() {
        return api_error(StatusCode::BAD_REQUEST, format!("{err:#}"));
    }
    let registry = match Registry::new(&probe) {
        Ok(registry) => registry,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("{err:#}")),
    };
    match registry.discover_models("setup").await {
        Ok(models) => {
            let embedding_models: Vec<String> = models
                .iter()
                .filter(|model| looks_like_embedding_model(model))
                .cloned()
                .collect();
            Json(json!({ "models": models, "embedding_models": embedding_models })).into_response()
        }
        Err(err) => api_error(
            StatusCode::BAD_GATEWAY,
            format!("Could not reach that model server: {err:#}"),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct SetupSearch {
    searxng_url: String,
}

async fn setup_search(
    State(state): State<AppState>,
    Json(request): Json<SetupSearch>,
) -> Response<Body> {
    let url = match normalize_base_url(&request.searxng_url) {
        Ok(url) => url,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, message),
    };
    let mut search = state.config.read().await.search.clone();
    search.searxng_url = url;
    search.timeout_secs = search.timeout_secs.clamp(3, 15);
    let client = match SearchClient::new(&search) {
        Ok(client) => client,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("{err:#}")),
    };
    match client
        .search("Rustica setup check", &search.categories)
        .await
    {
        Ok(hits) => Json(json!({ "results": hits.len() })).into_response(),
        Err(err) => api_error(
            StatusCode::BAD_GATEWAY,
            format!("Could not reach SearXNG: {err:#}"),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct SetupProvider {
    #[serde(rename = "type")]
    kind: ProviderKind,
    base_url: String,
    #[serde(default)]
    api_key: String,
    model: String,
    #[serde(default)]
    embedding_model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SetupComplete {
    provider: SetupProvider,
    searxng_url: String,
    #[serde(default)]
    mode: Option<Mode>,
    #[serde(default)]
    uploads: Option<bool>,
    #[serde(default)]
    widgets: Option<bool>,
    #[serde(default)]
    media: Option<bool>,
    #[serde(default)]
    system_instructions: Option<String>,
}

async fn setup_save(
    State(state): State<AppState>,
    Json(request): Json<SetupComplete>,
) -> Response<Body> {
    let base_url = match normalize_base_url(&request.provider.base_url) {
        Ok(url) => url,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, message),
    };
    let searxng_url = match normalize_base_url(&request.searxng_url) {
        Ok(url) => url,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, message),
    };
    let model = request.provider.model.trim().to_string();
    if model.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Choose a chat model first");
    }
    let embedding_model = request
        .provider
        .embedding_model
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    let api_key = request.provider.api_key.trim().to_string();

    let mut config = state.config.read().await.clone();
    config.providers = vec![ProviderConfig {
        id: "default".into(),
        name: provider_label(request.provider.kind).into(),
        kind: request.provider.kind,
        base_url: base_url.clone(),
        api_key: api_key.clone(),
        chat_models: vec![model.clone()],
        embedding_models: embedding_model.iter().cloned().collect(),
        default_chat_model: Some(model.clone()),
        default_embedding_model: embedding_model.clone(),
    }];
    config.llm.base_url = base_url.clone();
    config.llm.api_key = api_key.clone();
    config.llm.model = model.clone();
    config.embedding.enabled = embedding_model.is_some();
    config.embedding.base_url = base_url;
    config.embedding.api_key = api_key;
    config.embedding.model = embedding_model.clone().unwrap_or_default();
    config.defaults.chat_provider = Some("default".into());
    config.defaults.chat_model = Some(model);
    config.defaults.embedding_provider = embedding_model.as_ref().map(|_| "default".to_string());
    config.defaults.embedding_model = embedding_model;
    config.defaults.system_instructions = request
        .system_instructions
        .as_deref()
        .map(|instructions| truncate_chars(instructions.trim(), 6_000))
        .unwrap_or_default();
    config.search.searxng_url = searxng_url;
    config.agent.mode = request.mode.unwrap_or(Mode::Balanced);
    config.uploads.enabled = request.uploads.unwrap_or(true);
    config.widgets.enabled = request.widgets.unwrap_or(true);
    config.media.enabled = request.media.unwrap_or(true);

    if let Err(err) = config.validate() {
        return api_error(StatusCode::BAD_REQUEST, format!("{err:#}"));
    }
    let engine = match Engine::with_store(config.clone(), state.store.clone()) {
        Ok(engine) => engine,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("{err:#}")),
    };
    let path = state
        .config_path
        .clone()
        .unwrap_or_else(Config::default_path);
    if let Err(err) = config.save_to(&path) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not save your settings: {err:#}"),
        );
    }
    *state.engine.write().await = engine;
    *state.config.write().await = config;
    state.setup_required.store(false, Ordering::Relaxed);
    Json(json!({
        "ok": true,
        "config_path": path.display().to_string(),
    }))
    .into_response()
}

fn provider_label(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Openai => "OpenAI",
        ProviderKind::Anthropic => "Anthropic",
        ProviderKind::Gemini => "Google Gemini",
        ProviderKind::Ollama => "Ollama (local)",
        ProviderKind::Lmstudio => "LM Studio (local)",
        ProviderKind::Lemonade => "Lemonade (local)",
        ProviderKind::Custom => "Custom provider",
    }
}

fn looks_like_embedding_model(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.contains("embed") || model.contains("bge") || model.contains("e5-")
}

fn normalize_base_url(raw: &str) -> std::result::Result<String, String> {
    let url = raw.trim().trim_end_matches('/').to_string();
    if url.is_empty() {
        return Err("Enter a server address".into());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("Server addresses must start with http:// or https://".into());
    }
    if url::Url::parse(&url).is_err() {
        return Err("That server address does not look valid".into());
    }
    Ok(url)
}

fn defaults_json(config: &Config) -> Value {
    let defaults = config.effective_defaults();
    json!({
        "chat_provider": defaults.chat_provider,
        "chat_model": defaults.chat_model,
        "embedding_provider": defaults.embedding_provider,
        "embedding_model": defaults.embedding_model,
    })
}

fn provider_json(provider: &ProviderConfig) -> Value {
    json!({
        "id": provider.id,
        "name": provider.name,
        "type": provider.kind,
        "base_url": provider.base_url,
        "model": provider.default_chat_model,
        "chat_models": provider.chat_models,
        "embedding_models": provider.embedding_models,
        "default_chat_model": provider.default_chat_model,
        "default_embedding_model": provider.default_embedding_model,
        "configured": provider.is_configured(),
        "has_key": !provider.resolved_key().trim().is_empty(),
    })
}

fn config_json(config: &Config) -> Value {
    let providers: Vec<Value> = config
        .effective_providers()
        .iter()
        .map(provider_json)
        .collect();
    json!({
        "app": "rustica",
        "version": env!("CARGO_PKG_VERSION"),
        "mode": config.agent.mode,
        "llm": { "model": config.llm.model, "base_url": config.llm.base_url },
        "embedding": { "enabled": config.embedding.enabled, "model": config.embedding.model },
        "search": {
            "searxng_url": config.search.searxng_url,
            "max_results": config.search.max_results,
        },
        "defaults": defaults_json(config),
        "providers": providers,
        "uploads": {
            "enabled": config.uploads.enabled,
            "max_files": config.uploads.max_files,
            "max_bytes": config.uploads.max_bytes,
            "chunks_per_file": config.uploads.chunks_per_file,
        },
        "widgets": {
            "enabled": config.widgets.enabled,
            "weather": config.widgets.weather,
            "stocks": config.widgets.stocks,
            "calculations": config.widgets.calculations,
        },
        "media": {
            "enabled": config.media.enabled,
            "max_results": config.media.max_results,
        },
        "sources": ["web", "academic", "discussions"],
    })
}

async fn config_view(State(state): State<AppState>) -> Json<Value> {
    let config = state.config.read().await;
    Json(config_json(&config))
}

async fn setup_complete() -> Json<Value> {
    Json(json!({ "setupComplete": true }))
}

async fn list_providers(State(state): State<AppState>) -> Json<Value> {
    let config = state.config.read().await;
    let providers: Vec<Value> = config
        .effective_providers()
        .iter()
        .map(provider_json)
        .collect();
    Json(json!({ "providers": providers, "defaults": defaults_json(&config) }))
}

async fn provider_models(
    State(state): State<AppState>,
    Path(provider_id): Path<String>,
) -> Response<Body> {
    let engine = state.engine.read().await.clone();
    match engine.discover_models(&provider_id).await {
        Ok(models) => Json(json!({ "provider": provider_id, "models": models })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

fn api_error(status: StatusCode, message: impl Into<String>) -> Response<Body> {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn validate_request(request: &AskRequest) -> Result<(), String> {
    let message = request.message.trim();
    if message.is_empty() {
        return Err("message must not be empty".into());
    }
    if message.chars().count() > 8_000 {
        return Err("message is too long (max 8000 characters)".into());
    }
    if request.history.len() > 64 {
        return Err("history is too long (max 64 messages)".into());
    }
    Ok(())
}

async fn chat(State(state): State<AppState>, Json(request): Json<AskRequest>) -> Response<Body> {
    if let Err(message) = validate_request(&request) {
        return api_error(StatusCode::BAD_REQUEST, message);
    }
    let permit = match Arc::clone(&state.slots).try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            return api_error(
                StatusCode::TOO_MANY_REQUESTS,
                "too many answers in flight; try again shortly",
            )
        }
    };

    let store = state.store.clone();
    let title = truncate_chars(request.message.trim(), 60);
    let mut chat_id = request.chat_id.clone();
    if let Some(store) = &store {
        if let Some(id) = &chat_id {
            match store.get_chat(id).await {
                Ok(Some(_)) => {}
                Ok(None) => return api_error(StatusCode::NOT_FOUND, "chat not found"),
                Err(err) => return api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
            }
        } else {
            match store.create_chat(&title).await {
                Ok(chat) => chat_id = Some(chat.id),
                Err(err) => return api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
            }
        }
        if let Some(id) = &chat_id {
            let payload = MessagePayload::default();
            if let Err(err) = store
                .add_message(id, "user", &request.message, payload)
                .await
            {
                tracing::warn!("could not save user message: {err:#}");
            }
        }
    }

    let engine = state.engine.read().await.clone();
    let (tx, rx) = mpsc::channel::<AnswerEvent>(64);
    let store_task = store.clone();
    let chat_id_task = chat_id.clone();
    tokio::spawn(async move {
        let _permit = permit;
        match engine.answer_stream(request, tx).await {
            Ok(answer) => {
                if let (Some(store), Some(id)) = (store_task, chat_id_task) {
                    let payload = MessagePayload {
                        sources: json!(answer.sources),
                        widgets: json!(answer.widgets),
                        media: json!(answer.media),
                    };
                    if let Err(err) = store
                        .add_message(&id, "assistant", &answer.answer, payload)
                        .await
                    {
                        tracing::warn!("could not save assistant message: {err:#}");
                    }
                }
            }
            Err(err) => tracing::warn!("answer failed: {err:#}"),
        }
    });

    let stream = ReceiverStream::new(rx).map(|event| Ok::<Event, Infallible>(to_sse(event)));
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response();
    if let Some(id) = chat_id {
        if let Ok(value) = HeaderValue::from_str(&id) {
            response.headers_mut().insert("x-chat-id", value);
        }
    }
    response
}

async fn search(State(state): State<AppState>, Json(request): Json<AskRequest>) -> Response<Body> {
    if let Err(message) = validate_request(&request) {
        return api_error(StatusCode::BAD_REQUEST, message);
    }
    let permit = match Arc::clone(&state.slots).try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            return api_error(
                StatusCode::TOO_MANY_REQUESTS,
                "too many answers in flight; try again shortly",
            )
        }
    };
    let engine = state.engine.read().await.clone();
    let answer = engine.answer(request).await;
    drop(permit);
    match answer {
        Ok(answer) => Json(answer).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn suggestions(
    State(state): State<AppState>,
    Json(request): Json<SuggestionsRequest>,
) -> Response<Body> {
    if request.history.len() > 64 {
        return api_error(StatusCode::BAD_REQUEST, "history is too long");
    }
    let engine = state.engine.read().await.clone();
    match engine
        .suggestions(&request.history, request.chat_model.as_ref())
        .await
    {
        Ok(suggestions) => Json(json!({ "suggestions": suggestions })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn discover(
    State(state): State<AppState>,
    Json(request): Json<DiscoverRequest>,
) -> Response<Body> {
    let limit = if request.preview { 4 } else { 12 };
    let engine = state.engine.read().await.clone();
    match engine.discover(&request.topic, limit).await {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn media(State(state): State<AppState>, Json(request): Json<MediaRequest>) -> Response<Body> {
    let engine = state.engine.read().await.clone();
    match engine
        .media_search(
            &request.query,
            &request.selected_media(),
            request.chat_model.as_ref(),
        )
        .await
    {
        Ok(items) => Json(json!({ "media": items })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn images(
    State(state): State<AppState>,
    Json(request): Json<MediaRequest>,
) -> Response<Body> {
    let engine = state.engine.read().await.clone();
    let kinds = vec![rustica_core::search::MediaKind::Images];
    match engine
        .media_search(&request.query, &kinds, request.chat_model.as_ref())
        .await
    {
        Ok(items) => Json(json!({ "images": items })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn videos(
    State(state): State<AppState>,
    Json(request): Json<MediaRequest>,
) -> Response<Body> {
    let engine = state.engine.read().await.clone();
    let kinds = vec![rustica_core::search::MediaKind::Videos];
    match engine
        .media_search(&request.query, &kinds, request.chat_model.as_ref())
        .await
    {
        Ok(items) => Json(json!({ "videos": items })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn weather(
    State(state): State<AppState>,
    Query(query): Query<WeatherQuery>,
) -> Response<Body> {
    let location = query.location.unwrap_or_default();
    if location.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "location must not be empty");
    }
    let engine = state.engine.read().await.clone();
    match engine.weather_widget(&location).await {
        Ok(Some(widget)) => Json(json!({ "widget": widget })).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, "no weather found for that location"),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn upload_documents(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Response<Body> {
    let config = state.config.read().await.clone();
    if !config.uploads.enabled {
        return api_error(StatusCode::FORBIDDEN, "uploads are disabled");
    }
    let store = match &state.store {
        Some(store) => Arc::clone(store),
        None => return api_error(StatusCode::SERVICE_UNAVAILABLE, "storage is unavailable"),
    };
    let engine = state.engine.read().await.clone();
    let mut records = Vec::new();
    let mut file_count = 0usize;

    while let Some(field) = match multipart.next_field().await {
        Ok(field) => field,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("reading upload: {err}")),
    } {
        if field.name() != Some("file") {
            continue;
        }
        file_count += 1;
        if file_count > config.uploads.max_files.max(1) {
            return api_error(StatusCode::BAD_REQUEST, "too many files in one upload");
        }
        let name = field
            .file_name()
            .map(str::to_string)
            .unwrap_or_else(|| "upload".to_string());
        let mime = field.content_type().map(str::to_string).unwrap_or_default();
        let bytes = match field.bytes().await {
            Ok(bytes) => bytes,
            Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("reading file: {err}")),
        };
        if bytes.len() > config.uploads.max_bytes {
            return api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "file exceeds uploads.max_bytes",
            );
        }
        let extracted = match uploads::extract(&name, &mime, &bytes, &config.uploads) {
            Ok(extracted) => extracted,
            Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("{err:#}")),
        };
        let text = if extracted.image {
            match engine
                .describe_image(&extracted.name, &extracted.mime, &bytes, None)
                .await
            {
                Ok(text) => text,
                Err(err) => return api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
            }
        } else {
            extracted.text.unwrap_or_default()
        };
        if text.trim().is_empty() {
            return api_error(
                StatusCode::BAD_REQUEST,
                "the file contained no readable text",
            );
        }
        let chunks = uploads::chunk_document(&text, &config.uploads);
        if chunks.is_empty() {
            return api_error(
                StatusCode::BAD_REQUEST,
                "the file contained no readable text",
            );
        }
        let embeddings = engine
            .embed_texts(&chunks, None)
            .await
            .unwrap_or_else(|err| {
                tracing::warn!("upload embeddings unavailable: {err:#}");
                Vec::new()
            });
        let new_chunks: Vec<NewChunk> = chunks
            .iter()
            .enumerate()
            .map(|(index, content)| NewChunk {
                content: content.clone(),
                embedding: embeddings.get(index).cloned().unwrap_or_default(),
            })
            .collect();
        match store
            .save_file(
                &extracted.name,
                &extracted.mime,
                extracted.size as i64,
                text.chars().count() as i64,
                new_chunks,
            )
            .await
        {
            Ok(record) => records.push(record),
            Err(err) => return api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
        }
    }

    if records.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "no files were uploaded");
    }
    Json(json!({ "files": records })).into_response()
}

async fn list_uploads(State(state): State<AppState>) -> Response<Body> {
    let store = match &state.store {
        Some(store) => Arc::clone(store),
        None => return Json(json!({ "files": [] })).into_response(),
    };
    match store.list_files().await {
        Ok(files) => Json(json!({ "files": files })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn delete_upload(State(state): State<AppState>, Path(id): Path<String>) -> Response<Body> {
    let store = match &state.store {
        Some(store) => Arc::clone(store),
        None => return api_error(StatusCode::SERVICE_UNAVAILABLE, "storage is unavailable"),
    };
    match store.delete_file(&id).await {
        Ok(true) => Json(json!({ "deleted": true })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, "file not found"),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn list_chats(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Response<Body> {
    let store = match &state.store {
        Some(store) => Arc::clone(store),
        None => return Json(json!({ "chats": [] })).into_response(),
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    match store.list_chats(limit).await {
        Ok(chats) => Json(json!({ "chats": chats })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn create_chat(
    State(state): State<AppState>,
    Json(request): Json<CreateChat>,
) -> Response<Body> {
    let store = match &state.store {
        Some(store) => Arc::clone(store),
        None => return api_error(StatusCode::SERVICE_UNAVAILABLE, "storage is unavailable"),
    };
    let title = request.title.unwrap_or_default();
    match store.create_chat(&title).await {
        Ok(chat) => Json(json!({ "chat": chat })).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn chat_detail(State(state): State<AppState>, Path(id): Path<String>) -> Response<Body> {
    let store = match &state.store {
        Some(store) => Arc::clone(store),
        None => return api_error(StatusCode::SERVICE_UNAVAILABLE, "storage is unavailable"),
    };
    let chat = match store.get_chat(&id).await {
        Ok(Some(chat)) => chat,
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "chat not found"),
        Err(err) => return api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    };
    let messages = match store.messages(&id).await {
        Ok(messages) => messages,
        Err(err) => return api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    };
    Json(json!({ "chat": chat, "messages": messages })).into_response()
}

async fn rename_chat(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<RenameChat>,
) -> Response<Body> {
    let store = match &state.store {
        Some(store) => Arc::clone(store),
        None => return api_error(StatusCode::SERVICE_UNAVAILABLE, "storage is unavailable"),
    };
    match store.rename_chat(&id, &request.title).await {
        Ok(true) => Json(json!({ "renamed": true })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, "chat not found"),
        Err(err) => api_error(StatusCode::BAD_REQUEST, format!("{err:#}")),
    }
}

async fn delete_chat(State(state): State<AppState>, Path(id): Path<String>) -> Response<Body> {
    let store = match &state.store {
        Some(store) => Arc::clone(store),
        None => return api_error(StatusCode::SERVICE_UNAVAILABLE, "storage is unavailable"),
    };
    match store.delete_chat(&id).await {
        Ok(true) => Json(json!({ "deleted": true })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, "chat not found"),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, format!("{err:#}")),
    }
}

async fn update_settings(
    State(state): State<AppState>,
    Json(update): Json<SettingsUpdate>,
) -> Response<Body> {
    let mut config = state.config.read().await.clone();
    if let Some(mode) = update.mode {
        config.agent.mode = mode;
    }
    if let Some(instructions) = update.system_instructions {
        config.defaults.system_instructions = truncate_chars(instructions.trim(), 6_000);
    }
    if let Some(providers) = update.providers {
        if providers.len() > 16 {
            return api_error(StatusCode::BAD_REQUEST, "at most 16 providers are allowed");
        }
        let mut normalized = Vec::with_capacity(providers.len());
        for mut provider in providers {
            let id = provider.id.trim().to_string();
            if id.is_empty()
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "provider ids may only contain letters, digits, '-' '_' and '.'",
                );
            }
            if provider.name.trim().is_empty() || provider.base_url.trim().is_empty() {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "each provider needs a name and a base_url",
                );
            }
            if provider.api_key.trim().is_empty() {
                if let Some(existing) = config.providers.iter().find(|old| old.id == id) {
                    provider.api_key = existing.api_key.clone();
                }
            }
            provider.id = id;
            provider.name = truncate_chars(provider.name.trim(), 80);
            provider.base_url = provider.base_url.trim().trim_end_matches('/').to_string();
            provider.chat_models = normalize_models(provider.chat_models);
            provider.embedding_models = normalize_models(provider.embedding_models);
            normalized.push(provider);
        }
        config.providers = normalized;
    }
    if let Some(provider) = update.chat_provider {
        let provider = provider.trim();
        config.defaults.chat_provider = (!provider.is_empty()).then(|| provider.to_string());
    }
    if let Some(model) = update.chat_model {
        let model = model.trim();
        config.defaults.chat_model = (!model.is_empty()).then(|| model.to_string());
    }
    if let Some(provider) = update.embedding_provider {
        let provider = provider.trim();
        config.defaults.embedding_provider = (!provider.is_empty()).then(|| provider.to_string());
    }
    if let Some(model) = update.embedding_model {
        let model = model.trim();
        config.defaults.embedding_model = (!model.is_empty()).then(|| model.to_string());
    }
    if let Some(enabled) = update.media_enabled {
        config.media.enabled = enabled;
    }
    if let Some(enabled) = update.widgets_enabled {
        config.widgets.enabled = enabled;
    }
    if let Some(enabled) = update.uploads_enabled {
        config.uploads.enabled = enabled;
    }
    if let Some(enabled) = update.weather_enabled {
        config.widgets.weather = enabled;
    }
    if let Some(enabled) = update.stocks_enabled {
        config.widgets.stocks = enabled;
    }
    if let Some(enabled) = update.calculations_enabled {
        config.widgets.calculations = enabled;
    }

    if let Err(err) = config.validate() {
        return api_error(StatusCode::BAD_REQUEST, format!("{err:#}"));
    }
    let engine = match Engine::with_store(config.clone(), state.store.clone()) {
        Ok(engine) => engine,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("{err:#}")),
    };
    let path = state
        .config_path
        .clone()
        .unwrap_or_else(Config::default_path);
    if let Err(err) = config.save_to(&path) {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}"));
    }
    *state.engine.write().await = engine;
    *state.config.write().await = config.clone();
    Json(config_json(&config)).into_response()
}

fn to_sse(event: AnswerEvent) -> Event {
    let (name, payload) = match event {
        AnswerEvent::Status(message) => ("status", json!({ "message": message })),
        AnswerEvent::Sources(sources) => ("sources", json!({ "sources": sources })),
        AnswerEvent::Widgets(widgets) => ("widgets", json!({ "widgets": widgets })),
        AnswerEvent::Media(media) => ("media", json!({ "media": media })),
        AnswerEvent::Token(text) => ("token", json!({ "text": text })),
        AnswerEvent::Done(answer) => (
            "done",
            json!({
                "answer": answer.answer,
                "sources": answer.sources,
                "widgets": answer.widgets,
                "media": answer.media,
                "elapsed_ms": answer.elapsed_ms,
                "provider": answer.provider,
                "model": answer.model,
            }),
        ),
        AnswerEvent::Error(message) => ("error", json!({ "message": message })),
    };
    let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
    Event::default().event(name).data(data)
}

#[derive(Debug, Deserialize)]
struct SuggestionsRequest {
    #[serde(default)]
    history: Vec<rustica_core::Message>,
    #[serde(default)]
    chat_model: Option<ModelRef>,
}

#[derive(Debug, Deserialize)]
struct DiscoverRequest {
    #[serde(default)]
    topic: String,
    #[serde(default)]
    preview: bool,
}

#[derive(Debug, Deserialize)]
struct MediaRequest {
    #[serde(default)]
    query: String,
    #[serde(default)]
    media: Vec<rustica_core::search::MediaKind>,
    #[serde(default)]
    chat_model: Option<ModelRef>,
}

impl MediaRequest {
    fn selected_media(&self) -> Vec<rustica_core::search::MediaKind> {
        if self.media.is_empty() {
            vec![rustica_core::search::MediaKind::Images]
        } else {
            self.media.clone()
        }
    }
}

#[derive(Debug, Deserialize)]
struct WeatherQuery {
    location: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct CreateChat {
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RenameChat {
    title: String,
}

fn normalize_models(models: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for model in models {
        let model = model.trim().to_string();
        if !model.is_empty() && !out.contains(&model) {
            out.push(model);
        }
        if out.len() >= 32 {
            break;
        }
    }
    out
}

#[derive(Debug, Deserialize, Default)]
struct SettingsUpdate {
    mode: Option<Mode>,
    system_instructions: Option<String>,
    chat_provider: Option<String>,
    chat_model: Option<String>,
    embedding_provider: Option<String>,
    embedding_model: Option<String>,
    providers: Option<Vec<ProviderConfig>>,
    media_enabled: Option<bool>,
    widgets_enabled: Option<bool>,
    uploads_enabled: Option<bool>,
    weather_enabled: Option<bool>,
    stocks_enabled: Option<bool>,
    calculations_enabled: Option<bool>,
}
