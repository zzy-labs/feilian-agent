//! Markdown -> Telegram HTML conversion and UTF-16-safe 4,096-unit chunking.

pub const TELEGRAM_MAX_UTF16_LEN: usize = 4096;

/// Convert CommonMark/GFM output into safe Telegram HTML (`parse_mode = "HTML"`).
pub fn markdown_to_telegram_html(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut out = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim();
            let mut body = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                body.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            let code = escape_html(&body.join("\n"));
            if !lang.is_empty()
                && lang
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            {
                out.push(format!(
                    "<pre><code class=\"language-{lang}\">{code}</code></pre>"
                ));
            } else {
                out.push(format!("<pre>{code}</pre>"));
            }
            continue;
        }

        if is_table_header(&lines, i) {
            let start = i;
            let mut end = i + 2;
            while end < lines.len() && lines[end].contains('|') && !lines[end].trim().is_empty() {
                end += 1;
            }
            let table_block = escape_html(&lines[start..end].join("\n"));
            out.push(format!("<pre>{table_block}</pre>"));
            i = end;
            continue;
        }

        if trimmed.starts_with("> ") || trimmed == ">" {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let qt = lines[i].trim_start();
                if let Some(rest) = qt.strip_prefix("> ") {
                    quote_lines.push(render_inline_html(rest));
                    i += 1;
                } else if qt == ">" {
                    quote_lines.push(String::new());
                    i += 1;
                } else {
                    break;
                }
            }
            out.push(format!(
                "<blockquote>{}</blockquote>",
                quote_lines.join("\n")
            ));
            continue;
        }

        if let Some(heading) = strip_heading(trimmed) {
            out.push(format!("<b>{}</b>", render_inline_html(heading)));
        } else {
            out.push(render_inline_html(line));
        }
        i += 1;
    }

    out.join("\n")
}

/// Strip markdown formatting to readable plain text (used when HTML entity fallback triggers).
pub fn strip_markdown_plain(input: &str) -> String {
    let mut out = Vec::new();
    for line in input.replace("\r\n", "\n").lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            continue;
        }
        let clean = strip_heading(trimmed).unwrap_or(line);
        out.push(clean.replace("**", "").replace("~~", ""));
    }
    out.join("\n")
}

/// Split raw markdown chunks so each chunk's converted HTML fits Telegram's 4,096 UTF-16 cap.
pub fn chunk_telegram_markdown(input: &str, max_utf16: usize) -> Vec<String> {
    let cap = max_utf16.clamp(256, TELEGRAM_MAX_UTF16_LEN);
    // Reserve headroom for HTML tag overhead (`<pre><code>...</code></pre>`, `&amp;`).
    let target_raw = (cap * 3 / 4).max(200);
    let mut queue: std::collections::VecDeque<String> =
        crate::chunking::chunk_markdown(input, target_raw)
            .into_iter()
            .collect();
    let mut final_chunks = Vec::new();

    while let Some(chunk) = queue.pop_front() {
        let html = markdown_to_telegram_html(&chunk);
        if utf16_len(&html) <= cap || chunk.chars().count() <= 32 {
            final_chunks.push(chunk);
        } else {
            let half = (utf16_len(&chunk) / 2).max(32);
            let sub = crate::chunking::chunk_markdown(&chunk, half);
            if sub.len() <= 1 {
                final_chunks.push(chunk);
            } else {
                for part in sub.into_iter().rev() {
                    queue.push_front(part);
                }
            }
        }
    }

    if final_chunks.is_empty() {
        vec![" ".to_owned()]
    } else {
        final_chunks
    }
}

/// Truncate plain/markdown text safely to <= `max_utf16` UTF-16 code units for live preview edits.
pub fn truncate_utf16_preview(text: &str, max_utf16: usize) -> String {
    if utf16_len(text) <= max_utf16 {
        return text.to_owned();
    }
    let budget = max_utf16.saturating_sub(4);
    let mut units = 0;
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let len = ch.len_utf16();
        if units + len > budget {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    let mut out = text[..end].to_owned();
    out.push_str("\n…");
    out
}

pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn is_table_header(lines: &[&str], idx: usize) -> bool {
    let (Some(header), Some(sep)) = (lines.get(idx), lines.get(idx + 1)) else {
        return false;
    };
    if !header.contains('|') {
        return false;
    }
    let trimmed = sep.trim().trim_matches('|');
    !trimmed.is_empty()
        && trimmed.split('|').all(|cell| {
            let c = cell.trim().trim_start_matches(':').trim_end_matches(':');
            c.len() >= 3 && c.chars().all(|ch| ch == '-')
        })
}

fn strip_heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if rest.is_empty() || rest.starts_with(' ') {
            return Some(rest.trim());
        }
    }
    None
}

