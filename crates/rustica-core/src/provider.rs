//! Provider registry and protocol adapters.
//!
//! Every configured provider is normalised behind two operations: chat
//! (streaming or one-shot) and embeddings. OpenAI-compatible servers share one
//! implementation; Anthropic and Gemini get native adapters.

use std::pin::Pin;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::config::{
    resolve_secret, Config, DefaultsConfig, LlmConfig, ProviderConfig, ProviderKind,
};
use crate::llm::Message;
use crate::text::truncate_chars;

pub type TokenStream = Pin<Box<dyn Stream<Item = Result<String>> + Send>>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ModelRef {
    #[serde(alias = "provider")]
    pub provider_id: String,
    #[serde(alias = "model")]
    pub key: String,
}

impl ModelRef {
    pub fn new(provider_id: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            key: key.into(),
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.split_once('/') {
            Some((provider_id, key)) => Self::new(provider_id, key),
            None => Self::new("", raw),
        }
    }

    pub fn label(&self) -> String {
        if self.provider_id.is_empty() {
            self.key.clone()
        } else {
            format!("{}/{}", self.provider_id, self.key)
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelInfo {
    pub provider_id: String,
    pub id: String,
    pub kind: &'static str,
}

#[derive(Clone)]
pub struct Provider {
    pub config: ProviderConfig,
    http: reqwest::Client,
    temperature: f32,
    max_tokens: u32,
    timeout: Duration,
}

impl Provider {
    fn new(config: ProviderConfig, llm: &LlmConfig) -> Result<Self> {
        let stall = Duration::from_secs(llm.timeout_secs.max(10));
        let http = reqwest::Client::builder()
            .user_agent(concat!("rustica/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(stall)
            .pool_max_idle_per_host(2)
            .build()
            .context("building provider HTTP client")?;
        Ok(Self {
            config,
            http,
            temperature: llm.temperature,
            max_tokens: llm.max_tokens,
            timeout: Duration::from_secs(llm.timeout_secs.max(5)),
        })
    }

    pub fn kind(&self) -> ProviderKind {
        self.config.kind
    }

    fn chat_client(&self, model: &str) -> ChatClient {
        ChatClient {
            provider: self.clone(),
            model: model.to_string(),
        }
    }

    fn embedder(&self, model: &str) -> Embedder {
        Embedder {
            provider: self.clone(),
            model: model.to_string(),
        }
    }

    fn endpoint(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.config.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn key(&self) -> String {
        resolve_secret(&self.config.api_key)
    }

    fn auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.config.kind {
            ProviderKind::Anthropic => {
                let key = self.key();
                let request = request.header("anthropic-version", "2023-06-01");
                if key.is_empty() {
                    request
                } else {
                    request.header("x-api-key", key)
                }
            }
            ProviderKind::Gemini => {
                let key = self.key();
                if key.is_empty() {
                    request
                } else {
                    request.header("x-goog-api-key", key)
                }
            }
            _ => {
                let key = self.key();
                if key.is_empty() {
                    request
                } else {
                    request.bearer_auth(key)
                }
            }
        }
    }

    async fn ensure_success(&self, response: reqwest::Response) -> Result<reqwest::Response> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let detail = response.text().await.unwrap_or_default();
        bail!(
            "{} provider '{}' returned HTTP {}: {}",
            self.config.kind,
            self.config.name,
            status.as_u16(),
            truncate_chars(detail.trim(), 500)
        )
    }

    /// List models exposed by the provider. Used by model discovery in the UI.
    pub async fn discover_models(&self) -> Result<Vec<String>> {
        let url = match self.config.kind {
            ProviderKind::Gemini => self.endpoint("models?pageSize=1000"),
            ProviderKind::Anthropic => self.endpoint("models?limit=100"),
            _ => self.endpoint("models"),
        };
        let mut request = self.http.get(url).timeout(self.timeout);
        request = self.auth(request);
        let response = request.send().await.context("listing provider models")?;
        let response = self.ensure_success(response).await?;
        let value: Value = response.json().await.context("decoding model list")?;

        let mut models = Vec::new();
        match self.config.kind {
            ProviderKind::Gemini => {
                if let Some(items) = value.get("models").and_then(Value::as_array) {
                    for item in items {
                        let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                        let name = name.strip_prefix("models/").unwrap_or(name);
                        let supports_generate = item
                            .get("supportedGenerationMethods")
                            .and_then(Value::as_array)
                            .is_some_and(|methods| {
                                methods.iter().any(|method| {
                                    matches!(
                                        method.as_str(),
                                        Some("generateContent") | Some("streamGenerateContent")
                                    )
                                })
                            });
                        if supports_generate && !name.is_empty() {
                            models.push(name.to_string());
                        }
                    }
                }
            }
            _ => {
                if let Some(items) = value.get("data").and_then(Value::as_array) {
                    for item in items {
                        if let Some(id) = item.get("id").and_then(Value::as_str) {
                            models.push(id.to_string());
                        }
                    }
                }
            }
        }
        models.sort();
        models.dedup();
        Ok(models)
    }
}

#[derive(Clone)]
pub struct ChatClient {
    provider: Provider,
    model: String,
}

impl ChatClient {
    pub fn provider_id(&self) -> &str {
        &self.provider.config.id
    }

    pub fn provider_name(&self) -> &str {
        &self.provider.config.name
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    fn kind(&self) -> ProviderKind {
        self.provider.kind()
    }

    fn body(&self, messages: &[Message], stream: bool, json_mode: bool) -> Value {
        match self.kind() {
            ProviderKind::Anthropic => anthropic_body(
                messages,
                &self.model,
                stream,
                self.provider.temperature,
                self.provider.max_tokens,
            ),
            ProviderKind::Gemini => gemini_body(
                messages,
                stream,
                self.provider.temperature,
                self.provider.max_tokens,
                json_mode,
            ),
            _ => {
                let mut body = json!({
                    "model": self.model,
                    "messages": messages,
                    "temperature": self.provider.temperature,
                    "max_tokens": self.provider.max_tokens,
                    "stream": stream,
                });
                if json_mode {
                    body["response_format"] = json!({ "type": "json_object" });
                }
                body
            }
        }
    }

    fn url(&self, stream: bool) -> String {
        match self.kind() {
            ProviderKind::Anthropic => self.provider.endpoint("messages"),
            ProviderKind::Gemini => {
                let endpoint = if stream {
                    "streamGenerateContent"
                } else {
                    "generateContent"
                };
                let suffix = if stream { "?alt=sse" } else { "" };
                self.provider
                    .endpoint(&format!("models/{}:{}{}", self.model, endpoint, suffix))
            }
            _ => self.provider.endpoint("chat/completions"),
        }
    }

    async fn send(
        &self,
        messages: &[Message],
        stream: bool,
        json_mode: bool,
    ) -> Result<reqwest::Response> {
        let body = self.body(messages, stream, json_mode);
        let mut request = self
            .provider
            .http
            .post(self.url(stream))
            .timeout(self.provider.timeout)
            .json(&body);
        request = self.provider.auth(request);
        let response = request.send().await.with_context(|| {
            format!(
                "connecting to provider '{}' ({})",
                self.provider.config.name, self.provider.config.base_url
            )
        })?;
        self.provider.ensure_success(response).await
    }

    pub async fn complete(&self, messages: &[Message], json_mode: bool) -> Result<String> {
        let response = self.send(messages, false, json_mode).await?;
        let value: Value = response.json().await.context("decoding LLM response")?;
        parse_completion(self.kind(), &value)
    }

    pub async fn complete_json(&self, messages: &[Message]) -> Result<String> {
        match self.complete(messages, true).await {
            Ok(text) => Ok(text),
            Err(err) => {
                tracing::debug!("native JSON mode failed, retrying without it: {err:#}");
                self.complete(messages, false).await
            }
        }
    }

    pub async fn stream(&self, messages: &[Message]) -> Result<TokenStream> {
        let response = self.send(messages, true, false).await?;
        Ok(spawn_stream_reader(response, self.kind()))
    }

    /// Describe an image for uploads. Only the OpenAI-compatible dialect
    /// supports inline images; other providers return a clear error.
    pub async fn complete_vision(&self, prompt: &str, data_url: &str) -> Result<String> {
        if !self.kind().is_openai_compatible() {
            bail!("image uploads need an OpenAI-compatible vision model");
        }
        let body = json!({
            "model": self.model,
            "temperature": 0.2,
            "max_tokens": self.provider.max_tokens.min(800),
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": prompt },
                    { "type": "image_url", "image_url": { "url": data_url } }
                ]
            }]
        });
        let mut request = self
            .provider
            .http
            .post(self.url(false))
            .timeout(self.provider.timeout)
            .json(&body);
        request = self.provider.auth(request);
        let response = request.send().await.context("describing image")?;
        let response = self.provider.ensure_success(response).await?;
        let value: Value = response.json().await.context("decoding vision response")?;
        parse_completion(self.kind(), &value)
    }
}

#[derive(Clone)]
pub struct Embedder {
    provider: Provider,
    model: String,
}

impl Embedder {
    pub fn provider_id(&self) -> &str {
        &self.provider.config.id
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub async fn embed(&self, inputs: &[String], batch_size: usize) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        if self.kind() == ProviderKind::Anthropic {
            bail!("Anthropic does not expose an embeddings API");
        }
        let batch = batch_size.max(1);
        let mut out = Vec::with_capacity(inputs.len());
        for window in inputs.chunks(batch) {
            let mut vectors = match self.kind() {
                ProviderKind::Gemini => self.embed_gemini(window).await?,
                _ => self.embed_openai(window).await?,
            };
            if vectors.len() != window.len() {
                bail!(
                    "embedding provider returned {} vectors for {} inputs",
                    vectors.len(),
                    window.len()
                );
            }
            out.append(&mut vectors);
        }
        Ok(out)
    }

    fn kind(&self) -> ProviderKind {
        self.provider.kind()
    }

    async fn embed_openai(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let body = json!({ "model": self.model, "input": inputs });
        let mut request = self
            .provider
            .http
            .post(self.provider.endpoint("embeddings"))
            .timeout(self.provider.timeout)
            .json(&body);
        request = self.provider.auth(request);
        let response = request.send().await.context("requesting embeddings")?;
        let response = self.provider.ensure_success(response).await?;
        let value: Value = response.json().await.context("decoding embeddings")?;
        let mut indexed: Vec<(usize, Vec<f32>)> = Vec::new();
        if let Some(items) = value.get("data").and_then(Value::as_array) {
            for (fallback, item) in items.iter().enumerate() {
                let index = item
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|index| index as usize)
                    .unwrap_or(fallback);
                indexed.push((index, vector_from(item.get("embedding"))?));
            }
        }
        indexed.sort_by_key(|(index, _)| *index);
        Ok(indexed.into_iter().map(|(_, vector)| vector).collect())
    }

    async fn embed_gemini(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let requests: Vec<Value> = inputs
            .iter()
            .map(|text| {
                json!({
                    "model": format!("models/{}", self.model),
                    "content": { "parts": [{ "text": text }] }
                })
            })
            .collect();
        let body = json!({ "requests": requests });
        let url = self
            .provider
            .endpoint(&format!("models/{}:batchEmbedContents", self.model));
        let mut request = self
            .provider
            .http
            .post(url)
            .timeout(self.provider.timeout)
            .json(&body);
        request = self.provider.auth(request);
        let response = request
            .send()
            .await
            .context("requesting Gemini embeddings")?;
        let response = self.provider.ensure_success(response).await?;
        let value: Value = response
            .json()
            .await
            .context("decoding Gemini embeddings")?;
        let mut vectors = Vec::new();
        if let Some(items) = value.get("embeddings").and_then(Value::as_array) {
            for item in items {
                vectors.push(vector_from(item.get("values"))?);
            }
        }
        Ok(vectors)
    }
}

fn vector_from(value: Option<&Value>) -> Result<Vec<f32>> {
    let array = value
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("embedding response is missing a vector"))?;
    let mut vector = Vec::with_capacity(array.len());
    for item in array {
        vector.push(
            item.as_f64()
                .ok_or_else(|| anyhow!("embedding vector contains a non-number"))?
                as f32,
        );
    }
    Ok(vector)
}

