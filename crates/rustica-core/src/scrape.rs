//! Lightweight page reader. No headless browser: fetch HTML, strip chrome,
//! keep the readable text. Capped bytes + chars and blocked private addresses.

use std::net::IpAddr;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::config::SearchConfig;

const SKIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "svg", "iframe", "canvas", "form", "nav", "footer", "header",
    "aside", "button", "input", "select", "textarea", "template", "source", "video", "audio",
    "picture", "menu",
];

const BLOCK_TAGS: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "li",
    "ul",
    "ol",
    "tr",
    "td",
    "th",
    "table",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "pre",
    "br",
    "hr",
    "figure",
    "figcaption",
    "main",
    "details",
    "summary",
];

#[derive(Debug, Clone)]
pub struct ScrapedPage {
    pub url: String,
    pub title: String,
    pub text: String,
    pub snippet: String,
}

#[derive(Debug, Clone)]
pub struct Extracted {
    pub title: String,
    pub description: String,
    pub text: String,
}

#[derive(Clone)]
pub struct Scraper {
    http: reqwest::Client,
    config: SearchConfig,
}

impl Scraper {
    pub fn new(config: &SearchConfig) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!(
                "Mozilla/5.0 (compatible; Rustica/",
                env!("CARGO_PKG_VERSION"),
                "; +https://github.com/)"
            ))
            .timeout(Duration::from_secs(config.timeout_secs.max(3)))
            .redirect(reqwest::redirect::Policy::limited(3))
            .pool_max_idle_per_host(4)
            .build()
            .context("building HTTP client for page fetching")?;
        Ok(Self {
            http,
            config: config.clone(),
        })
    }

    pub async fn fetch(&self, raw_url: &str) -> Result<ScrapedPage> {
        let url = Url::parse(raw_url).context("invalid result URL")?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("unsupported URL scheme");
        }
        ensure_public_url(&url).await?;

        let response = self
            .http
            .get(url.clone())
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.1",
            )
            .send()
            .await
            .with_context(|| format!("fetching {url}"))?;

        let status = response.status();
        if !status.is_success() {
            bail!("HTTP {}", status.as_u16());
        }
        // A redirect could have landed somewhere private; check before reading.
        ensure_public_url(response.url()).await?;

        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_html = content_type.contains("text/html") || content_type.contains("xhtml");
        let is_text = content_type.starts_with("text/") || content_type.is_empty();
        if !is_html && !is_text {
            bail!("unsupported content type '{content_type}'");
        }

        if let Some(length) = response.content_length() {
            if length as usize > self.config.max_page_bytes {
                bail!("page larger than max_page_bytes");
            }
        }

        let final_url = response.url().to_string();
        let mut body: Vec<u8> = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("reading page body")?;
            if body.len() + chunk.len() > self.config.max_page_bytes {
                body.extend_from_slice(&chunk[..self.config.max_page_bytes - body.len()]);
                break;
            }
            body.extend_from_slice(&chunk);
        }
        let raw = String::from_utf8_lossy(&body);

        let extracted = if is_html {
            extract_html(&raw, self.config.max_page_chars)
        } else {
            Extracted {
                title: String::new(),
                description: String::new(),
                text: crate::text::truncate_chars(
                    &crate::text::normalize_whitespace(&raw),
                    self.config.max_page_chars,
                ),
            }
        };

        if extracted.text.trim().len() < 40 {
            bail!("page had little readable text");
        }

        let snippet = if extracted.description.trim().is_empty() {
            crate::text::truncate_chars(&extracted.text, 240)
        } else {
            crate::text::truncate_chars(&extracted.description, 320)
        };

        Ok(ScrapedPage {
            url: final_url,
            title: extracted.title.trim().to_string(),
            text: extracted.text,
            snippet,
        })
    }
}

/// Reject loopback/private/link-local targets so the server cannot be used as
/// an SSRF bridge into the local network.
pub async fn ensure_public_url(url: &Url) -> Result<()> {
    if !matches!(url.scheme(), "http" | "https") {
        bail!("only http(s) URLs are allowed");
    }
    let host = url
        .host_str()
        .context("URL has no host")?
        .to_ascii_lowercase();
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host == "0.0.0.0"
        || host == "[::1]"
    {
        bail!("refusing to fetch a local address");
    }

    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if !is_public_ip(ip) {
            bail!("refusing to fetch a private address");
        }
        return Ok(());
    }

    let port = url.port_or_known_default().unwrap_or(443);
    let mut addrs = tokio::net::lookup_host((host.as_str(), port))
        .await
        .with_context(|| format!("resolving {host}"))?;
    let mut resolved = false;
    for addr in addrs.by_ref() {
        resolved = true;
        if !is_public_ip(addr.ip()) {
            bail!("refusing to fetch a hostname that resolves to a private address");
        }
    }
    if !resolved {
        bail!("could not resolve {host}");
    }
    Ok(())
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast())
        }
    }
}

