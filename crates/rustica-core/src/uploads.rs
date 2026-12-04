//! Native extraction for uploaded documents.
//!
//! PDF, DOCX and plain text are parsed in-process. Images are recognised by
//! the caller and described with a vision model instead.

use std::io::{Cursor, Read};

use anyhow::{anyhow, bail, Context, Result};

use crate::config::UploadsConfig;
use crate::text::{chunk_text, truncate_chars};

#[derive(Debug, Clone)]
pub struct Extracted {
    pub name: String,
    pub mime: String,
    pub size: usize,
    pub text: Option<String>,
    pub image: bool,
}

pub fn extract(
    name: &str,
    declared_mime: &str,
    bytes: &[u8],
    config: &UploadsConfig,
) -> Result<Extracted> {
    if bytes.is_empty() {
        bail!("the file is empty");
    }
    if bytes.len() > config.max_bytes {
        bail!(
            "file is too large ({} bytes, limit {} bytes)",
            bytes.len(),
            config.max_bytes
        );
    }
    let guessed = mime_guess::from_path(name)
        .first_or_octet_stream()
        .essence_str()
        .to_string();
    let mime = if declared_mime.trim().is_empty() || declared_mime == "application/octet-stream" {
        guessed
    } else {
        declared_mime.trim().to_ascii_lowercase()
    };
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();

    let image = mime.starts_with("image/")
        && matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        );

    let text = if image {
        None
    } else if mime == "application/pdf" || extension == "pdf" {
        let raw = pdf_extract::extract_text_from_mem(bytes).context("extracting text from PDF")?;
        Some(clean_text(&raw, config.max_chars))
    } else if mime.contains("wordprocessingml")
        || mime == "application/msword"
        || extension == "docx"
    {
        Some(clean_text(
            &extract_docx(bytes, config.max_bytes)?,
            config.max_chars,
        ))
    } else if mime.starts_with("text/")
        || mime == "application/json"
        || mime == "application/xml"
        || matches!(
            extension.as_str(),
            "txt"
                | "md"
                | "markdown"
                | "csv"
                | "tsv"
                | "json"
                | "toml"
                | "yaml"
                | "yml"
                | "xml"
                | "html"
                | "htm"
                | "rs"
                | "py"
                | "js"
                | "ts"
                | "css"
                | "log"
                | "ini"
                | "cfg"
                | "conf"
        )
    {
        let raw = String::from_utf8_lossy(bytes);
        Some(clean_text(&raw, config.max_chars))
    } else if mime == "application/octet-stream" && extension.is_empty() {
        let raw = String::from_utf8_lossy(bytes);
        if raw.chars().any(|c| c == '\u{FFFD}' || c == '\0') {
            bail!("unsupported binary file; upload PDF, DOCX, text or an image");
        }
        Some(clean_text(&raw, config.max_chars))
    } else {
        bail!("unsupported file type '{mime}'; upload PDF, DOCX, text or an image");
    };

    if let Some(text) = &text {
        if text.trim().is_empty() {
            bail!("no readable text was found in the file");
        }
    }

    Ok(Extracted {
        name: name.chars().take(240).collect(),
        mime,
        size: bytes.len(),
        text,
        image,
    })
}

pub fn chunk_document(text: &str, config: &UploadsConfig) -> Vec<String> {
    let mut chunks = chunk_text(text, config.chunk_chars, config.chunk_overlap);
    chunks.truncate(config.chunks_per_file);
    chunks
}

fn clean_text(raw: &str, max_chars: usize) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len().min(max_chars * 4));
    let mut blank_lines = 0;
    for line in normalized.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank_lines += 1;
            if blank_lines > 1 {
                continue;
            }
        } else {
            blank_lines = 0;
        }
        out.push_str(line);
        out.push('\n');
        if out.chars().count() >= max_chars * 2 {
            break;
        }
    }
    truncate_chars(out.trim(), max_chars)
}