fn anthropic_body(
    messages: &[Message],
    model: &str,
    stream: bool,
    temperature: f32,
    max_tokens: u32,
) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    let mut turns: Vec<Value> = Vec::new();
    for message in messages {
        if message.role == "system" {
            system_parts.push(message.content.clone());
            continue;
        }
        let role = if message.role == "assistant" {
            "assistant"
        } else {
            "user"
        };
        if let Some(last) = turns.last_mut() {
            if last.get("role").and_then(Value::as_str) == Some(role) {
                if let Some(content) = last.get_mut("content") {
                    if let Some(array) = content.as_array_mut() {
                        array.push(json!({ "type": "text", "text": message.content }));
                    }
                }
                continue;
            }
        }
        turns.push(json!({
            "role": role,
            "content": [{ "type": "text", "text": message.content }]
        }));
    }
    let mut body = json!({
        "model": model,
        "max_tokens": max_tokens,
        "temperature": temperature,
        "messages": turns,
        "stream": stream,
    });
    if !system_parts.is_empty() {
        body["system"] = Value::String(system_parts.join(
            "

",
        ));
    }
    body
}

fn gemini_body(
    messages: &[Message],
    stream: bool,
    temperature: f32,
    max_tokens: u32,
    json_mode: bool,
) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    for message in messages {
        if message.role == "system" {
            system_parts.push(message.content.clone());
            continue;
        }
        let role = if message.role == "assistant" {
            "model"
        } else {
            "user"
        };
        if let Some(last) = contents.last_mut() {
            if last.get("role").and_then(Value::as_str) == Some(role) {
                if let Some(parts) = last.get_mut("parts").and_then(Value::as_array_mut) {
                    parts.push(json!({ "text": message.content }));
                }
                continue;
            }
        }
        contents.push(json!({
            "role": role,
            "parts": [{ "text": message.content }]
        }));
    }
    let mut generation = json!({
        "temperature": temperature,
        "maxOutputTokens": max_tokens,
    });
    if json_mode {
        generation["responseMimeType"] = Value::String("application/json".into());
    }
    let _ = stream;
    let mut body = json!({
        "contents": contents,
        "generationConfig": generation,
    });
    if !system_parts.is_empty() {
        body["systemInstruction"] = json!({
            "parts": [{ "text": system_parts.join("

") }]
        });
    }
    body
}

fn parse_completion(kind: ProviderKind, value: &Value) -> Result<String> {
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("provider returned an error");
        bail!("{message}");
    }
    match kind {
        ProviderKind::Anthropic => {
            let mut text = String::new();
            if let Some(blocks) = value.get("content").and_then(Value::as_array) {
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(piece) = block.get("text").and_then(Value::as_str) {
                            text.push_str(piece);
                        }
                    }
                }
            }
            if text.trim().is_empty() {
                bail!(
                    "provider response contained no text: {}",
                    truncate_chars(&value.to_string(), 400)
                );
            }
            Ok(text)
        }
        ProviderKind::Gemini => {
            let candidate = value
                .get("candidates")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .ok_or_else(|| {
                    anyhow!(
                        "provider response contained no candidates: {}",
                        truncate_chars(&value.to_string(), 400)
                    )
                })?;
            let mut text = String::new();
            if let Some(parts) = candidate
                .get("content")
                .and_then(|content| content.get("parts"))
                .and_then(Value::as_array)
            {
                for part in parts {
                    if let Some(piece) = part.get("text").and_then(Value::as_str) {
                        text.push_str(piece);
                    }
                }
            }
            if text.trim().is_empty() {
                if let Some(reason) = candidate
                    .get("finishReason")
                    .and_then(Value::as_str)
                    .filter(|reason| *reason != "STOP")
                {
                    bail!("response blocked or incomplete (finishReason {reason})");
                }
                bail!("provider response contained no text");
            }
            Ok(text)
        }
        _ => {
            let content = value
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    anyhow!(
                        "response did not contain choices[0].message.content: {}",
                        truncate_chars(&value.to_string(), 400)
                    )
                })?;
            Ok(content.to_string())
        }
    }
}

