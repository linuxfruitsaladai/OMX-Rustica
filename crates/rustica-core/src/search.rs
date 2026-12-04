//! SearXNG JSON client. No search-engine HTML scraping, no headless browser.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::SearchConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Images,
    Videos,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Images => "images",
            MediaKind::Videos => "videos",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaResult {
    pub title: String,
    /// Page or original media URL.
    pub url: String,
    /// Display image. Falls back to the original URL.
    pub thumbnail: String,
    /// Embeddable iframe URL for videos, when the engine provides one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embed: Option<String>,
}

#[derive(Clone)]
pub struct SearchClient {
    http: reqwest::Client,
    config: SearchConfig,
}

#[derive(Debug, Deserialize)]
struct SearxResponse {
    #[serde(default)]
    results: Vec<SearxResult>,
    #[serde(default)]
    #[allow(dead_code)]
    suggestions: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct SearxResult {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    img_src: Option<String>,
    #[serde(default)]
    thumbnail_src: Option<String>,
    #[serde(default)]
    thumbnail: Option<String>,
    #[serde(default)]
    iframe_src: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    engine: Option<String>,
}

impl SearchClient {
    pub fn new(config: &SearchConfig) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("rustica/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(config.timeout_secs.max(3)))
            .pool_max_idle_per_host(2)
            .build()
            .context("building HTTP client for SearXNG")?;
        Ok(Self {
            http,
            config: config.clone(),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.config.searxng_url
    }

    async fn request(
        &self,
        query: &str,
        categories: &[String],
        engines: &[String],
        pageno: usize,
    ) -> Result<SearxResponse> {
        let base = self.config.searxng_url.trim_end_matches('/');
        let mut url = Url::parse(&format!("{base}/search"))
            .context("search.searxng_url is not a valid URL")?;
        {
            let mut params = url.query_pairs_mut();
            params.append_pair("q", query);
            params.append_pair("format", "json");
            if !categories.is_empty() {
                params.append_pair("categories", &categories.join(","));
            }
            if !engines.is_empty() {
                params.append_pair("engines", &engines.join(","));
            }
            if pageno > 1 {
                params.append_pair("pageno", &pageno.to_string());
            }
            if !self.config.language.trim().is_empty() {
                params.append_pair("language", self.config.language.trim());
            }
        }

        let response = self
            .http
            .get(url)
            .send()
            .await
            .with_context(|| format!("calling SearXNG at {base}"))?;

        let status = response.status();
        if !status.is_success() {
            let detail = response.text().await.unwrap_or_default();
            bail!(
                "SearXNG returned HTTP {}: {}. Is JSON output enabled in settings.yml?",
                status.as_u16(),
                crate::text::truncate_chars(detail.trim(), 200)
            );
        }

        response
            .json()
            .await
            .context("SearXNG did not return valid JSON (enable 'json' in search.formats)")
    }

    pub async fn search(&self, query: &str, categories: &[String]) -> Result<Vec<SearchHit>> {
        let parsed = self.request(query, categories, &[], 1).await?;
        Ok(self.hits(parsed))
    }

    /// Search news engines, used by the Discover feed.
    pub async fn search_news(&self, query: &str) -> Result<Vec<SearchHit>> {
        let categories = vec!["news".to_string()];
        let parsed = self
            .request(query, &categories, &self.config.news_engines, 1)
            .await?;
        let hits = self.hits(parsed);
        if hits.is_empty() {
            let categories = vec!["general".to_string()];
            let parsed = self.request(query, &categories, &[], 1).await?;
            return Ok(self.hits(parsed));
        }
        Ok(hits)
    }

    pub async fn media(&self, query: &str, kind: MediaKind) -> Result<Vec<MediaResult>> {
        let (category, engines) = match kind {
            MediaKind::Images => (
                "images".to_string(),
                vec!["bing images".to_string(), "google images".to_string()],
            ),
            MediaKind::Videos => ("videos".to_string(), vec!["youtube".to_string()]),
        };
        let parsed = self.request(query, &[category], &engines, 1).await?;
        let mut seen = std::collections::HashSet::new();
        let mut results = Vec::new();
        for item in parsed.results {
            let title = item.title.clone().unwrap_or_default().trim().to_string();
            let page = item.url.clone().unwrap_or_default().trim().to_string();
            let image = item
                .img_src
                .clone()
                .or_else(|| item.thumbnail_src.clone())
                .or_else(|| item.thumbnail.clone())
                .unwrap_or_default()
                .trim()
                .to_string();
            let thumbnail = item
                .thumbnail
                .clone()
                .or_else(|| item.thumbnail_src.clone())
                .or_else(|| item.img_src.clone())
                .unwrap_or_else(|| image.clone())
                .trim()
                .to_string();
            let embed = item
                .iframe_src
                .clone()
                .filter(|url| url.starts_with("https://") || url.starts_with("http://"));
            let url = if image.is_empty() { page } else { image };
            if url.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
                continue;
            }
            if !seen.insert(url.clone()) {
                continue;
            }
            results.push(MediaResult {
                title: if title.is_empty() {
                    kind.as_str().to_string()
                } else {
                    title
                },
                url,
                thumbnail: if thumbnail.is_empty() {
                    String::new()
                } else if thumbnail.starts_with("http") {
                    thumbnail
                } else {
                    String::new()
                },
                embed,
            });
            if results.len() >= self.config.max_results {
                break;
            }
        }
        Ok(results)
    }

    fn hits(&self, parsed: SearxResponse) -> Vec<SearchHit> {
        let mut seen = std::collections::HashSet::new();
        let mut hits = Vec::with_capacity(self.config.max_results);
        for item in parsed.results {
            let url = item.url.unwrap_or_default().trim().to_string();
            let title = item.title.unwrap_or_default().trim().to_string();
            if url.is_empty() || title.is_empty() || !seen.insert(url.clone()) {
                continue;
            }
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                continue;
            }
            hits.push(SearchHit {
                title,
                url,
                snippet: crate::text::truncate_chars(
                    &crate::text::normalize_whitespace(&item.content.unwrap_or_default()),
                    320,
                ),
            });
            if hits.len() >= self.config.max_results {
                break;
            }
        }
        hits
    }

    pub fn max_results(&self) -> usize {
        self.config.max_results
    }
}

/// Map the UI source toggles to SearXNG categories.
pub fn categories_for(config: &SearchConfig, sources: &[crate::agent::SourceKind]) -> Vec<String> {
    use crate::agent::SourceKind;
    if sources.is_empty() {
        return config.categories.clone();
    }
    let mut categories = Vec::new();
    for source in sources {
        match source {
            SourceKind::Web => categories.push("general".to_string()),
            SourceKind::Academic => categories.push("science".to_string()),
            SourceKind::Discussions => categories.push("social media".to_string()),
        }
    }
    categories.sort();
    categories.dedup();
    if categories.is_empty() {
        config.categories.clone()
    } else {
        categories
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::SourceKind;

    #[test]
    fn maps_sources_to_categories() {
        let config = SearchConfig::default();
        assert_eq!(categories_for(&config, &[]), vec!["general"]);
        assert_eq!(
            categories_for(&config, &[SourceKind::Academic, SourceKind::Web]),
            vec!["general", "science"]
        );
    }

    #[test]
    fn media_kinds_match_searx_categories() {
        assert_eq!(MediaKind::Images.as_str(), "images");
        assert_eq!(MediaKind::Videos.as_str(), "videos");
    }
}
