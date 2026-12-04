//! The answer pipeline: classify -> research -> rank -> write (streamed).

use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, Semaphore};

use crate::config::{Config, Mode};
use crate::embed::Embedder;
use crate::llm::Message;
use crate::prompts;
use crate::provider::{ChatClient, ModelRef, Registry};
use crate::scrape::{ScrapedPage, Scraper};
use crate::search::{self, MediaKind, MediaResult, SearchClient, SearchHit};
use crate::store::Store;
use crate::text::{chunk_text, cosine_similarity, keyword_score, truncate_chars};
use crate::widgets::{Widget, WidgetFlags, Widgets};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    #[default]
    Web,
    Academic,
    Discussions,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AskRequest {
    pub message: String,
    #[serde(default)]
    pub history: Vec<Message>,
    #[serde(default)]
    pub mode: Option<Mode>,
    #[serde(default)]
    pub sources: Vec<SourceKind>,
    #[serde(default)]
    pub skip_search: Option<bool>,
    #[serde(default)]
    pub chat_model: Option<ModelRef>,
    #[serde(default)]
    pub embedding_model: Option<ModelRef>,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub media: Vec<MediaKind>,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub system_instructions: Option<String>,
}

impl AskRequest {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Answer {
    pub answer: String,
    pub sources: Vec<Source>,
    pub widgets: Vec<Widget>,
    pub media: Vec<MediaResult>,
    pub elapsed_ms: u64,
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone)]
pub enum AnswerEvent {
    Status(String),
    Sources(Vec<Source>),
    Widgets(Vec<Widget>),
    Media(Vec<MediaResult>),
    Token(String),
    Done(Answer),
    Error(String),
}

#[derive(Clone)]
pub struct Engine {
    config: Config,
    registry: Registry,
    search: SearchClient,
    scraper: Scraper,
    widgets: Widgets,
    store: Option<Arc<Store>>,
}

impl Engine {
    pub fn new(config: Config) -> Result<Self> {
        Self::with_store(config, None)
    }