fn spawn_stream_reader(response: reqwest::Response, kind: ProviderKind) -> TokenStream {
    let (tx, rx) = mpsc::channel::<Result<String>>(64);
    tokio::spawn(async move {
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        // A few OpenAI-compatible servers ignore `stream: true` and reply with
        // one regular JSON completion. Accept that instead of silently
        // producing an empty answer.
        if !content_type.contains("text/event-stream") {
            let body = match response.bytes().await {
                Ok(body) => body,
                Err(err) => {
                    let _ = tx.send(Err(anyhow!("reading model response: {err}"))).await;
                    return;
                }
            };
            if body.len() > 4 * 1024 * 1024 {
                let _ = tx.send(Err(anyhow!("model response exceeded 4 MiB"))).await;
                return;
            }
            match serde_json::from_slice::<Value>(&body) {
                Ok(value) => match parse_completion(kind, &value) {
                    Ok(text) => {
                        let _ = tx.send(Ok(text)).await;
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                    }
                },
                Err(err) => {
                    let _ = tx
                        .send(Err(anyhow!(
                            "provider returned a response that was not JSON or an event stream: {err}"
                        )))
                        .await;
                }
            }
            return;
        }

        let mut buffer: Vec<u8> = Vec::new();
        let mut sent_any = false;
        let mut bytes = response.bytes_stream();
        while let Some(chunk) = bytes.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(err) => {
                    let _ = tx.send(Err(anyhow!("reading model stream: {err}"))).await;
                    return;
                }
            };
            buffer.extend_from_slice(&chunk);
            if buffer.len() > 4 * 1024 * 1024 {
                let _ = tx
                    .send(Err(anyhow!("model stream frame exceeded 4 MiB")))
                    .await;
                return;
            }
            while let Some(frame) = take_frame(&mut buffer) {
                match parse_stream_frame(kind, &frame) {
                    Ok(Some(text)) => {
                        if !text.is_empty() {
                            sent_any = true;
                        }
                        if tx.send(Ok(text)).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        return;
                    }
                }
            }
        }

        // The final frame may not end with a blank line. Try it as an event
        // frame first, then as a plain JSON completion.
        if !buffer.is_empty() {
            match parse_stream_frame(kind, &buffer) {
                Ok(Some(text)) => {
                    if !text.is_empty() {
                        sent_any = true;
                    }
                    if tx.send(Ok(text)).await.is_err() {
                        return;
                    }
                }
                Ok(None) => {
                    if let Ok(value) = serde_json::from_slice::<Value>(&buffer) {
                        if let Ok(text) = parse_completion(kind, &value) {
                            sent_any = true;
                            if tx.send(Ok(text)).await.is_err() {
                                return;
                            }
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(Err(err)).await;
                    return;
                }
            }
        }
        if !sent_any {
            let _ = tx
                .send(Err(anyhow!(
                    "the model stream ended without any answer text"
                )))
                .await;
            return;
        }
        let _ = tx.send(Ok(String::new())).await;
    });
    Box::pin(ReceiverStream::new(rx))
}

