//! Minimal OpenAI-compatible chat client (streaming + JSON completion).
//! Works with OpenAI, Groq, OpenRouter, Ollama (/v1), LM Studio and friends.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::config::LlmConfig;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub role: String,
    pub content: String,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: content.into(),
        }
    }
}

#[derive(Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    config: LlmConfig,
}

impl LlmClient {
    pub fn new(config: &LlmConfig) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("rustica/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(config.timeout_secs.max(5)))
            .pool_max_idle_per_host(4)
            .build()
            .context("building HTTP client for the LLM")?;
        Ok(Self {
            http,
            config: config.clone(),
        })
    }

    fn endpoint(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.config.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn with_auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.config.api_key.trim().is_empty() {
            request
        } else {
            request.bearer_auth(self.config.api_key.trim())
        }
    }

    fn request_body(&self, messages: &[Message], stream: bool, json_mode: bool) -> Value {
        let mut body = json!({
            "model": self.config.model,
            "messages": messages,
            "temperature": self.config.temperature,
            "max_tokens": self.config.max_tokens,
            "stream": stream,
        });
        if json_mode {
            body["response_format"] = json!({ "type": "json_object" });
        }
        body
    }

    async fn send_chat(&self, body: &Value) -> Result<reqwest::Response> {
        let response = self
            .with_auth(self.http.post(self.endpoint("chat/completions")).json(body))
            .send()
            .await
            .with_context(|| {
                format!(
                    "connecting to LLM at {} (model {})",
                    self.config.base_url, self.config.model
                )
            })?;

        let status = response.status();
        if !status.is_success() {
            let detail = response.text().await.unwrap_or_default();
            bail!(
                "LLM request failed: HTTP {}: {}",
                status.as_u16(),
                crate::text::truncate_chars(detail.trim(), 400)
            );
        }
        Ok(response)
    }

    /// One-shot completion. Set `json_mode` for providers that support JSON mode.
    pub async fn complete(&self, messages: &[Message], json_mode: bool) -> Result<String> {
        let body = self.request_body(messages, false, json_mode);
        let response = self.send_chat(&body).await?;
        let value: Value = response
            .json()
            .await
            .context("decoding LLM response as JSON")?;
        let content = value
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                anyhow!(
                    "LLM response did not contain choices[0].message.content: {}",
                    crate::text::truncate_chars(&value.to_string(), 400)
                )
            })?;
        Ok(content.to_string())
    }

    /// Completion constrained to a JSON object, with graceful fallback when a
    /// local server rejects `response_format`.
    pub async fn complete_json(&self, messages: &[Message]) -> Result<String> {
        if self.config.json_mode {
            if let Ok(text) = self.complete(messages, true).await {
                return Ok(text);
            }
            tracing::debug!("JSON mode unsupported by provider, retrying without it");
        }
        self.complete(messages, false).await
    }

    /// Stream a chat completion as content deltas.
    pub async fn stream(
        &self,
        messages: &[Message],
    ) -> Result<impl futures_util::Stream<Item = Result<String>> + Send + 'static> {
        let body = self.request_body(messages, true, false);
        let response = self.send_chat(&body).await?;
        let (tx, rx) = mpsc::channel::<Result<String>>(64);

        tokio::spawn(async move {
            let mut stream = response.bytes_stream();
            let mut buffer: Vec<u8> = Vec::with_capacity(8192);
            while let Some(next) = stream.next().await {
                let bytes = match next {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        let _ = tx.send(Err(anyhow!("reading LLM stream: {err}"))).await;
                        return;
                    }
                };
                buffer.extend_from_slice(&bytes);
                while let Some(frame) = take_frame(&mut buffer) {
                    match parse_sse_frame(&frame) {
                        Ok(Some(delta)) => {
                            if tx.send(Ok(delta)).await.is_err() {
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
                if buffer.len() > 4 * 1024 * 1024 {
                    let _ = tx
                        .send(Err(anyhow!("LLM stream exceeded the 4 MiB buffer limit")))
                        .await;
                    return;
                }
            }
            if !buffer.is_empty() {
                if let Ok(Some(delta)) = parse_sse_frame(&buffer) {
                    let _ = tx.send(Ok(delta)).await;
                }
            }
        });

        Ok(ReceiverStream::new(rx))
    }
}

/// Pull one SSE frame ("...\n\n") out of the buffer, if present.
fn take_frame(buffer: &mut Vec<u8>) -> Option<Vec<u8>> {
    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }
    let (end, skip) = match find(buffer, b"\n\n") {
        Some(pos) => (pos, 2),
        None => (find(buffer, b"\r\n\r\n")?, 4),
    };
    let frame = buffer[..end].to_vec();
    buffer.drain(..end + skip);
    Some(frame)
}

/// Parse one frame. Returns Ok(None) for [DONE] / non-content frames.
pub fn parse_sse_frame(frame: &[u8]) -> Result<Option<String>> {
    let text = String::from_utf8_lossy(frame);
    let mut data = String::new();
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix("data:") else {
            continue;
        };
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        if rest == "[DONE]" {
            return Ok(None);
        }
        if !data.is_empty() {
            data.push('\n');
        }
        data.push_str(rest);
    }
    if data.is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(&data).with_context(|| {
        format!(
            "invalid SSE JSON from LLM: {}",
            crate::text::truncate_chars(&data, 200)
        )
    })?;
    if let Some(delta) = value
        .pointer("/choices/0/delta/content")
        .and_then(Value::as_str)
    {
        if !delta.is_empty() {
            return Ok(Some(delta.to_string()));
        }
    }
    // Some providers stream errors as JSON payloads.
    if let Some(err) = value
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
    {
        bail!("LLM stream error: {err}");
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_delta() {
        let frame = br#"data: {"choices":[{"delta":{"content":"Hello"}}]}"#;
        assert_eq!(parse_sse_frame(frame).unwrap().as_deref(), Some("Hello"));
    }

    #[test]
    fn ignores_done_and_empty_deltas() {
        assert!(parse_sse_frame(b"data: [DONE]").unwrap().is_none());
        let role_only = br#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#;
        assert!(parse_sse_frame(role_only).unwrap().is_none());
    }

    #[test]
    fn surfaces_stream_errors() {
        let frame = br#"data: {"error":{"message":"rate limited"}}"#;
        assert!(parse_sse_frame(frame).is_err());
    }

    #[test]
    fn takes_frames_from_buffer() {
        let mut buf = b"data: a\n\ndata: b\n\n".to_vec();
        assert_eq!(take_frame(&mut buf).as_deref(), Some(&b"data: a"[..]));
        assert_eq!(take_frame(&mut buf).as_deref(), Some(&b"data: b"[..]));
        assert!(take_frame(&mut buf).is_none());
    }
}
