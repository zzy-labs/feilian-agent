//! Feishu Card JSON 2.0 & CardKit v1 platform budget guards.
//!
//! Avoids known Feishu platform errors:
//! - ErrCode 230099: rejects Schema 1.0 `wide_screen_mode`; enforces `width_mode: "fill"`.
//! - ErrCode 11310: limits Markdown pipe tables to 5 per card by rewriting extras.
//! - ErrCode 200860: keeps serialized payloads under ~28 KB soft budget (30 KB hard cap).
//! - Element ID rule: `^[a-zA-Z][a-zA-Z0-9_]{0,19}$`.

use serde_json::{Map, Value, json};

use crate::chunking::chunk_markdown;
use crate::feishu::emoticons::normalize_feishu_markdown_emoticons;

pub const MAX_CARD_BYTES: usize = 28 * 1024;
pub const MAX_CARD_TABLES: usize = 5;

/// Validate Card 2.0 `element_id` format (`^[a-zA-Z][a-zA-Z0-9_]{0,19}$`).
pub fn is_valid_element_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && id.len() <= 20
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Normalize Markdown for Feishu Card 2.0: trim fence padding and downgrade 6th+ tables.
pub fn prepare_card_markdown(input: &str) -> String {
    if input.is_empty() {
        return " ".to_owned();
    }
    let normalized = normalize_fence_headers(input);
    let bounded = degrade_excess_tables(&normalized, MAX_CARD_TABLES);
    let with_emoticons = normalize_feishu_markdown_emoticons(&bounded);
    if with_emoticons.trim().is_empty() {
        " ".to_owned()
    } else {
        with_emoticons
    }
}

fn normalize_fence_headers(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n");
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in normalized.lines() {
        let trimmed = line.trim_start();
        if !in_fence && let Some(rest) = trimmed.strip_prefix("```") {
            in_fence = true;
            out.push(format!("```{}", rest.trim()));
        } else if in_fence && trimmed.starts_with("```") && trimmed[3..].trim().is_empty() {
            in_fence = false;
            out.push("```".to_owned());
        } else {
            out.push(line.to_owned());
        }
    }
    out.join("\n")
}

/// Convert the 6th and subsequent Markdown tables into aligned `text` fenced code blocks
/// so Feishu Card 2.0 never rejects the card with ErrCode 11310.
pub fn degrade_excess_tables(markdown: &str, max_tables: usize) -> String {
    if !markdown.contains('|') {
        return markdown.to_owned();
    }
    let lines: Vec<&str> = markdown.lines().collect();
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut tables = 0;
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            out.push(line.to_owned());
            i += 1;
            continue;
        }
        if !in_fence && is_table_header(&lines, i) {
            let start = i;
            let mut end = i + 2;
            while end < lines.len() && lines[end].contains('|') && !lines[end].trim().is_empty() {
                end += 1;
            }
            tables += 1;
            if tables <= max_tables {
                out.extend(lines[start..end].iter().map(|s| (*s).to_owned()));
            } else {
                out.extend(format_table_as_code_block(&lines[start..end]));
            }
            i = end;
            continue;
        }
        out.push(line.to_owned());
        i += 1;
    }

    out.join("\n")
}

fn is_table_header(lines: &[&str], idx: usize) -> bool {
    let Some(&header) = lines.get(idx) else {
        return false;
    };
    let Some(&sep) = lines.get(idx + 1) else {
        return false;
    };
    header.contains('|') && is_table_separator(sep)
}

fn is_table_separator(line: &str) -> bool {
    let trimmed = line.trim().trim_matches('|');
    if trimmed.is_empty() {
        return false;
    }
    trimmed.split('|').all(|cell| {
        let c = cell.trim().trim_start_matches(':').trim_end_matches(':');
        c.len() >= 3 && c.chars().all(|ch| ch == '-')
    })
}

fn format_table_as_code_block(table_lines: &[&str]) -> Vec<String> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for (idx, line) in table_lines.iter().enumerate() {
        if idx == 1 && is_table_separator(line) {
            continue;
        }
        let inner = line.trim().trim_matches('|');
        rows.push(inner.split('|').map(|c| c.trim().to_owned()).collect());
    }
    if rows.is_empty() {
        return vec!["```text".to_owned(), "```".to_owned()];
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1);
    let mut widths = vec![3_usize; cols];
    for row in &rows {
        for (c, cell) in row.iter().enumerate() {
            widths[c] = widths[c].max(cell.chars().count());
        }
    }
    let mut out = vec!["```text".to_owned()];
    for (r_idx, row) in rows.iter().enumerate() {
        let formatted_cells: Vec<String> = (0..cols)
            .map(|c| {
                let cell = row.get(c).map(String::as_str).unwrap_or("");
                let pad = widths[c].saturating_sub(cell.chars().count());
                format!("{cell}{}", " ".repeat(pad))
            })
            .collect();
        out.push(formatted_cells.join(" | ").trim_end().to_owned());
        if r_idx == 0 && rows.len() > 1 {
            let sep: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
            out.push(sep.join("-+-"));
        }
    }
    out.push("```".to_owned());
    out
}

/// Enforce Schema 2.0 invariants on a constructed card JSON value.
pub fn sanitize_card_schema2(mut card: Value) -> Value {
    if let Some(root) = card.as_object_mut() {
        root.insert("schema".to_owned(), json!("2.0"));
        let config = root
            .entry("config")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(cfg_obj) = config.as_object_mut() {
            cfg_obj.remove("wide_screen_mode");
            cfg_obj
                .entry("width_mode".to_owned())
                .or_insert_with(|| json!("fill"));
        }
    }
    card
}

/// Split long card body markdown within byte/table budgets before card rollover.
pub fn split_markdown_for_cards(content: &str, max_bytes: usize) -> Vec<String> {
    let prepared = prepare_card_markdown(content);
    // Leave comfortable headroom for headers/panels/JSON wrappers (~4 KB).
    let body_cap = max_bytes.saturating_sub(4 * 1024).max(2048);
    chunk_markdown(&prepared, body_cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixth_table_degrades_to_code_block() {
        let one_table = "| A | B |\n| --- | --- |\n| 1 | 2 |\n\n";
        let md = one_table.repeat(6);
        let degraded = degrade_excess_tables(&md, MAX_CARD_TABLES);
        assert!(degraded.contains("```text"));
        assert!(degraded.contains("1 | 2"));
    }

    #[test]
    fn sanitize_strips_wide_screen_mode_and_sets_fill() {
        let card = json!({
            "config": { "wide_screen_mode": true },
            "body": { "elements": [] }
        });
        let clean = sanitize_card_schema2(card);
        assert_eq!(clean["schema"], "2.0");
        assert!(clean["config"].get("wide_screen_mode").is_none());
        assert_eq!(clean["config"]["width_mode"], "fill");
    }

    #[test]
    fn element_id_matches_feishu_constraints() {
        assert!(is_valid_element_id("md_body"));
        assert!(is_valid_element_id("apr_btn_0"));
        assert!(!is_valid_element_id("1_invalid"));
        assert!(!is_valid_element_id("too_long_element_id_123"));
    }
}