fn take_frame(buffer: &mut Vec<u8>) -> Option<Vec<u8>> {
    let lf = buffer.windows(2).position(|pair| pair == b"\n\n");
    let crlf = buffer.windows(4).position(|pair| pair == b"\r\n\r\n");
    let (position, width) = match (lf, crlf) {
        (Some(lf), Some(crlf)) if crlf <= lf => (crlf, 4),
        (Some(lf), _) => (lf, 2),
        (None, Some(crlf)) => (crlf, 4),
        _ => return None,
    };
    let frame = buffer[..position].to_vec();
    buffer.drain(..position + width);
    Some(frame)
}

fn parse_stream_frame(kind: ProviderKind, frame: &[u8]) -> Result<Option<String>> {
    let text = String::from_utf8_lossy(frame);
    let mut data = String::new();
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
        }
    }
    if data.is_empty() || data.trim() == "[DONE]" {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(&data)
        .with_context(|| format!("decoding stream frame: {}", truncate_chars(&data, 300)))?;
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("provider stream error");
        bail!("{message}");
    }
    match kind {
        ProviderKind::Anthropic => match value.get("type").and_then(Value::as_str) {
            Some("content_block_delta") => Ok(value
                .get("delta")
                .and_then(|delta| delta.get("text"))
                .and_then(Value::as_str)
                .map(str::to_string)),
            _ => Ok(None),
        },
        ProviderKind::Gemini => {
            if let Some(reason) = value
                .get("promptFeedback")
                .and_then(|feedback| feedback.get("blockReason"))
                .and_then(Value::as_str)
            {
                bail!("prompt blocked ({reason})");
            }
            let mut out = String::new();
            if let Some(parts) = value
                .pointer("/candidates/0/content/parts")
                .and_then(Value::as_array)
            {
                for part in parts {
                    if let Some(piece) = part.get("text").and_then(Value::as_str) {
                        out.push_str(piece);
                    }
                }
            }
            if out.is_empty() {
                Ok(None)
            } else {
                Ok(Some(out))
            }
        }
        _ => Ok(value
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
            .map(str::to_string)),
    }
}