fn extract_docx(bytes: &[u8], max_bytes: usize) -> Result<String> {
    let cursor = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor).context("opening DOCX archive")?;
    let document = archive
        .by_name("word/document.xml")
        .context("DOCX is missing word/document.xml")?;
    let mut xml = String::new();
    document
        .take(max_bytes.max(1) as u64)
        .read_to_string(&mut xml)
        .context("reading DOCX document XML")?;
    Ok(docx_xml_to_text(&xml))
}

fn docx_xml_to_text(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() / 4);
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        if start > 0 {
            out.push_str(&unescape_xml(&rest[..start]));
        }
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        if closing && name == "w:p" {
            out.push('\n');
        } else if name == "w:tab" {
            out.push('\t');
        } else if name == "w:br" || name == "w:cr" {
            out.push('\n');
        }
        rest = &rest[start + end + 1..];
    }
    if !rest.is_empty() {
        out.push_str(&unescape_xml(rest));
    }
    let mut cleaned = String::with_capacity(out.len());
    let mut last_blank = false;
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() {
            if last_blank {
                continue;
            }
            last_blank = true;
        } else {
            last_blank = false;
        }
        cleaned.push_str(line);
        cleaned.push('\n');
    }
    cleaned.trim().to_string()
}

fn unescape_xml(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

pub fn image_data_url(mime: &str, bytes: &[u8]) -> String {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("data:{mime};base64,{encoded}")
}

#[allow(dead_code)]
pub fn ensure_supported_mime(mime: &str) -> Result<()> {
    if mime.starts_with("image/") || mime.starts_with("text/") {
        return Ok(());
    }
    if matches!(
        mime,
        "application/pdf"
            | "application/json"
            | "application/xml"
            | "application/msword"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    ) {
        return Ok(());
    }
    Err(anyhow!("unsupported file type '{mime}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> UploadsConfig {
        UploadsConfig {
            max_chars: 5_000,
            chunk_chars: 600,
            chunk_overlap: 60,
            chunks_per_file: 10,
            ..UploadsConfig::default()
        }
    }

    #[test]
    fn extracts_plain_text() {
        let result = extract("notes.txt", "text/plain", b"Hello there", &config()).unwrap();
        assert_eq!(result.text.as_deref(), Some("Hello there"));
        assert!(!result.image);
    }

    #[test]
    fn truncates_long_text() {
        let raw = "word ".repeat(2_000);
        let result = extract("long.txt", "text/plain", raw.as_bytes(), &config()).unwrap();
        assert!(result.text.as_deref().unwrap().chars().count() <= 5_000);
        assert!(result.text.as_deref().unwrap().contains("word"));
    }

    #[test]
    fn detects_images() {
        let result = extract(
            "photo.png",
            "image/png",
            &[0x89, b'P', b'N', b'G'],
            &config(),
        )
        .unwrap();
        assert!(result.image);
        assert!(result.text.is_none());
    }

    #[test]
    fn rejects_unknown_binary() {
        assert!(extract(
            "thing.exe",
            "application/x-msdownload",
            &[0, 1, 2],
            &config()
        )
        .is_err());
    }

    #[test]
    fn converts_docx_xml() {
        let xml = "<w:document><w:body><w:p><w:r><w:t>Hello &amp; welcome</w:t></w:r></w:p><w:p><w:r><w:t>Second line</w:t></w:r></w:p></w:body></w:document>";
        let text = docx_xml_to_text(xml);
        assert!(text.contains("Hello & welcome"));
        assert!(text.contains("Second line"));
    }

    #[test]
    fn chunks_and_limits() {
        let text = "Sentence one. Sentence two. Sentence three. ".repeat(100);
        let chunks = chunk_document(&text, &config());
        assert!(chunks.len() > 1);
        assert!(chunks.len() <= 10);
        for chunk in chunks {
            assert!(chunk.chars().count() <= 600);
        }
    }
}
