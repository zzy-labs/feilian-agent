//! Attachment path validation and optional Gemini audio STT transcription.

use std::io::Read;
use std::path::{Path, PathBuf};

use feilian_config::{AudioSttMode, ResolvedAudioConfig, WireKind, resolve_audio_stt};
use feilian_protocol::{Attachment, AttachmentKind};
use feilian_provider::{MediaAttachment, MediaKind, gemini};

use crate::ModelConfig;

/// Canonicalize and authorize every attachment path before it reaches a model or STT.
///
/// Only regular files residing inside `<FEILIAN_HOME>/im-staging/` or the
/// session `workspace` are accepted. `<FEILIAN_HOME>/secrets.env` is always
/// refused even when `workspace` equals `FEILIAN_HOME`.
pub(crate) fn validate_attachments(
    home: Option<&Path>,
    workspace: &Path,
    raw: &[Attachment],
) -> std::result::Result<Vec<MediaAttachment>, String> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }

    let ws_root = std::fs::canonicalize(workspace).ok();
    let staging_root = home
        .map(|h| h.join("im-staging"))
        .and_then(|p| std::fs::canonicalize(p).ok());
    let secrets_file = home
        .map(|h| h.join("secrets.env"))
        .and_then(|p| std::fs::canonicalize(p).ok());

    let mut validated = Vec::with_capacity(raw.len());
    for att in raw {
        let trimmed = att.path.trim();
        if trimmed.is_empty() {
            return Err("attachment path cannot be empty".to_owned());
        }
        let canon = std::fs::canonicalize(trimmed)
            .map_err(|err| format!("attachment path `{trimmed}` is unreadable: {err}"))?;
        let meta = std::fs::metadata(&canon)
            .map_err(|err| format!("attachment `{trimmed}` metadata error: {err}"))?;
        if !meta.is_file() {
            return Err(format!("attachment `{trimmed}` is not a regular file"));
        }
        if secrets_file.as_ref().is_some_and(|s| canon == *s) || is_secrets_env_name(home, &canon) {
            return Err(format!("attachment path `{trimmed}` is forbidden"));
        }
        let allowed_staging = staging_root
            .as_ref()
            .is_some_and(|root| canon.starts_with(root));
        let allowed_workspace = ws_root.as_ref().is_some_and(|root| canon.starts_with(root));
        if !allowed_staging && !allowed_workspace {
            return Err(format!(
                "attachment path `{trimmed}` is outside allowed staging and workspace roots"
            ));
        }

        validated.push(MediaAttachment {
            kind: map_kind(att.kind),
            path: canon.display().to_string(),
            mime_type: att.mime_type.trim().to_owned(),
            file_name: att.file_name.clone(),
            size_bytes: att.size_bytes.or(Some(meta.len())),
            transcript: att.transcript.clone(),
            duration_ms: att.duration_ms,
        });
    }
    Ok(validated)
}

fn is_secrets_env_name(home: Option<&Path>, canon: &Path) -> bool {
    let Some(h) = home else {
        return false;
    };
    if let Ok(canon_home) = std::fs::canonicalize(h) {
        return canon == canon_home.join("secrets.env");
    }
    false
}

fn map_kind(kind: AttachmentKind) -> MediaKind {
    match kind {
        AttachmentKind::Image => MediaKind::Image,
        AttachmentKind::Audio => MediaKind::Audio,
        AttachmentKind::File => MediaKind::File,
        AttachmentKind::Video => MediaKind::Video,
    }
}

/// Transcribe un-transcribed audio attachments (when policy and keys permit)
/// and produce an FTS5-searchable user prompt string.
pub(crate) async fn prepare_prompt_and_attachments(
    model: &ModelConfig,
    prompt: &str,
    attachments: &mut [MediaAttachment],
) -> String {
    let mut notes = Vec::new();
    let needs_audio = attachments.iter().any(|a| {
        a.kind == MediaKind::Audio && a.transcript.as_deref().is_none_or(|t| t.trim().is_empty())
    });

    if needs_audio {
        let cfg = resolve_stt_config(model);
        for att in attachments.iter_mut() {
            if att.kind != MediaKind::Audio
                || att
                    .transcript
                    .as_deref()
                    .is_some_and(|t| !t.trim().is_empty())
            {
                continue;
            }
            if let Some(note) = handle_audio_attachment(model.wire, &cfg, att).await {
                notes.push(note);
            }
        }
    }

    let mut effective = prompt.trim().to_owned();
    for note in notes {
        if !effective.contains(&note) {
            if !effective.is_empty() {
                effective.push_str("\n\n");
            }
            effective.push_str(&note);
        }
    }

    if effective.is_empty() && !attachments.is_empty() {
        effective = attachments
            .iter()
            .map(default_attachment_label)
            .collect::<Vec<_>>()
            .join("\n");
    }
    effective
}

fn resolve_stt_config(model: &ModelConfig) -> ResolvedAudioConfig {
    let (active_key, active_base) = if model.wire == WireKind::Gemini {
        (Some(model.api_key.as_str()), Some(model.base_url.as_str()))
    } else {
        (None, None)
    };
    let home = model
        .home
        .clone()
        .unwrap_or_else(feilian_config::feilian_home);
    resolve_audio_stt(&home, active_key, active_base)
}