#[derive(Clone)]
pub struct Registry {
    providers: Vec<Provider>,
    defaults: DefaultsConfig,
    embed_batch_size: usize,
}

impl Registry {
    pub fn new(config: &Config) -> Result<Self> {
        let mut providers = Vec::new();
        for provider in config.effective_providers() {
            if !provider.is_configured() {
                continue;
            }
            providers.push(Provider::new(provider, &config.llm)?);
        }
        if providers.is_empty() {
            bail!("no usable model provider is configured");
        }
        Ok(Self {
            providers,
            defaults: config.effective_defaults(),
            embed_batch_size: config.embedding.batch_size.max(1),
        })
    }

    pub fn providers(&self) -> &[Provider] {
        &self.providers
    }

    pub fn defaults(&self) -> &DefaultsConfig {
        &self.defaults
    }

    pub fn default_chat(&self) -> Option<(&Provider, &str)> {
        let id = self.defaults.chat_provider.as_deref()?;
        let model = self.defaults.chat_model.as_deref()?;
        let provider = self
            .providers
            .iter()
            .find(|provider| provider.config.id == id)?;
        Some((provider, model))
    }

    pub fn default_embedding(&self) -> Option<(&Provider, &str)> {
        let id = self.defaults.embedding_provider.as_deref()?;
        let model = self.defaults.embedding_model.as_deref()?;
        let provider = self
            .providers
            .iter()
            .find(|provider| provider.config.id == id)?;
        Some((provider, model))
    }

