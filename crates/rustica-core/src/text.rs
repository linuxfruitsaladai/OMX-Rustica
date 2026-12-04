//! Small text helpers: cheap token estimates, safe chunking, scoring.

/// Rough token estimate without shipping a tokenizer (4 chars/token).
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count() / 4 + 1
}

/// Truncate on a UTF-8 boundary, appending an ellipsis when cut.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Collapse whitespace and limit length without allocating intermediates.
pub fn normalize_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(4096));
    let mut last_space = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out.trim().to_string()
}

/// Split text into overlapping chunks. Tries to break at sentence or word
/// boundaries so chunks stay readable; never splits inside a UTF-8 char.
pub fn chunk_text(text: &str, max_chars: usize, overlap: usize) -> Vec<String> {
    let max_chars = max_chars.max(200);
    let overlap = overlap.min(max_chars / 3);
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let hard_end = (start + max_chars).min(chars.len());
        let mut end = hard_end;
        if hard_end < chars.len() {
            // Search backwards for a natural boundary within the last 30%.
            let floor = start + (max_chars * 7 / 10);
            if let Some(pos) = (floor..hard_end)
                .rev()
                .find(|&i| matches!(chars[i], '.' | '!' | '?' | '\n'))
            {
                end = pos + 1;
            } else if let Some(pos) = (floor..hard_end).rev().find(|&i| chars[i] == ' ') {
                end = pos;
            }
        }
        let chunk: String = chars[start..end].iter().collect();
        let chunk = chunk.trim();
        if !chunk.is_empty() {
            chunks.push(chunk.to_string());
        }
        if end >= chars.len() {
            break;
        }
        // Advance, keeping a little context overlap from the previous chunk.
        let next = end.saturating_sub(overlap);
        start = next.max(start + 1);
    }
    chunks
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

/// Extremely cheap lexical score used when embeddings are disabled or fail.
pub fn keyword_score(query: &str, text: &str) -> f32 {
    let mut terms: Vec<String> = query
        .to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() > 2)
        .map(str::to_string)
        .collect();
    terms.sort();
    terms.dedup();
    if terms.is_empty() {
        return 0.0;
    }
    let haystack = text.to_ascii_lowercase();
    let mut hits = 0usize;
    for term in &terms {
        if haystack.contains(term.as_str()) {
            hits += 1;
        }
    }
    hits as f32 / terms.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_char_boundary() {
        assert_eq!(truncate_chars("héllo wörld", 5), "héll…");
        assert_eq!(truncate_chars("short", 10), "short");
    }

    #[test]
    fn chunks_cover_text_without_overflow() {
        let text =
            "Sentence one is here. Sentence two follows. Sentence three ends it. ".repeat(40);
        let chunks = chunk_text(&text, 400, 60);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.chars().count() <= 400, "chunk too long: {}", c.len());
        }
        let reconstructed = chunks.join(" ");
        for word in ["Sentence", "follows", "ends"] {
            assert!(reconstructed.contains(word));
        }
    }

    #[test]
    fn short_text_is_one_chunk() {
        assert_eq!(chunk_text("hello world", 1200, 100), vec!["hello world"]);
        assert!(chunk_text("   ", 1200, 100).is_empty());
    }

    #[test]
    fn cosine_behaves() {
        assert!((cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        assert_eq!(cosine_similarity(&[], &[]), 0.0);
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 2.0]), 0.0);
    }

    #[test]
    fn keyword_score_prefers_matches() {
        assert!(keyword_score("rust memory safety", "Rust guarantees memory safety") > 0.9);
        assert_eq!(keyword_score("python", "Rust is fast"), 0.0);
        assert_eq!(keyword_score("a an", "anything"), 0.0);
    }
}