fn render_inline_html(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 16);
    let mut rest = line;
    while !rest.is_empty() {
        if let Some(tick) = rest.find('`') {
            render_text_and_links(&rest[..tick], &mut out);
            let after = &rest[tick + 1..];
            if let Some(close) = after.find('`') {
                out.push_str("<code>");
                out.push_str(&escape_html(&after[..close]));
                out.push_str("</code>");
                rest = &after[close + 1..];
            } else {
                out.push_str(&escape_html(&rest[tick..]));
                break;
            }
        } else {
            render_text_and_links(rest, &mut out);
            break;
        }
    }
    out
}

fn render_text_and_links(seg: &str, out: &mut String) {
    let mut i = 0;
    while i < seg.len() {
        let tail = &seg[i..];
        if tail.starts_with('[')
            && let Some((label, url, consumed)) = parse_md_link(tail)
        {
            let href = escape_html(url).replace('"', "&quot;");
            out.push_str(&format!("<a href=\"{href}\">{}</a>", escape_html(label)));
            i += consumed;
            continue;
        }
        if tail.starts_with("**")
            && let Some((inner, consumed)) = parse_delimited(tail, "**")
        {
            out.push_str("<b>");
            render_text_and_links(inner, out);
            out.push_str("</b>");
            i += consumed;
            continue;
        }
        if tail.starts_with("~~")
            && let Some((inner, consumed)) = parse_delimited(tail, "~~")
        {
            out.push_str("<s>");
            render_text_and_links(inner, out);
            out.push_str("</s>");
            i += consumed;
            continue;
        }
        if tail.starts_with('*')
            && !tail.starts_with("**")
            && let Some((inner, consumed)) = parse_single_italic(tail, &seg[..i])
        {
            out.push_str("<i>");
            out.push_str(&escape_html(inner));
            out.push_str("</i>");
            i += consumed;
            continue;
        }
        let ch = tail.chars().next().unwrap_or(' ');
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
        i += ch.len_utf8();
    }
}

fn parse_md_link(tail: &str) -> Option<(&str, &str, usize)> {
    let close_bracket = tail.find("](")?;
    let label = &tail[1..close_bracket];
    let after_open = &tail[close_bracket + 2..];
    let close_paren = after_open.find(')')?;
    let url = &after_open[..close_paren];
    if label.is_empty()
        || (!url.starts_with("https://") && !url.starts_with("http://"))
        || url.contains(char::is_whitespace)
    {
        return None;
    }
    Some((label, url, close_bracket + 2 + close_paren + 1))
}

fn parse_delimited<'a>(tail: &'a str, marker: &str) -> Option<(&'a str, usize)> {
    let after = tail.strip_prefix(marker)?;
    let close = after.find(marker)?;
    if close == 0 {
        return None;
    }
    Some((&after[..close], marker.len() * 2 + close))
}

fn parse_single_italic<'a>(tail: &'a str, before: &str) -> Option<(&'a str, usize)> {
    let after = tail.strip_prefix('*')?;
    if after.starts_with(char::is_whitespace) || after.is_empty() {
        return None;
    }
    if before
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    let close = after.find('*')?;
    if close == 0 || after[..close].ends_with(char::is_whitespace) {
        return None;
    }
    Some((&after[..close], close + 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_markdown_to_safe_telegram_html() {
        let md = "### Status\n**Done** with `read_file` & *fast* check\n\n| A | B |\n| --- | --- |\n| x | y |\n\n[Docs](https://example.com)";
        let html = markdown_to_telegram_html(md);
        assert!(html.contains("<b>Status</b>"));
        assert!(html.contains("<b>Done</b> with <code>read_file</code> &amp; <i>fast</i> check"));
        assert!(html.contains("<pre>| A | B |"));
        assert!(html.contains("<a href=\"https://example.com\">Docs</a>"));
    }

    #[test]
    fn chunks_preserve_code_fences_within_utf16_limit() {
        let code = "println!(\"hello\");\n".repeat(40);
        let md = format!("```rust\n{code}```");
        let parts = chunk_telegram_markdown(&md, 400);
        assert!(parts.len() > 1);
        for part in &parts {
            assert!(utf16_len(&markdown_to_telegram_html(part)) <= 400);
        }
    }
}