    pub fn chat(&self, requested: Option<&ModelRef>) -> Result<ChatClient> {
        if let Some(reference) = requested.filter(|reference| !reference.key.trim().is_empty()) {
            let provider = self
                .providers
                .iter()
                .find(|provider| {
                    reference.provider_id.is_empty() || provider.config.id == reference.provider_id
                })
                .ok_or_else(|| {
                    anyhow!(
                        "unknown provider '{}' (configured: {})",
                        reference.provider_id,
                        self.provider_ids()
                    )
                })?;
            let model = reference.key.trim();
            if !provider.config.chat_models.is_empty()
                && !provider.config.chat_models.iter().any(|item| item == model)
            {
                bail!(
                    "model '{model}' is not configured for provider '{}'",
                    provider.config.name
                );
            }
            return Ok(provider.chat_client(model));
        }

        let (provider, model) = self
            .default_chat()
            .ok_or_else(|| anyhow!("no default chat model is configured"))?;
        Ok(provider.chat_client(model))
    }

    pub fn embedding(&self, requested: Option<&ModelRef>) -> Result<Option<Embedder>> {
        if let Some(reference) = requested.filter(|reference| !reference.key.trim().is_empty()) {
            let provider = self
                .providers
                .iter()
                .find(|provider| {
                    reference.provider_id.is_empty() || provider.config.id == reference.provider_id
                })
                .ok_or_else(|| anyhow!("unknown embedding provider '{}'", reference.provider_id))?;
            return Ok(Some(provider.embedder(reference.key.trim())));
        }
        Ok(self
            .default_embedding()
            .map(|(provider, model)| provider.embedder(model)))
    }