async fn handle_audio_attachment(
    active_wire: WireKind,
    cfg: &ResolvedAudioConfig,
    att: &mut MediaAttachment,
) -> Option<String> {
    let name = display_name(att);
    match cfg.stt_mode {
        AudioSttMode::Off => Some(format!("[Attached audio: {name} (path: {})]", att.path)),
        AudioSttMode::Native => {
            if active_wire == WireKind::Gemini {
                None
            } else {
                Some(format!("[Attached audio: {name} (path: {})]", att.path))
            }
        }
        AudioSttMode::Gemini => match cfg.stt_api_key.as_deref() {
            Some(key) => transcribe_into_attachment(cfg, key, att).await,
            None => {
                tracing::warn!(
                    env_var = %cfg.stt_api_key_env,
                    "audio stt_mode is gemini but API key is missing"
                );
                Some(format!(
                    "[Attached audio: {name} (path: {}; configure {} for transcription)]",
                    att.path, cfg.stt_api_key_env
                ))
            }
        },
        AudioSttMode::Auto => match cfg.stt_api_key.as_deref() {
            Some(key) => transcribe_into_attachment(cfg, key, att).await,
            None if active_wire == WireKind::Gemini => None,
            None => Some(format!(
                "[Attached audio: {name} (path: {}; configure {} for transcription)]",
                att.path, cfg.stt_api_key_env
            )),
        },
    }
}

async fn transcribe_into_attachment(
    cfg: &ResolvedAudioConfig,
    api_key: &str,
    att: &mut MediaAttachment,
) -> Option<String> {
    let name = display_name(att);
    let path = PathBuf::from(&att.path);
    let bytes = match read_bounded_bytes(&path, cfg.stt_max_bytes) {
        Ok(b) => b,
        Err(reason) => {
            tracing::warn!(path = %att.path, reason = %reason, "audio STT read skipped");
            return Some(format!(
                "[Attached audio: {name} (path: {}; transcription skipped: {reason})]",
                att.path
            ));
        }
    };
    let mime = if att.mime_type.trim().is_empty() {
        "audio/ogg"
    } else {
        att.mime_type.trim()
    };
    match gemini::transcribe_audio(
        &cfg.stt_base_url,
        api_key,
        &cfg.stt_model,
        mime,
        &bytes,
        &cfg.stt_prompt,
    )
    .await
    {
        Ok(transcript) => {
            att.transcript = Some(transcript.clone());
            Some(format!("[Voice transcript]: {transcript}"))
        }
        Err(err) => {
            tracing::warn!(path = %att.path, error = %err, "Gemini audio transcription failed");
            Some(format!(
                "[Attached audio: {name} (path: {}; transcription failed)]",
                att.path
            ))
        }
    }
}

fn read_bounded_bytes(path: &Path, max_bytes: usize) -> std::result::Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".to_owned());
    }
    let limit = max_bytes as u64;
    if meta.len() > limit {
        return Err(format!("file exceeds {max_bytes} byte STT limit"));
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() > max_bytes {
        return Err(format!("file exceeds {max_bytes} byte STT limit"));
    }
    if buf.is_empty() {
        return Err("file is empty".to_owned());
    }
    Ok(buf)
}

fn display_name(att: &MediaAttachment) -> &str {
    att.file_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&att.path)
}

fn default_attachment_label(att: &MediaAttachment) -> String {
    let kind = match att.kind {
        MediaKind::Image => "image",
        MediaKind::Audio => "audio",
        MediaKind::File => "file",
        MediaKind::Video => "video",
    };
    format!("[Attached {kind}: {}]", display_name(att))
}

