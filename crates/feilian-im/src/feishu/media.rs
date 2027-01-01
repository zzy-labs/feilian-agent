//! Safe resource identifier checks, MIME sniffing, and atomic `0600` staging for Feishu media.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use feilian_protocol::AttachmentKind;

use crate::error::{ImError, Result};

/// Hard cap matching Feishu/Telegram media limits and inline model budgets.
pub const MAX_FEISHU_MEDIA_BYTES: usize = 20 * 1024 * 1024;

static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

/// A pending inbound Feishu resource download extracted from message JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeishuMediaItem {
    Image {
        image_key: String,
    },
    Audio {
        file_key: String,
        duration_ms: Option<u64>,
    },
    File {
        file_key: String,
        file_name: Option<String>,
    },
    Media {
        file_key: String,
        file_name: Option<String>,
        duration_ms: Option<u64>,
    },
}

impl FeishuMediaItem {
    /// Feishu `/resources/{key}?type=...` accepts only `image` or `file`.
    pub fn resource_type(&self) -> &'static str {
        match self {
            Self::Image { .. } => "image",
            Self::Audio { .. } | Self::File { .. } | Self::Media { .. } => "file",
        }
    }

    pub fn file_key(&self) -> &str {
        match self {
            Self::Image { image_key } => image_key,
            Self::Audio { file_key, .. }
            | Self::File { file_key, .. }
            | Self::Media { file_key, .. } => file_key,
        }
    }

    pub fn attachment_kind(&self) -> AttachmentKind {
        match self {
            Self::Image { .. } => AttachmentKind::Image,
            Self::Audio { .. } => AttachmentKind::Audio,
            Self::File { .. } => AttachmentKind::File,
            Self::Media { .. } => AttachmentKind::Video,
        }
    }

    pub fn file_name(&self) -> Option<&str> {
        match self {
            Self::File { file_name, .. } | Self::Media { file_name, .. } => file_name.as_deref(),
            Self::Image { .. } | Self::Audio { .. } => None,
        }
    }

    pub fn duration_ms(&self) -> Option<u64> {
        match self {
            Self::Audio { duration_ms, .. } | Self::Media { duration_ms, .. } => *duration_ms,
            Self::Image { .. } | Self::File { .. } => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Image { .. } => "image",
            Self::Audio { .. } => "audio",
            Self::File { .. } => "file",
            Self::Media { .. } => "media",
        }
    }
}

/// Reject empty or path-injecting Feishu message/file identifiers before building URLs.
pub fn validate_resource_id(id: &str) -> Result<()> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.contains(['/', '\\', '?', '#'])
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_control)
    {
        return Err(ImError::Protocol(format!(
            "invalid Feishu resource identifier `{id}`"
        )));
    }
    Ok(())
}

/// Infer MIME type and extension using magic bytes first, then `Content-Type`, then filename.
pub fn sniff_mime_and_ext(
    content_type: Option<&str>,
    bytes: &[u8],
    file_name: Option<&str>,
    kind: AttachmentKind,
) -> (String, String) {
    if let Some((mime, ext)) = sniff_magic(bytes, kind) {
        return (mime.to_owned(), ext.to_owned());
    }
    if let Some(ct) = content_type
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "application/octet-stream")
        && let Some(ext) = ext_for_mime(&ct)
    {
        return (ct, ext.to_owned());
    }
    if let Some(name) = file_name
        && let Some(mime) = infer_mime_from_name(name)
    {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .filter(|e| !e.is_empty() && e.len() <= 10)
            .unwrap_or_else(|| ext_for_mime(mime).unwrap_or("bin").to_owned());
        return (mime.to_owned(), ext);
    }
    let (mime, ext) = match kind {
        AttachmentKind::Image => ("image/png", "png"),
        AttachmentKind::Audio => ("audio/ogg", "ogg"),
        AttachmentKind::Video => ("video/mp4", "mp4"),
        AttachmentKind::File => ("application/octet-stream", "bin"),
    };
    (mime.to_owned(), ext.to_owned())
}

fn sniff_magic(bytes: &[u8], kind: AttachmentKind) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(("image/png", "png"));
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some(("image/jpeg", "jpg"));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("image/gif", "gif"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("image/webp", "webp"));
    }
    if bytes.starts_with(b"OggS") {
        return Some(("audio/ogg", "ogg"));
    }
    if bytes.starts_with(b"fLaC") {
        return Some(("audio/flac", "flac"));
    }
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0)
    {
        return Some(("audio/mpeg", "mp3"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return Some(("audio/wav", "wav"));
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if kind == AttachmentKind::Audio || matches!(brand, b"M4A " | b"M4B " | b"mp4a") {
            return Some(("audio/mp4", "m4a"));
        }
        return Some(("video/mp4", "mp4"));
    }
    None
}

/// Infer MIME type from a filename extension (shared with Telegram staging).
pub fn infer_mime_from_name(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.trim().to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "ogg" | "oga" | "opus" => Some("audio/ogg"),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "flac" => Some("audio/flac"),
        "m4a" | "aac" => Some("audio/mp4"),
        "mp4" | "m4v" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "pdf" => Some("application/pdf"),
        "txt" | "md" => Some("text/plain"),
        "json" => Some("application/json"),
        "csv" => Some("text/csv"),
        _ => None,
    }
}