/// Extract title, meta description and readable body text.
pub fn extract_html(html: &str, max_chars: usize) -> Extracted {
    let document = Html::parse_document(html);

    let title = selector("title")
        .and_then(|sel| document.select(&sel).next())
        .map(|el| el.text().collect::<String>())
        .map(|s| crate::text::normalize_whitespace(&s))
        .filter(|s| !s.is_empty())
        .or_else(|| meta_content(&document, "og:title"))
        .or_else(|| meta_content(&document, "twitter:title"))
        .unwrap_or_default();

    let description = meta_content(&document, "description")
        .or_else(|| meta_content(&document, "og:description"))
        .unwrap_or_default();

    let text = readable_text(&document, max_chars);

    Extracted {
        title,
        description,
        text,
    }
}

fn readable_text(document: &Html, max_chars: usize) -> String {
    let mut best = String::new();
    for candidate in ["article", "main", "[role=main]", "body"] {
        let Some(sel) = selector(candidate) else {
            continue;
        };
        for element in document.select(&sel) {
            let mut raw = String::new();
            walk(element, &mut raw);
            let cleaned = clean_blocks(&raw, max_chars);
            if cleaned.chars().count() > best.chars().count() {
                best = cleaned;
            }
        }
        let substantial = best.chars().count() >= 400;
        if !best.trim().is_empty() && (candidate != "article" || substantial) {
            break;
        }
    }
    best
}

fn selector(raw: &str) -> Option<Selector> {
    Selector::parse(raw).ok()
}

fn meta_content(document: &Html, name: &str) -> Option<String> {
    let sel = Selector::parse(&format!("meta[name=\"{name}\"], meta[property=\"{name}\"]")).ok()?;
    for element in document.select(&sel) {
        if let Some(content) = element.value().attr("content") {
            let content = crate::text::normalize_whitespace(content);
            if !content.is_empty() {
                return Some(content);
            }
        }
    }
    None
}

fn walk(element: ElementRef<'_>, out: &mut String) {
    for child in element.children() {
        match child.value() {
            scraper::node::Node::Text(text) => out.push_str(text),
            scraper::node::Node::Element(el) => {
                let tag = el.name();
                if SKIP_TAGS.contains(&tag) {
                    continue;
                }
                let block = BLOCK_TAGS.contains(&tag);
                if block {
                    out.push('\n');
                }
                if let Some(child) = ElementRef::wrap(child) {
                    walk(child, out);
                }
                if block {
                    out.push('\n');
                }
            }
            _ => {
                if let Some(child) = ElementRef::wrap(child) {
                    walk(child, out);
                }
            }
        }
    }
}

/// Collapse spaces per line, drop empty/duplicate lines, enforce max chars.
fn clean_blocks(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars + 256));
    let mut chars = 0usize;
    let mut last_blank = false;
    for line in raw.lines() {
        let line = crate::text::normalize_whitespace(line);
        if line.is_empty() {
            if !last_blank && !out.is_empty() {
                out.push('\n');
                last_blank = true;
            }
            continue;
        }
        if chars >= max_chars {
            break;
        }
        let remaining = max_chars - chars;
        let piece = crate::text::truncate_chars(&line, remaining);
        chars += piece.chars().count();
        out.push_str(piece.trim_end_matches('…'));
        out.push('\n');
        last_blank = false;
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = r#"
        <html><head>
          <title>  Rust ownership  </title>
          <meta name="description" content="A short guide to ownership." />
          <style>.x{color:red}</style>
          <script>alert('nope')</script>
        </head>
        <body>
          <nav>Home | About</nav>
          <article>
            <h1>Ownership</h1>
            <p>Rust uses ownership to manage memory without a garbage collector.</p>
            <p>Each value has a single owner at a time.</p>
            <script>track()</script>
          </article>
          <footer>Copyright nobody</footer>
        </body></html>
    "#;

    #[test]
    fn extracts_article_and_strips_chrome() {
        let extracted = extract_html(HTML, 2000);
        assert_eq!(extracted.title, "Rust ownership");
        assert_eq!(extracted.description, "A short guide to ownership.");
        assert!(extracted.text.contains("single owner"));
        assert!(!extracted.text.contains("alert"));
        assert!(!extracted.text.contains("Home | About"));
        assert!(!extracted.text.contains("Copyright"));
        assert!(!extracted.text.contains("track"));
    }

    #[test]
    fn respects_char_cap() {
        let extracted = extract_html(HTML, 40);
        assert!(extracted.text.chars().count() <= 40);
    }

    #[test]
    fn private_addresses_are_rejected() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "169.254.1.1",
            "::1",
            "fd00::1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip} should be blocked");
        }
        for ip in ["1.1.1.1", "142.250.185.78", "2606:4700:4700::1111"] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip} should be allowed");
        }
    }

    #[tokio::test]
    async fn rejects_local_targets() {
        for raw in [
            "http://localhost:8080/x",
            "http://127.0.0.1/x",
            "http://[::1]/x",
        ] {
            let url = Url::parse(raw).unwrap();
            assert!(
                ensure_public_url(&url).await.is_err(),
                "{raw} should be blocked"
            );
        }
    }
}
