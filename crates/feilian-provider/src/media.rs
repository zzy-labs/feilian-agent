//! Bounded on-demand loading of staged multimodal attachments for wire bodies.
//!
//! Files stay on disk and `Message::User` carries metadata only; each wire
//! encoder calls [`load_inline_media`] against a per-request byte budget so
//! SQLite never stores raw base64 blobs and memory stays bounded.

use std::io::Read;

use base64::Engine as _;

use crate::types::{MediaAttachment, MediaKind};

/// Maximum total raw media bytes encoded inline per LLM request.
pub const MAX_INLINE_MEDIA_BYTES: usize = 20 * 1024 * 1024;

/// Tracks remaining raw media bytes allowed for a single wire serialization pass.
#[derive(Debug, Clone, Copy)]
pub struct MediaBudget {
    remaining: usize,
}

impl Default for MediaBudget {
    fn default() -> Self {
        Self {
            remaining: MAX_INLINE_MEDIA_BYTES,
        }
    }
}

impl MediaBudget {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            remaining: max_bytes,
        }
    }

    pub fn remaining(&self) -> usize {
        self.remaining
    }
}

/// Result of attempting to inline one staged attachment as standard base64.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineMedia {
    Bytes { mime_type: String, data_b64: String },
    Unavailable { reason: String },
}

/// Read an attachment up to the remaining byte budget and base64-encode it.
pub fn load_inline_media(attachment: &MediaAttachment, budget: &mut MediaBudget) -> InlineMedia {
    if budget.remaining == 0 {
        return InlineMedia::Unavailable {
            reason: format!(
                "inline media budget exhausted ({} MB)",
                MAX_INLINE_MEDIA_BYTES / (1024 * 1024)
            ),
        };
    }

    let meta = match std::fs::metadata(&attachment.path) {
        Ok(m) => m,
        Err(err) => {
            return InlineMedia::Unavailable {
                reason: format!("file unavailable: {err}"),
            };
        }
    };
    if !meta.is_file() {
        return InlineMedia::Unavailable {
            reason: "path is not a regular file".to_owned(),
        };
    }
    let limit = budget.remaining as u64;
    if meta.len() > limit {
        return InlineMedia::Unavailable {
            reason: format!(
                "exceeds remaining inline media budget ({} bytes remaining)",
                budget.remaining
            ),
        };
    }

    let file = match std::fs::File::open(&attachment.path) {
        Ok(f) => f,
        Err(err) => {
            return InlineMedia::Unavailable {
                reason: format!("failed to open file: {err}"),
            };
        }
    };
    let mut buf = Vec::new();
    let cap = limit.saturating_add(1);
    if let Err(err) = file.take(cap).read_to_end(&mut buf) {
        return InlineMedia::Unavailable {
            reason: format!("failed to read file: {err}"),
        };
    }
    if buf.len() > budget.remaining {
        return InlineMedia::Unavailable {
            reason: format!(
                "exceeds remaining inline media budget ({} bytes remaining)",
                budget.remaining
            ),
        };
    }
    if buf.is_empty() {
        return InlineMedia::Unavailable {
            reason: "file is empty".to_owned(),
        };
    }

    budget.remaining = budget.remaining.saturating_sub(buf.len());
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(&buf);
    InlineMedia::Bytes {
        mime_type: normalized_mime(attachment),
        data_b64,
    }
}

/// Concise text note describing an attachment that is not inlined as raw bytes.
pub fn fallback_note(attachment: &MediaAttachment, reason: Option<&str>) -> String {
    let kind_label = match attachment.kind {
        MediaKind::Image => "image",
        MediaKind::Audio => "audio",
        MediaKind::File => "file",
        MediaKind::Video => "video",
    };
    let name = attachment
        .file_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&attachment.path);
    if let Some(transcript) = attachment
        .transcript
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        return format!("[Audio transcript ({name}): {transcript}]");
    }
    match reason {
        Some(why) => format!(
            "[Attached {kind_label}: {name} ({}, path: {}; inline skipped: {why})]",
            attachment.mime_type, attachment.path
        ),
        None => format!(
            "[Attached {kind_label}: {name} ({}, path: {})]",
            attachment.mime_type, attachment.path
        ),
    }
}

/// Map MIME type or file extension to OpenAI `chat_completions` `input_audio` formats.
pub fn audio_input_format(mime_type: &str, path: &str) -> Option<&'static str> {
    let mime = mime_type.trim().to_ascii_lowercase();
    if mime.contains("wav") || mime.contains("wave") {
        return Some("wav");
    }
    if mime.contains("mpeg") || mime.contains("mp3") {
        return Some("mp3");
    }
    let lower_path = path.to_ascii_lowercase();
    if lower_path.ends_with(".wav") {
        Some("wav")
    } else if lower_path.ends_with(".mp3") {
        Some("mp3")
    } else {
        None
    }
}

fn normalized_mime(attachment: &MediaAttachment) -> String {
    let trimmed = attachment.mime_type.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    match attachment.kind {
        MediaKind::Image => "image/png".to_owned(),
        MediaKind::Audio => "audio/ogg".to_owned(),
        MediaKind::Video => "video/mp4".to_owned(),
        MediaKind::File => "application/octet-stream".to_owned(),
    }
}