    pub fn with_store(config: Config, store: Option<Arc<Store>>) -> Result<Self> {
        config.validate()?;
        let registry = Registry::new(&config)?;
        let search = SearchClient::new(&config.search)?;
        let scraper = Scraper::new(&config.search)?;
        let widgets = Widgets::new(&config)?;
        Ok(Self {
            config,
            registry,
            search,
            scraper,
            widgets,
            store,
        })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn store(&self) -> Option<&Arc<Store>> {
        self.store.as_ref()
    }

    pub async fn search_probe(&self, query: &str) -> Result<usize> {
        let hits = self
            .search
            .search(query, &self.config.search.categories)
            .await?;
        Ok(hits.len())
    }

    pub async fn llm_probe(&self) -> Result<String> {
        let chat = self.registry.chat(None)?;
        chat.complete(&[Message::user("Reply with the single word: OK")], false)
            .await
    }

    pub fn default_chat(&self) -> Option<(String, String)> {
        self.registry
            .default_chat()
            .map(|(provider, model)| (provider.config.id.clone(), model.to_string()))
    }

    pub async fn discover_models(&self, provider_id: &str) -> Result<Vec<String>> {
        self.registry.discover_models(provider_id).await
    }

    pub fn uploads_config(&self) -> &crate::config::UploadsConfig {
        &self.config.uploads
    }

    pub async fn embed_texts(
        &self,
        inputs: &[String],
        embedding_model: Option<&ModelRef>,
    ) -> Result<Vec<Vec<f32>>> {
        let embedder = self
            .registry
            .embedding(embedding_model)?
            .ok_or_else(|| anyhow::anyhow!("embeddings are disabled"))?;
        embedder.embed(inputs, self.registry.batch_size()).await
    }

    pub async fn describe_image(
        &self,
        name: &str,
        mime: &str,
        bytes: &[u8],
        chat_model: Option<&ModelRef>,
    ) -> Result<String> {
        let chat = self.registry.chat(chat_model)?;
        let data_url = crate::uploads::image_data_url(mime, bytes);
        let prompt = format!(
            "Describe the image named {name} for a search assistant. Include any visible text, \
             charts, tables, products, people and places. Be factual and concise."
        );
        let text = chat.complete_vision(&prompt, &data_url).await?;
        Ok(truncate_chars(text.trim(), 8_000))
    }

    pub async fn weather_widget(&self, location: &str) -> Result<Option<Widget>> {
        let location = location.trim();
        if location.is_empty() {
            anyhow::bail!("location must not be empty");
        }
        let flags = WidgetFlags {
            weather: true,
            stocks: false,
            calculation: false,
        };
        let query = format!("weather in {location}");
        Ok(self.widgets.execute(&query, flags).await.into_iter().next())
    }

    pub async fn answer_stream(
        &self,
        request: AskRequest,
        tx: mpsc::Sender<AnswerEvent>,
    ) -> Result<Answer> {
        let started = Instant::now();
        let query = sanitize_query(&request.message)?;
        let mode = request.mode.unwrap_or(self.config.agent.mode);
        let history = sanitize_history(&request.history, self.config.agent.max_history, 6_000);
        let chat = match self.registry.chat(request.chat_model.as_ref()) {
            Ok(chat) => chat,
            Err(err) => {
                emit(&tx, AnswerEvent::Error(err.to_string())).await;
                return Err(err);
            }
        };

        emit(
            &tx,
            AnswerEvent::Status("Understanding the question".into()),
        )
        .await;

        let classification = self.classify(&chat, &query, &history, mode).await;
        let standalone = if classification.standalone.trim().is_empty() {
            query.clone()
        } else {
            truncate_chars(classification.standalone.trim(), 1_000)
        };
        let skip_search = request.skip_search.unwrap_or(false) || classification.skip_search;
        let domains = sanitize_domains(&request.domains);
        let sources = effective_sources(&request.sources, &classification);
        let files = sanitize_file_ids(&request.files);
        let media_kinds = dedupe_media(&request.media);
        let embedder = match self.registry.embedding(request.embedding_model.as_ref()) {
            Ok(embedder) => embedder,
            Err(err) => {
                tracing::warn!("embedding selection failed: {err:#}; using keyword ranking");
                None
            }
        };
        let flags = WidgetFlags {
            weather: classification.show_weather_widget,
            stocks: classification.show_stock_widget,
            calculation: classification.show_calculation_widget,
        };
        let instructions = compose_instructions(
            &self.config.defaults.system_instructions,
            request.system_instructions.as_deref(),
        );

        let widgets_future = async {
            if flags.any() && self.config.widgets.enabled {
                emit(&tx, AnswerEvent::Status("Checking live data".into())).await;
            }
            let widgets = self.widgets.execute(&standalone, flags).await;
            if !widgets.is_empty() {
                emit(&tx, AnswerEvent::Widgets(widgets.clone())).await;
            }
            widgets
        };
        let media_future = async {
            if media_kinds.is_empty() || !self.config.media.enabled {
                return Vec::new();
            }
            emit(&tx, AnswerEvent::Status("Finding media".into())).await;
            match self
                .media_search_with(&chat, &standalone, &media_kinds)
                .await
            {
                Ok(media) if !media.is_empty() => {
                    emit(&tx, AnswerEvent::Media(media.clone())).await;
                    media
                }
                Ok(_) => Vec::new(),
                Err(err) => {
                    tracing::warn!("media search failed: {err:#}");
                    Vec::new()
                }
            }
        };
        let research_future = self.research(
            &standalone,
            mode,
            !skip_search,
            &sources,
            &domains,
            &files,
            embedder.as_ref(),
            &tx,
        );

        let (widgets, media, (sources, research_context)) =
            tokio::join!(widgets_future, media_future, research_future);

        emit(&tx, AnswerEvent::Status("Writing the answer".into())).await;

        let mut context = research_context;
        if !widgets.is_empty() {
            context.push_str("\n<widgets>\n");
            for widget in &widgets {
                context.push_str(&format!("- {}\n", widget.summary()));
            }
            context.push_str("</widgets>");
        }

        let system_prompt = prompts::writer_prompt(&context, mode, &current_date(), &instructions);
        let mut messages = Vec::with_capacity(history.len() + 2);
        messages.push(Message::system(system_prompt));
        messages.extend(history);
        messages.push(Message::user(standalone));

        let mut stream = match chat.stream(&messages).await {
            Ok(stream) => stream,
            Err(err) => {
                let _ = tx.send(AnswerEvent::Error(err.to_string())).await;
                return Err(err);
            }
        };

        let mut answer = String::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(token) => {
                    if token.is_empty() {
                        continue;
                    }
                    answer.push_str(&token);
                    if tx.send(AnswerEvent::Token(token)).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.send(AnswerEvent::Error(err.to_string())).await;
                    return Err(err);
                }
            }
        }

        let answer = answer.trim().to_string();
        if answer.is_empty() {
            let err = anyhow::anyhow!("the model returned an empty answer");
            let _ = tx.send(AnswerEvent::Error(err.to_string())).await;
            return Err(err);
        }

