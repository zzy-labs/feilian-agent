//! Markdown-aware chunking and fence-safe preview formatting.
//!
//! Splits long replies within platform byte/character limits while closing and
//! reopening fenced code blocks, avoiding breaks inside inline code or links,
//! and shielding untrusted command previews against backtick breakout.

/// Render untrusted text (such as shell commands) inside a breakout-proof Markdown code block.
pub fn fenced_block(body: &str, lang: &str) -> String {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let longest_run = longest_backtick_run(&normalized);
    let fence = "`".repeat(longest_run.saturating_add(1).max(3));
    if lang.is_empty() {
        format!("{fence}\n{normalized}\n{fence}")
    } else {
        format!("{fence}{lang}\n{normalized}\n{fence}")
    }
}

fn longest_backtick_run(text: &str) -> usize {
    let mut best = 0;
    let mut cur = 0;
    for ch in text.chars() {
        if ch == '`' {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

/// Split `content` into chunks of at most `max_bytes` UTF-8 bytes without cutting UTF-8 chars
/// or leaving unclosed code fences. Adds ` (i/N)` suffix when multi-chunk.
pub fn chunk_markdown(content: &str, max_bytes: usize) -> Vec<String> {
    if content.is_empty() {
        return vec![String::new()];
    }
    let cap = max_bytes.max(64);
    if content.len() <= cap {
        return vec![content.to_owned()];
    }

    const INDICATOR_RESERVE: usize = 12;
    const FENCE_CLOSE: &str = "\n```";
    let mut chunks = Vec::new();
    let mut remaining = content;
    let mut carry_lang: Option<String> = None;

    while !remaining.is_empty() {
        let prefix = carry_lang
            .as_ref()
            .map(|lang| format!("```{lang}\n"))
            .unwrap_or_default();
        let headroom = cap
            .saturating_sub(INDICATOR_RESERVE)
            .saturating_sub(prefix.len())
            .saturating_sub(FENCE_CLOSE.len())
            .max(cap / 2);

        if prefix.len() + remaining.len() <= cap.saturating_sub(INDICATOR_RESERVE) {
            let mut final_chunk = format!("{prefix}{remaining}");
            if let Some(lang) = carry_lang.as_deref()
                && fence_state_after(remaining, Some(lang)).is_some()
            {
                final_chunk.push_str(FENCE_CLOSE);
            }
            chunks.push(final_chunk);
            break;
        }

        let mut split_at = choose_split_point(remaining, headroom);
        if split_at == 0 {
            split_at = floor_char_boundary(remaining, headroom.max(1));
        }
        let body = &remaining[..split_at];
        let initial_fence = carry_lang.as_deref();
        let open_after = fence_state_after(body, initial_fence);
        let full = format!("{prefix}{body}");
        chunks.push(if open_after.is_some() {
            format!("{full}{FENCE_CLOSE}")
        } else {
            full
        });
        carry_lang = open_after;
        remaining = remaining[split_at..].trim_start_matches(['\n', ' ']);
    }

    let total = chunks.len();
    if total > 1 {
        for (idx, chunk) in chunks.iter_mut().enumerate() {
            chunk.push_str(&format!(" ({}/{total})", idx + 1));
        }
    }
    chunks
}

fn choose_split_point(text: &str, max_bytes: usize) -> usize {
    let limit = floor_char_boundary(text, max_bytes);
    let region = &text[..limit];
    let mut split_at = region
        .rfind('\n')
        .filter(|&pos| pos >= limit / 2)
        .or_else(|| region.rfind(' ').filter(|&pos| pos >= limit / 2))
        .unwrap_or(limit);

    // Pull split backward out of unmatched inline backtick spans or open markdown links.
    loop {
        let candidate = &text[..split_at];
        let mut moved = false;
        let inline_bt = count_unescaped_single_backticks(candidate);
        if inline_bt % 2 == 1
            && let Some(last_bt) = candidate.rfind('`')
            && let Some(safe) = safe_retreat(candidate, last_bt, limit / 4)
        {
            split_at = safe;
            moved = true;
        }
        if let Some(link_start) = unclosed_link_bracket(&text[..split_at])
            && let Some(safe) = safe_retreat(&text[..split_at], link_start, limit / 4)
        {
            split_at = safe;
            moved = true;
        }
        if !moved {
            break;
        }
    }
    floor_char_boundary(text, split_at)
}

fn safe_retreat(candidate: &str, before: usize, min_pos: usize) -> Option<usize> {
    let prefix = &candidate[..before];
    let pos = prefix
        .rfind('\n')
        .into_iter()
        .chain(prefix.rfind(' '))
        .max()?;
    (pos > min_pos).then_some(pos)
}

fn floor_char_boundary(text: &str, idx: usize) -> usize {
    let mut end = idx.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn count_unescaped_single_backticks(text: &str) -> usize {
    let mut count = 0;
    let mut escaped = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            continue;
        }
        for ch in line.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == '`' {
                count += 1;
            }
        }
    }
    count
}

fn unclosed_link_bracket(text: &str) -> Option<usize> {
    let mut open_at: Option<usize> = None;
    let mut in_dest = false;
    let mut chars = text.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            continue;
        }
        if in_dest {
            if ch == ')' {
                in_dest = false;
                open_at = None;
            }
        } else if ch == '[' && open_at.is_none() {
            open_at = Some(idx);
        } else if ch == ']' {
            if open_at.is_some() && chars.peek().is_some_and(|&(_, next)| next == '(') {
                in_dest = true;
                let _ = chars.next();
            } else {
                open_at = None;
            }
        }
    }
    open_at
}

/// Track whether `text` leaves a triple-backtick code fence open and return its language tag.
pub fn fence_state_after(text: &str, initial_lang: Option<&str>) -> Option<String> {
    let mut open: Option<String> = initial_lang.map(ToOwned::to_owned);
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if open.is_none() {
                open = Some(rest.trim().to_owned());
            } else if rest.trim().is_empty() {
                open = None;
            }
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_block_defends_against_backtick_breakout() {
        let cmd = "echo ```danger```";
        let rendered = fenced_block(cmd, "bash");
        assert!(rendered.starts_with("````bash\n"));
        assert!(rendered.ends_with("\n````"));
    }

    #[test]
    fn chunk_markdown_closes_and_reopens_fences_preserving_language() {
        let mut msg = String::from("```rust\n");
        for i in 0..20 {
            msg.push_str(&format!("let line_{i} = \"value_{i}\";\n"));
        }
        msg.push_str("```\n");

        let chunks = chunk_markdown(&msg, 140);
        assert!(chunks.len() > 1);
        assert!(chunks[0].contains("\n``` (1/"));
        assert!(chunks[1].starts_with("```rust\n"));
        assert!(chunks.last().expect("last").contains("```"));
    }
}