#[cfg(test)]
mod tests {
    use super::*;
    use feilian_config::{ApprovalMode, HooksSection};
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("feilian-gw-audio-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn validates_staging_and_workspace_paths_and_blocks_secrets_and_traversal() {
        let home = temp_dir("validate");
        let staging = home.join("im-staging/c1");
        let ws = home.join("workspace");
        let outside = temp_dir("outside");
        std::fs::create_dir_all(&staging).expect("staging");
        std::fs::create_dir_all(&ws).expect("ws");
        std::fs::write(home.join("secrets.env"), "GEMINI_API_KEY=nope\n").expect("secrets");
        let staged_file = staging.join("pic.png");
        std::fs::write(&staged_file, b"png").expect("staged");
        let ws_file = ws.join("note.txt");
        std::fs::write(&ws_file, b"hi").expect("ws file");
        let outside_file = outside.join("secret.txt");
        std::fs::write(&outside_file, b"no").expect("outside");

        let ok = validate_attachments(
            Some(&home),
            &ws,
            &[
                Attachment {
                    kind: AttachmentKind::Image,
                    path: staged_file.display().to_string(),
                    mime_type: "image/png".to_owned(),
                    file_name: Some("pic.png".to_owned()),
                    size_bytes: None,
                    transcript: None,
                    duration_ms: None,
                },
                Attachment {
                    kind: AttachmentKind::File,
                    path: ws_file.display().to_string(),
                    mime_type: "text/plain".to_owned(),
                    file_name: Some("note.txt".to_owned()),
                    size_bytes: None,
                    transcript: None,
                    duration_ms: None,
                },
            ],
        )
        .expect("allowed");
        assert_eq!(ok.len(), 2);

        // Outside root rejected.
        assert!(
            validate_attachments(
                Some(&home),
                &ws,
                &[Attachment {
                    kind: AttachmentKind::File,
                    path: outside_file.display().to_string(),
                    mime_type: "text/plain".to_owned(),
                    file_name: None,
                    size_bytes: None,
                    transcript: None,
                    duration_ms: None,
                }],
            )
            .is_err()
        );

        // secrets.env rejected even when workspace == home.
        assert!(
            validate_attachments(
                Some(&home),
                &home,
                &[Attachment {
                    kind: AttachmentKind::File,
                    path: home.join("secrets.env").display().to_string(),
                    mime_type: "text/plain".to_owned(),
                    file_name: None,
                    size_bytes: None,
                    transcript: None,
                    duration_ms: None,
                }],
            )
            .is_err()
        );

        // Symlink inside staging pointing at secrets.env rejected.
        #[cfg(unix)]
        {
            let link = staging.join("evil.txt");
            std::os::unix::fs::symlink(home.join("secrets.env"), &link).expect("symlink");
            assert!(
                validate_attachments(
                    Some(&home),
                    &ws,
                    &[Attachment {
                        kind: AttachmentKind::File,
                        path: link.display().to_string(),
                        mime_type: "text/plain".to_owned(),
                        file_name: None,
                        size_bytes: None,
                        transcript: None,
                        duration_ms: None,
                    }],
                )
                .is_err()
            );
        }

        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[tokio::test]
    async fn transcribes_audio_via_gemini_and_appends_searchable_transcript() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.expect("line");
            let mut content_len = 0_usize;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).await.expect("hdr");
                let t = h.trim();
                if t.is_empty() {
                    break;
                }
                if let Some((k, v)) = t.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut buf = vec![0_u8; content_len];
            reader.read_exact(&mut buf).await.expect("body");
            let payload = json!({
                "candidates": [{ "content": { "parts": [{ "text": "deploy staging cluster" }] } }]
            })
            .to_string();
            let mut sock = reader.into_inner();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        });

        let home = temp_dir("stt");
        let audio = home.join("clip.ogg");
        std::fs::write(&audio, b"OggSclip").expect("write");
        std::fs::write(
            home.join("config.toml"),
            format!("[audio]\nstt_mode = \"auto\"\nstt_base_url = \"http://{addr}/v1beta\"\n"),
        )
        .expect("cfg");
        feilian_config::secrets::store_secret(&home, "GEMINI_API_KEY", "gem-key", false)
            .expect("secret");

        let model = ModelConfig {
            provider: "deepseek".to_owned(),
            wire: WireKind::ChatCompletions,
            base_url: "http://127.0.0.1:0".to_owned(),
            api_key: "ds-key".to_owned(),
            model: "deepseek-flash".to_owned(),
            context_window: 128_000,
            approval_mode: ApprovalMode::Auto,
            allow_rules: Vec::new(),
            deny_rules: Vec::new(),
            approval_timeout_secs: 60,
            auto_review: false,
            review_model: "deepseek-flash".to_owned(),
            compact_trigger_messages: 40,
            compact_trigger_percent: 50,
            microcompact_keep_recent: 6,
            max_steps: 10,
            search_endpoint: None,
            search_api_key: None,
            home: Some(home.clone()),
            memory_budgets: feilian_memory::MemoryBudgets::default(),
            hooks: HooksSection::default(),
            gemini: feilian_config::GeminiSection::default(),
        };
        let mut attachments = vec![MediaAttachment {
            kind: MediaKind::Audio,
            path: audio.display().to_string(),
            mime_type: "audio/ogg".to_owned(),
            file_name: Some("clip.ogg".to_owned()),
            size_bytes: Some(8),
            transcript: None,
            duration_ms: Some(1000),
        }];
        let effective = prepare_prompt_and_attachments(&model, "", &mut attachments).await;
        server.await.expect("server");

        assert_eq!(
            attachments[0].transcript.as_deref(),
            Some("deploy staging cluster")
        );
        assert!(effective.contains("[Voice transcript]: deploy staging cluster"));

        let store = feilian_store::Store::open(home.join("state.db")).expect("store");
        let sess = store
            .create_session(feilian_store::NewSession {
                title: "stt".to_owned(),
                cwd: home.display().to_string(),
                provider: None,
                model: None,
                parent_id: None,
            })
            .expect("session");
        let msg = feilian_provider::Message::User {
            content: effective,
            attachments,
        };
        store
            .append_message(
                &sess.id,
                "user",
                &serde_json::to_string(&msg).expect("json"),
            )
            .expect("append");
        let hits = store.search("staging", 10).expect("fts search");
        assert!(!hits.is_empty(), "transcript must be searchable via FTS5");

        let _ = std::fs::remove_dir_all(&home);
    }
}