        let answer = Answer {
            answer,
            sources,
            widgets,
            media,
            elapsed_ms: started.elapsed().as_millis() as u64,
            provider: chat.provider_id().to_string(),
            model: chat.model().to_string(),
        };
        emit(&tx, AnswerEvent::Done(answer.clone())).await;
        Ok(answer)
    }

    pub async fn answer(&self, request: AskRequest) -> Result<Answer> {
        let (tx, mut rx) = mpsc::channel::<AnswerEvent>(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        self.answer_stream(request, tx).await
    }

    pub async fn suggestions(
        &self,
        history: &[Message],
        chat_model: Option<&ModelRef>,
    ) -> Result<Vec<String>> {
        let history = sanitize_history(history, 6, 1_500);
        let chat = self.registry.chat(chat_model)?;
        let messages = vec![
            Message::system(prompts::SUGGESTER),
            Message::user(format!(
                "<conversation>\n{}\n</conversation>",
                format_history(&history)
            )),
        ];
        let raw = chat.complete_json(&messages).await?;
        Ok(parse_suggestions(&raw, &history))
    }

    pub async fn discover(&self, topic: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let topic = topic.trim();
        if topic.is_empty() {
            bail!("topic must not be empty");
        }
        if topic.chars().count() > 100 {
            bail!("topic is too long");
        }
        let query = if topic.to_ascii_lowercase().contains("news") {
            topic.to_string()
        } else {
            format!("{topic} latest news")
        };
        let mut hits = self.search.search_news(&query).await?;
        hits.truncate(limit.clamp(1, 20));
        Ok(hits)
    }

    pub async fn media_search(
        &self,
        query: &str,
        kinds: &[MediaKind],
        chat_model: Option<&ModelRef>,
    ) -> Result<Vec<MediaResult>> {
        let query = sanitize_query(query)?;
        if !self.config.media.enabled {
            bail!("media search is disabled");
        }
        let chat = self.registry.chat(chat_model).ok();
        let kinds = dedupe_media(kinds);
        if kinds.is_empty() {
            bail!("choose at least one media type");
        }
        match chat {
            Some(chat) => self.media_search_with(&chat, &query, &kinds).await,
            None => self.media_via_search(&query, &kinds).await,
        }
    }

    async fn media_search_with(
        &self,
        chat: &ChatClient,
        query: &str,
        kinds: &[MediaKind],
    ) -> Result<Vec<MediaResult>> {
        let rewritten = self.rewrite_media_query(chat, query, kinds).await;
        self.media_via_search(&rewritten, kinds).await
    }

    async fn media_via_search(&self, query: &str, kinds: &[MediaKind]) -> Result<Vec<MediaResult>> {
        let mut results = Vec::new();
        for kind in kinds {
            match self.search.media(query, *kind).await {
                Ok(mut items) => {
                    items.truncate(self.config.media.max_results);
                    results.append(&mut items);
                }
                Err(err) => tracing::warn!("{} search failed: {err:#}", kind.as_str()),
            }
        }
        let mut seen = std::collections::HashSet::new();
        results.retain(|item| seen.insert(item.url.clone()));
        results.truncate(self.config.media.max_results * 2);
        Ok(results)
    }

    async fn rewrite_media_query(
        &self,
        chat: &ChatClient,
        query: &str,
        kinds: &[MediaKind],
    ) -> String {
        let kind = if kinds.contains(&MediaKind::Videos) {
            "video"
        } else {
            "image"
        };
        let messages = vec![
            Message::system(prompts::MEDIA_REWRITE),
            Message::user(format!("Media type: {kind}\nQuestion: {query}")),
        ];
        match chat.complete(&messages, false).await {
            Ok(text) => {
                let line = text
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .trim();
                if line.is_empty() || line.chars().count() > 220 {
                    query.to_string()
                } else {
                    line.to_string()
                }
            }
            Err(err) => {
                tracing::debug!("media query rewrite failed: {err:#}");
                query.to_string()
            }
        }
    }

    async fn classify(
        &self,
        chat: &ChatClient,
        query: &str,
        history: &[Message],
        mode: Mode,
    ) -> Classification {
        if mode == Mode::Speed {
            return heuristic_classification(query);
        }
        let messages = vec![
            Message::system(prompts::CLASSIFIER),
            Message::user(format!(
                "<conversation_history>\n{}\n</conversation_history>\n<user_query>\n{}\n</user_query>",
                format_history(history),
                query
            )),
        ];
        match chat.complete_json(&messages).await {
            Ok(raw) => parse_classification(&raw),
            Err(err) => {
                tracing::warn!("classifier failed ({err:#}); using heuristic");
                heuristic_classification(query)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn research(
        &self,
        standalone: &str,
        mode: Mode,
        search_enabled: bool,
        sources: &[SourceKind],
        domains: &[String],
        file_ids: &[String],
        embedder: Option<&Embedder>,
        tx: &mpsc::Sender<AnswerEvent>,
    ) -> (Vec<Source>, String) {
        let note = prompts::no_search_note().to_string();
        let mut docs: Vec<Doc> = Vec::new();

        if search_enabled {
            emit(tx, AnswerEvent::Status("Searching the web".into())).await;
            let categories = search::categories_for(&self.config.search, sources);
            let query = apply_domains(standalone, domains);
            match self.search.search(&query, &categories).await {
                Ok(hits) if !hits.is_empty() => {
                    let limit = pages_limit(mode, self.config.search.max_results);
                    emit(
                        tx,
                        AnswerEvent::Status(format!(
                            "Reading up to {} pages",
                            limit.min(hits.len())
                        )),
                    )
                    .await;
                    docs = self.gather_documents(hits, mode).await;
                }
                Ok(_) => {
                    emit(
                        tx,
                        AnswerEvent::Status("No results found; answering directly".into()),
                    )
                    .await;
                }
                Err(err) => {
                    tracing::warn!("search failed: {err:#}");
                    emit(
                        tx,
                        AnswerEvent::Status(format!(
                            "Search unavailable ({}); answering directly",
                            truncate_chars(&err.to_string(), 120)
                        )),
                    )
                    .await;
                }
            }
        }

        if !file_ids.is_empty() {
            if let Some(store) = &self.store {
                match self.upload_docs(store, file_ids, standalone, mode).await {
                    Ok(mut uploads) => docs.append(&mut uploads),
                    Err(err) => tracing::warn!("upload retrieval failed: {err:#}"),
                }
            }
        }

        if docs.is_empty() {
            return (Vec::new(), note);
        }

        let (selected, ranked_chunks) =
            self.select_context(&docs, standalone, mode, embedder).await;
        if selected.is_empty() {
            return (Vec::new(), note);
        }
        let (context, sources) = build_context(
            &docs,
            &selected,
            &ranked_chunks,
            self.config.agent.max_context_chars,
        );
        if !sources.is_empty() {
            emit(tx, AnswerEvent::Sources(sources.clone())).await;
        }
        (sources, context)
    }

    async fn gather_documents(&self, hits: Vec<SearchHit>, mode: Mode) -> Vec<Doc> {
        let limit = pages_limit(mode, self.config.search.max_results).min(hits.len());
        let semaphore = Arc::new(Semaphore::new(self.config.search.concurrency.max(1)));
        let mut tasks = Vec::with_capacity(limit);

        for hit in hits.into_iter().take(limit) {
            let scraper = self.scraper.clone();
            let permit_pool = Arc::clone(&semaphore);
            tasks.push(tokio::spawn(async move {
                let permit = permit_pool.acquire_owned().await.ok();
                let fetched = scraper.fetch(&hit.url).await;
                drop(permit);
                match fetched {
                    Ok(page) => doc_from_page(page, &hit),
                    Err(err) => {
                        tracing::debug!("scrape failed for {}: {err:#}", hit.url);
                        Doc {
                            title: hit.title,
                            url: hit.url,
                            text: hit.snippet.clone(),
                            snippet: hit.snippet,
                        }
                    }
                }
            }));
        }

        let mut docs = Vec::with_capacity(tasks.len());
        for task in tasks {
            if let Ok(doc) = task.await {
                docs.push(doc);
            }
        }
        docs
    }

    async fn upload_docs(
        &self,
        store: &Store,
        file_ids: &[String],
        query: &str,
        mode: Mode,
    ) -> Result<Vec<Doc>> {
        let limit = match mode {
            Mode::Speed => 30,
            Mode::Balanced => 80,
            Mode::Quality => 120,
        };
        let chunks = store.chunks_for(file_ids, limit).await?;
        if chunks.is_empty() {
            return Ok(Vec::new());
        }
        let mut scored: Vec<(f32, usize)> = chunks
            .iter()
            .enumerate()
            .map(|(index, chunk)| (keyword_score(query, &chunk.content), index))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let take = match mode {
            Mode::Speed => 4,
            Mode::Balanced => 8,
            Mode::Quality => 12,
        };
        let docs = scored
            .into_iter()
            .take(take)
            .filter(|(score, _)| *score > 0.0)
            .map(|(_, index)| {
                let chunk = &chunks[index];
                Doc {
                    title: chunk.file_name.clone(),
                    url: format!("upload://{}/{}", chunk.file_id, chunk.index),
                    text: chunk.content.clone(),
                    snippet: truncate_chars(&chunk.content, 280),
                }
            })
            .collect();
        Ok(docs)
    }

    async fn select_context(
        &self,
        docs: &[Doc],
        standalone: &str,
        mode: Mode,
        embedder: Option<&Embedder>,
    ) -> (Vec<usize>, Vec<(usize, String)>) {
        let chunk_chars = if mode == Mode::Quality { 1_600 } else { 1_200 };
        let overlap = 120;

        let mut chunks: Vec<(usize, String)> = Vec::new();
        for (doc_index, doc) in docs.iter().enumerate() {
            for chunk in chunk_text(&doc.text, chunk_chars, overlap)
                .into_iter()
                .take(self.config.search.chunks_per_page)
            {
                chunks.push((doc_index, chunk));
            }
        }
        if chunks.is_empty() {
            return (Vec::new(), Vec::new());
        }

        let mut scores = vec![0.0f32; chunks.len()];
        let mut embedded = false;

        if let Some(embedder) = embedder {
            let texts: Vec<String> = chunks.iter().map(|(_, text)| text.clone()).collect();
            match embedder.embed(&texts, self.registry.batch_size()).await {
                Ok(vectors) if vectors.len() == texts.len() => {
                    match embedder.embed(&[standalone.to_string()], 1).await {
                        Ok(query_vectors) if !query_vectors.is_empty() => {
                            for (i, vector) in vectors.iter().enumerate() {
                                scores[i] = cosine_similarity(&query_vectors[0], vector);
                            }
                            embedded = true;
                        }
                        Ok(_) => tracing::warn!("empty query embedding; using keyword ranking"),
                        Err(err) => {
                            tracing::warn!("query embedding failed: {err:#}; using keywords")
                        }
                    }
                }
                Ok(vectors) => tracing::warn!(
                    "embedding count mismatch ({} vs {}); using keyword ranking",
                    vectors.len(),
                    texts.len()
                ),
                Err(err) => tracing::warn!("embeddings failed: {err:#}; using keyword ranking"),
            }
        }

        if !embedded {
            for (i, (_, text)) in chunks.iter().enumerate() {
                scores[i] = keyword_score(standalone, text);
            }
        }

        let mut order: Vec<usize> = (0..chunks.len()).collect();
        order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));

        let take = context_chunk_limit(mode, self.config.agent.context_chunks);
        let mut selected_docs: Vec<usize> = Vec::new();
        let mut selected_chunks: Vec<(usize, String)> = Vec::new();
        for &index in order.iter().take(take) {
            if scores[index] <= 0.0 && embedded {
                continue;
            }
            let (doc_index, ref text) = chunks[index];
            if !selected_docs.contains(&doc_index) {
                selected_docs.push(doc_index);
            }
            selected_chunks.push((doc_index, text.clone()));
        }
        if selected_chunks.is_empty() {
            if let Some(&index) = order.first() {
                let (doc_index, ref text) = chunks[index];
                selected_docs.push(doc_index);
                selected_chunks.push((doc_index, text.clone()));
            }
        }

        (selected_docs, selected_chunks)
    }
}

#[derive(Debug, Clone, Default)]
struct Classification {
    skip_search: bool,
    standalone: String,
    academic_search: bool,
    discussion_search: bool,
    show_weather_widget: bool,
    show_stock_widget: bool,
    show_calculation_widget: bool,
}

#[derive(Debug, Clone)]
struct Doc {
    title: String,
    url: String,
    text: String,
    snippet: String,
}

fn doc_from_page(page: ScrapedPage, hit: &SearchHit) -> Doc {
    Doc {
        title: if page.title.trim().is_empty() {
            hit.title.clone()
        } else {
            page.title
        },
        url: page.url,
        text: if page.text.trim().len() < 40 {
            hit.snippet.clone()
        } else {
            page.text
        },
        snippet: if page.snippet.trim().is_empty() {
            hit.snippet.clone()
        } else {
            page.snippet
        },
    }
}

fn build_context(
    docs: &[Doc],
    selected_docs: &[usize],
    selected_chunks: &[(usize, String)],
    max_chars: usize,
) -> (String, Vec<Source>) {
    let mut bodies: Vec<String> = vec![String::new(); selected_docs.len()];
    let mut used = 0usize;
    for (doc_index, text) in selected_chunks {
        let Some(position) = selected_docs.iter().position(|d| d == doc_index) else {
            continue;
        };
        if used >= max_chars {
            break;
        }
        let remaining = max_chars - used;
        let piece = truncate_chars(text, remaining);
        used += piece.chars().count();
        if !bodies[position].is_empty() {
            bodies[position].push_str("\n\n");
        }
        bodies[position].push_str(&piece);
    }

    let mut out = String::from("<search_results>\n");
    let mut sources = Vec::with_capacity(selected_docs.len());
    for (position, &doc_index) in selected_docs.iter().enumerate() {
        if bodies[position].trim().is_empty() {
            continue;
        }
        let doc = &docs[doc_index];
        sources.push(Source {
            title: doc.title.clone(),
            url: doc.url.clone(),
            snippet: truncate_chars(&doc.snippet, 320),
        });
        let index = sources.len();
        out.push_str(&format!(
            "<result index=\"{}\" title=\"{}\" url=\"{}\">\n{}\n</result>\n",
            index,
            doc.title.replace('"', "'"),
            doc.url.replace('"', "'"),
            bodies[position].trim()
        ));
    }
    out.push_str("</search_results>");
    (out, sources)
}

fn effective_sources(requested: &[SourceKind], classification: &Classification) -> Vec<SourceKind> {
    if !requested.is_empty() {
        let mut out = requested.to_vec();
        out.sort_by_key(|kind| match kind {
            SourceKind::Web => 0,
            SourceKind::Academic => 1,
            SourceKind::Discussions => 2,
        });
        out.dedup();
        return out;
    }
    let mut out = Vec::new();
    if classification.academic_search {
        out.push(SourceKind::Academic);
    }
    if classification.discussion_search {
        out.push(SourceKind::Discussions);
    }
    if out.is_empty() {
        out.push(SourceKind::Web);
    }
    out
}

fn sanitize_domains(domains: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in domains.iter().take(8) {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let candidate = if raw.contains("://") {
            raw.to_string()
        } else {
            format!("https://{raw}")
        };
        let Ok(url) = url::Url::parse(&candidate) else {
            continue;
        };
        let Some(host) = url.host_str() else {
            continue;
        };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.parse::<std::net::IpAddr>().is_ok() {
            continue;
        }
        if host.len() < 3
            || host.len() > 253
            || !host.contains('.')
            || host.starts_with('.')
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        {
            continue;
        }
        if !out.iter().any(|item| item == &host) {
            out.push(host);
        }
        if out.len() >= 5 {
            break;
        }
    }
    out
}

fn apply_domains(query: &str, domains: &[String]) -> String {
    if domains.is_empty() || query.to_ascii_lowercase().contains("site:") {
        return query.to_string();
    }
    if domains.len() == 1 {
        return format!("{query} site:{}", domains[0]);
    }
    let restriction = domains
        .iter()
        .map(|domain| format!("site:{domain}"))
        .collect::<Vec<_>>()
        .join(" OR ");
    format!("{query} ({restriction})")
}

fn sanitize_file_ids(ids: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for id in ids.iter().take(8) {
        let id = id.trim();
        if id.is_empty() || id.len() > 100 {
            continue;
        }
        if !out.iter().any(|item| item == id) {
            out.push(id.to_string());
        }
    }
    out
}

fn dedupe_media(kinds: &[MediaKind]) -> Vec<MediaKind> {
    let mut out = Vec::new();
    for kind in kinds {
        if !out.contains(kind) {
            out.push(*kind);
        }
    }
    out
}

fn compose_instructions(base: &str, extra: Option<&str>) -> String {
    let mut parts = Vec::new();
    if !base.trim().is_empty() {
        parts.push(base.trim().to_string());
    }
    if let Some(extra) = extra {
        if !extra.trim().is_empty() {
            parts.push(extra.trim().to_string());
        }
    }
    truncate_chars(&parts.join("\n\n"), 6_000)
}

fn pages_limit(mode: Mode, configured: usize) -> usize {
    match mode {
        Mode::Speed => configured.min(3),
        Mode::Balanced => configured,
        Mode::Quality => configured,
    }
}

fn context_chunk_limit(mode: Mode, configured: usize) -> usize {
    match mode {
        Mode::Speed => configured.min(5),
        Mode::Balanced => configured,
        Mode::Quality => (configured * 2).min(24),
    }
}

fn sanitize_query(raw: &str) -> Result<String> {
    let query = raw.trim();
    if query.is_empty() {
        bail!("message must not be empty");
    }
    if query.chars().count() > 8_000 {
        bail!("message is too long (max 8000 characters)");
    }
    Ok(query.to_string())
}

fn sanitize_history(history: &[Message], max_turns: usize, max_chars: usize) -> Vec<Message> {
    let mut out: Vec<Message> = history
        .iter()
        .filter(|m| m.role == "user" || m.role == "assistant")
        .filter(|m| !m.content.trim().is_empty())
        .map(|m| Message {
            role: m.role.clone(),
            content: truncate_chars(&m.content, max_chars),
        })
        .collect();
    if out.len() > max_turns {
        out.drain(..out.len() - max_turns);
    }
    out
}

fn format_history(history: &[Message]) -> String {
    if history.is_empty() {
        return "(no previous messages)".into();
    }
    history
        .iter()
        .map(|m| {
            let speaker = if m.role == "assistant" {
                "Assistant"
            } else {
                "User"
            };
            format!("{speaker}: {}", truncate_chars(&m.content, 1_000))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_classification(raw: &str) -> Classification {
    let json_text = extract_json_object(raw).unwrap_or(raw);
    let value: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
    let object = value.get("classification").unwrap_or(&value);

    let bool_field = |names: &[&str]| -> bool {
        names
            .iter()
            .find_map(|name| object.get(*name).and_then(Value::as_bool))
            .unwrap_or(false)
    };

    let standalone = object
        .get("standaloneFollowUp")
        .or_else(|| object.get("standalone_follow_up"))
        .or_else(|| value.get("standaloneFollowUp"))
        .or_else(|| value.get("standalone_follow_up"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    Classification {
        skip_search: bool_field(&["skipSearch", "skip_search"]),
        standalone,
        academic_search: bool_field(&["academicSearch", "academic_search"]),
        discussion_search: bool_field(&["discussionSearch", "discussion_search"]),
        show_weather_widget: bool_field(&["showWeatherWidget", "show_weather_widget"]),
        show_stock_widget: bool_field(&["showStockWidget", "show_stock_widget"]),
        show_calculation_widget: bool_field(&["showCalculationWidget", "show_calculation_widget"]),
    }
}

fn parse_suggestions(raw: &str, history: &[Message]) -> Vec<String> {
    let json_text = extract_json_object(raw).unwrap_or(raw);
    let value: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
    let candidates = value
        .get("suggestions")
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    let mut out = Vec::new();
    if let Some(items) = candidates {
        for item in items {
            if let Some(text) = item.as_str() {
                let text = truncate_chars(text.trim(), 140);
                if !text.is_empty() && !out.contains(&text) {
                    out.push(text);
                }
            }
            if out.len() >= 4 {
                break;
            }
        }
    }
    if out.is_empty() {
        if let Some(last) = history.iter().rev().find(|message| message.role == "user") {
            let topic = truncate_chars(last.content.trim(), 80);
            if !topic.is_empty() {
                out.push(format!("Tell me more about {topic}"));
                out.push(format!("What are the latest developments in {topic}?"));
            }
        }
    }
    out
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let bytes = raw.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, byte) in bytes[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let end = start + offset + 1;
                    return Some(&raw[start..end]);
                }
            }
            _ => {}
        }
    }
    None
}

fn heuristic_classification(query: &str) -> Classification {
    let lowered = query.to_ascii_lowercase();
    let trimmed = lowered.trim().trim_end_matches(['!', '.', '?', ',']);
    let first_word = trimmed.split_whitespace().next().unwrap_or("");
    let small_talk = matches!(
        trimmed,
        "thank you" | "thanks a lot" | "good morning" | "good evening"
    ) || (trimmed.split_whitespace().count() <= 3
        && matches!(
            first_word,
            "hi" | "hello" | "hey" | "thanks" | "thank" | "ok" | "okay" | "cool" | "bye"
        ));
    let calculation = (lowered.chars().any(|c| c.is_ascii_digit())
        && lowered
            .chars()
            .any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '%')))
        || lowered.contains("calculate")
        || lowered.contains("how much is")
        || lowered.contains("percent of");
    let skip_search = small_talk || (calculation && !contains_search_topic(&lowered));
    Classification {
        skip_search,
        standalone: query.to_string(),
        academic_search: [
            "study", "paper", "research", "academic", "arxiv", "journal", "science",
        ]
        .iter()
        .any(|term| lowered.contains(term)),
        discussion_search: [
            "reddit",
            "forum",
            "discussion",
            "opinion",
            "people say",
            "community",
        ]
        .iter()
        .any(|term| lowered.contains(term)),
        show_weather_widget: [
            "weather",
            "forecast",
            "temperature",
            "rain",
            "snow",
            "humidity",
        ]
        .iter()
        .any(|term| lowered.contains(term)),
        show_stock_widget: [
            "stock",
            "stocks",
            "share price",
            "ticker",
            "nasdaq",
            "nyse",
            "market cap",
            "apple",
            "tesla",
            "nvidia",
            "microsoft",
            "amazon",
            "google",
        ]
        .iter()
        .any(|term| lowered.contains(term)),
        show_calculation_widget: calculation,
    }
}