fn ext_for_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "audio/ogg" | "audio/opus" => Some("ogg"),
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/wav" | "audio/x-wav" => Some("wav"),
        "audio/flac" => Some("flac"),
        "audio/mp4" | "audio/m4a" | "audio/aac" => Some("m4a"),
        "video/mp4" => Some("mp4"),
        "video/webm" => Some("webm"),
        "application/pdf" => Some("pdf"),
        "text/plain" => Some("txt"),
        "application/json" => Some("json"),
        _ => None,
    }
}

/// Atomically write downloaded bytes into `<staging_root>/<safe_chat_id>/<safe_msg_id>_<idx>_<safe_name>`.
pub async fn stage_media_bytes(
    staging_root: &Path,
    chat_id: &str,
    msg_id: &str,
    idx: usize,
    file_name: Option<&str>,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf> {
    let dir = staging_root.join(sanitize_segment(chat_id, "chat"));
    tokio::fs::create_dir_all(&dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }

    let safe_msg = sanitize_segment(msg_id, "msg");
    let safe_ext = sanitize_segment(ext, "bin");
    let leaf = match file_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => sanitize_segment(raw, &format!("item.{safe_ext}")),
        None => format!("item.{safe_ext}"),
    };
    let dest = dir.join(format!("{safe_msg}_{idx}_{leaf}"));
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".tmp.{}.{seq}", std::process::id()));

    tokio::fs::write(&tmp, bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    tokio::fs::rename(&tmp, &dest).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
    }
    Ok(dest)
}

fn sanitize_segment(raw: &str, fallback: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned
        .trim_start_matches('.')
        .chars()
        .take(100)
        .collect::<String>();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_resource_ids_and_resource_types() {
        assert!(validate_resource_id("img_v3_abc-123").is_ok());
        assert!(validate_resource_id("").is_err());
        assert!(validate_resource_id("../etc/passwd").is_err());
        assert!(validate_resource_id("a/b").is_err());
        assert!(validate_resource_id("key?type=image").is_err());

        let audio = FeishuMediaItem::Audio {
            file_key: "f1".to_owned(),
            duration_ms: Some(1200),
        };
        let media = FeishuMediaItem::Media {
            file_key: "f2".to_owned(),
            file_name: Some("clip.mp4".to_owned()),
            duration_ms: None,
        };
        assert_eq!(audio.resource_type(), "file");
        assert_eq!(media.resource_type(), "file");
        assert_eq!(
            FeishuMediaItem::Image {
                image_key: "i1".to_owned()
            }
            .resource_type(),
            "image"
        );
    }

    #[test]
    fn sniffs_common_image_audio_and_video_magic_bytes() {
        assert_eq!(
            sniff_mime_and_ext(None, b"\x89PNG\r\n\x1a\nxxxx", None, AttachmentKind::File),
            ("image/png".to_owned(), "png".to_owned())
        );
        assert_eq!(
            sniff_mime_and_ext(None, b"\xff\xd8\xff\xe0", None, AttachmentKind::File),
            ("image/jpeg".to_owned(), "jpg".to_owned())
        );
        assert_eq!(
            sniff_mime_and_ext(None, b"OggS\x00\x02opus", None, AttachmentKind::Audio),
            ("audio/ogg".to_owned(), "ogg".to_owned())
        );
        assert_eq!(
            sniff_mime_and_ext(None, b"ID3\x04\x00", None, AttachmentKind::Audio),
            ("audio/mpeg".to_owned(), "mp3".to_owned())
        );
        assert_eq!(
            sniff_mime_and_ext(
                None,
                b"RIFF\x00\x00\x00\x00WAVE",
                None,
                AttachmentKind::Audio
            ),
            ("audio/wav".to_owned(), "wav".to_owned())
        );
        assert_eq!(
            sniff_mime_and_ext(
                None,
                b"\x00\x00\x00\x18ftypM4A ",
                None,
                AttachmentKind::Audio
            ),
            ("audio/mp4".to_owned(), "m4a".to_owned())
        );
    }

    #[tokio::test]
    async fn stages_media_atomically_with_private_mode() {
        let root =
            std::env::temp_dir().join(format!("feilian-feishu-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = stage_media_bytes(
            &root,
            "oc_1/..",
            "om_2",
            0,
            Some("../a.png"),
            "png",
            b"data",
        )
        .await
        .expect("stage");
        assert!(path.is_file());
        assert_eq!(std::fs::read(&path).expect("read"), b"data");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