    pub fn has_embedding(&self) -> bool {
        self.default_embedding().is_some()
    }

    pub fn batch_size(&self) -> usize {
        self.embed_batch_size.max(1)
    }

    fn provider_ids(&self) -> String {
        self.providers
            .iter()
            .map(|provider| provider.config.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub async fn discover_models(&self, provider_id: &str) -> Result<Vec<String>> {
        let provider = self
            .providers
            .iter()
            .find(|provider| provider.config.id == provider_id)
            .ok_or_else(|| anyhow!("unknown provider '{provider_id}'"))?;
        provider.discover_models().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ui_model_ref_aliases() {
        let value = json!({ "provider": "ollama", "model": "llama3.2" });
        let parsed: ModelRef = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, ModelRef::new("ollama", "llama3.2"));
    }

    #[test]
    fn builds_anthropic_body_with_system_and_merge() {
        let messages = vec![
            Message::system("be useful"),
            Message::user("hello"),
            Message::user("again"),
            Message::assistant("hi"),
        ];
        let body = anthropic_body(&messages, "claude-3", true, 0.2, 100);
        assert_eq!(body["system"], "be useful");
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
        assert_eq!(body["messages"][0]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn builds_gemini_body() {
        let messages = vec![Message::system("sys"), Message::user("hi")];
        let body = gemini_body(&messages, true, 0.1, 50, true);
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(
            body["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert_eq!(body["contents"][0]["role"], "user");
    }

    #[test]
    fn parses_openai_completion() {
        let value = json!({ "choices": [{ "message": { "content": "hello" } }] });
        assert_eq!(
            parse_completion(ProviderKind::Openai, &value).unwrap(),
            "hello"
        );
    }

    #[test]
    fn parses_anthropic_completion() {
        let value = json!({ "content": [{ "type": "text", "text": "a" }, { "type": "text", "text": "b" }] });
        assert_eq!(
            parse_completion(ProviderKind::Anthropic, &value).unwrap(),
            "ab"
        );
    }

    #[test]
    fn parses_gemini_completion() {
        let value = json!({ "candidates": [{ "content": { "parts": [{ "text": "hey" }] } }] });
        assert_eq!(
            parse_completion(ProviderKind::Gemini, &value).unwrap(),
            "hey"
        );
    }

    #[test]
    fn parses_stream_frames() {
        let openai = br#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#;
        assert_eq!(
            parse_stream_frame(ProviderKind::Openai, openai)
                .unwrap()
                .as_deref(),
            Some("Hi")
        );
        let anthropic = br#"data: {"type":"content_block_delta","delta":{"text":"Yo"}}"#;
        assert_eq!(
            parse_stream_frame(ProviderKind::Anthropic, anthropic)
                .unwrap()
                .as_deref(),
            Some("Yo")
        );
        let gemini = br#"data: {"candidates":[{"content":{"parts":[{"text":"G"}]}}]}"#;
        assert_eq!(
            parse_stream_frame(ProviderKind::Gemini, gemini)
                .unwrap()
                .as_deref(),
            Some("G")
        );
    }

    #[test]
    fn extracts_frames() {
        let mut buffer = b"data: a\n\ndata: b\n\n".to_vec();
        assert_eq!(take_frame(&mut buffer).unwrap(), b"data: a");
        assert_eq!(take_frame(&mut buffer).unwrap(), b"data: b");
        assert!(take_frame(&mut buffer).is_none());

        let mut crlf = b"data: a\r\n\r\ndata: b\r\n\r\n".to_vec();
        assert_eq!(take_frame(&mut crlf).unwrap(), b"data: a");
        assert_eq!(take_frame(&mut crlf).unwrap(), b"data: b");
        assert!(take_frame(&mut crlf).is_none());
    }
}