fn contains_search_topic(lowered: &str) -> bool {
    [
        "weather", "stock", "news", "price", "who", "where", "when", "why", "how does", "explain",
        "compare", "latest", "today",
    ]
    .iter()
    .any(|term| lowered.contains(term))
}

fn current_date() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (seconds / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

async fn emit(tx: &mpsc::Sender<AnswerEvent>, event: AnswerEvent) {
    let _ = tx.send(event).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_classifier_json() {
        let raw = "{\"classification\":{\"skipSearch\":false,\"academicSearch\":true,\"showWeatherWidget\":true},\"standaloneFollowUp\":\"weather in Paris\"}";
        let parsed = parse_classification(raw);
        assert!(!parsed.skip_search);
        assert!(parsed.academic_search);
        assert!(parsed.show_weather_widget);
        assert_eq!(parsed.standalone, "weather in Paris");
    }

    #[test]
    fn parses_nested_classifier_json() {
        let raw = r#"{"classification":{"showStockWidget":true,"showCalculationWidget":true},"standaloneFollowUp":"compare AAPL"}"#;
        let parsed = parse_classification(raw);
        assert!(parsed.show_stock_widget);
        assert!(parsed.show_calculation_widget);
        assert_eq!(parsed.standalone, "compare AAPL");
    }

    #[test]
    fn handles_garbage_classifier_output() {
        let parsed = parse_classification("not json");
        assert!(!parsed.skip_search);
        assert!(parsed.standalone.is_empty());
    }

    #[test]
    fn heuristic_skips_small_talk() {
        assert!(heuristic_classification("hello there").skip_search);
        assert!(!heuristic_classification("what is the capital of France?").skip_search);
        assert!(heuristic_classification("what is 15 * 4").show_calculation_widget);
        assert!(heuristic_classification("weather in Paris").show_weather_widget);
    }

    #[test]
    fn history_is_bounded() {
        let messages: Vec<Message> = (0..20)
            .map(|i| Message::user(format!("message {i}")))
            .collect();
        let sanitized = sanitize_history(&messages, 8, 5);
        assert_eq!(sanitized.len(), 8);
        assert_eq!(sanitized[0].content.chars().count(), 5);
    }

    #[test]
    fn sanitizes_queries() {
        assert!(sanitize_query("   ").is_err());
        assert!(sanitize_query(&"x".repeat(8_001)).is_err());
        assert_eq!(sanitize_query("  hello  ").unwrap(), "hello");
    }

    #[test]
    fn sanitizes_domains() {
        let domains = sanitize_domains(&[
            "example.com".into(),
            "https://docs.rs/std".into(),
            "not a domain".into(),
            "http://127.0.0.1".into(),
        ]);
        assert_eq!(domains, vec!["example.com", "docs.rs"]);
        assert_eq!(
            apply_domains("rust", &domains),
            "rust (site:example.com OR site:docs.rs)"
        );
    }

    #[test]
    fn builds_numbered_context() {
        let docs = vec![
            Doc {
                title: "A".into(),
                url: "https://a.example".into(),
                text: "alpha".into(),
                snippet: "alpha snippet".into(),
            },
            Doc {
                title: "B".into(),
                url: "https://b.example".into(),
                text: "beta".into(),
                snippet: "beta snippet".into(),
            },
        ];
        let (context, sources) = build_context(
            &docs,
            &[0, 1],
            &[(0, "alpha".into()), (1, "beta".into())],
            1000,
        );
        assert!(context.contains("index=\"1\""));
        assert!(context.contains("index=\"2\""));
        assert_eq!(sources.len(), 2);
        assert!(context.contains("https://b.example"));
    }

    #[test]
    fn mode_limits_are_smaller_for_speed() {
        assert_eq!(pages_limit(Mode::Speed, 8), 3);
        assert_eq!(context_chunk_limit(Mode::Speed, 10), 5);
        assert_eq!(context_chunk_limit(Mode::Balanced, 10), 10);
    }

    #[test]
    fn parses_suggestions() {
        let raw = r#"{"suggestions":["one","two","two","three"]}"#;
        let suggestions = parse_suggestions(raw, &[]);
        assert_eq!(suggestions, vec!["one", "two", "three"]);
    }

    #[test]
    fn current_date_looks_like_iso() {
        let date = current_date();
        assert_eq!(date.len(), 10);
        assert_eq!(&date[4..5], "-");
    }
}
