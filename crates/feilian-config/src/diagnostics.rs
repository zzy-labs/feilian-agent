//! Local rolling logs, sensitive-data redaction, and offline crash recovery markers.
//!
//! Feilian never sends telemetry or crash reports automatically. Diagnostics stay
//! under `<FEILIAN_HOME>/logs/` with restrictive permissions, and crash markers ask
//! the user before opening an upstream GitHub issue.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

pub const GITHUB_ISSUES_URL: &str = "https://github.com/zzy-labs/feilian-agent/issues/new";
pub const DEFAULT_MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;
pub const DEFAULT_MAX_LOG_FILES: usize = 5;
const MAX_CRASH_MESSAGE_CHARS: usize = 480;
const MAX_TAIL_READ_BYTES: u64 = 256 * 1024;

static CLAIM_SEQ: AtomicU64 = AtomicU64::new(1);

/// Sanitized local crash metadata stored under `<FEILIAN_HOME>/logs/`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CrashRecord {
    pub timestamp_ms: u64,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub component: String,
    pub location: String,
    pub message: String,
    pub log_file: String,
}

pub fn logs_dir(home: &Path) -> PathBuf {
    home.join("logs")
}

pub fn daemon_log_path(home: &Path) -> PathBuf {
    logs_dir(home).join("daemon.log")
}

pub fn client_log_path(home: &Path) -> PathBuf {
    logs_dir(home).join("client.log")
}

pub fn daemon_stderr_log_path(home: &Path) -> PathBuf {
    logs_dir(home).join("daemon.stderr.log")
}

pub fn last_crash_path(home: &Path) -> PathBuf {
    logs_dir(home).join("last_crash.json")
}

pub fn pending_crash_path(home: &Path) -> PathBuf {
    logs_dir(home).join("pending_crash_notice.json")
}

pub fn daemon_alive_path(home: &Path) -> PathBuf {
    home.join("daemon.alive")
}

pub fn ensure_logs_dir(home: &Path) -> std::io::Result<PathBuf> {
    let dir = logs_dir(home);
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    Ok(dir)
}

pub fn open_private_append(path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let file = opts.open(path)?;
    #[cfg(unix)]
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(file)
}

fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let seq = CLAIM_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts.open(&tmp)?;
    file.write_all(bytes)?;
    file.flush()?;
    fs::rename(&tmp, path)?;
    #[cfg(unix)]
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Redact common API keys, bot tokens, bearer headers, and OS home paths before
/// writing local crash summaries or surfacing issue templates.
pub fn redact_sensitive(raw: &str) -> String {
    let mut out = raw.to_owned();
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        out = out.replace(&home, "~");
    }
    out = redact_bearer_tokens(&out);
    out = redact_prefixed_token(&out, "sk-", 10, "sk-<REDACTED>");
    out = redact_prefixed_token(&out, "cli_", 12, "cli_<REDACTED>");
    out = redact_bot_url_tokens(&out);
    redact_kv_secrets(&out)
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    while let Some(rel) = lower[idx..].find("bearer ") {
        let start = idx + rel;
        out.push_str(&input[idx..start]);
        out.push_str("Bearer <REDACTED>");
        let mut end = start + "bearer ".len();
        let bytes = input.as_bytes();
        while end < bytes.len() && !is_token_boundary(bytes[end]) {
            end += 1;
        }
        idx = end;
    }
    out.push_str(&input[idx..]);
    out
}

fn redact_prefixed_token(input: &str, prefix: &str, min_tail: usize, repl: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    while let Some(rel) = input[idx..].find(prefix) {
        let start = idx + rel;
        let tail_start = start + prefix.len();
        let bytes = input.as_bytes();
        let mut end = tail_start;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
        {
            end += 1;
        }
        if end.saturating_sub(tail_start) >= min_tail {
            out.push_str(&input[idx..start]);
            out.push_str(repl);
            idx = end;
        } else {
            out.push_str(&input[idx..tail_start]);
            idx = tail_start;
        }
    }
    out.push_str(&input[idx..]);
    out
}

fn redact_bot_url_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    while let Some(rel) = input[idx..].find("bot") {
        let start = idx + rel;
        let bytes = input.as_bytes();
        let mut pos = start + 3;
        let digits_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos.saturating_sub(digits_start) >= 5 && pos < bytes.len() && bytes[pos] == b':' {
            let mut end = pos + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
            {
                end += 1;
            }
            if end.saturating_sub(pos + 1) >= 8 {
                out.push_str(&input[idx..=pos]);
                out.push_str("<BOT_TOKEN>");
                idx = end;
                continue;
            }
        }
        out.push_str(&input[idx..start + 3]);
        idx = start + 3;
    }
    out.push_str(&input[idx..]);
    out
}

fn redact_kv_secrets(input: &str) -> String {
    let mut out = input.to_owned();
    for key in [
        "api_key=",
        "app_secret=",
        "bot_token=",
        "access_token=",
        "password=",
        "secret=",
    ] {
        let lower = out.to_ascii_lowercase();
        let mut rebuilt = String::with_capacity(out.len());
        let mut idx = 0;
        while let Some(rel) = lower[idx..].find(key) {
            let start = idx + rel;
            let val_start = start + key.len();
            let mut end = val_start;
            let bytes = out.as_bytes();
            while end < bytes.len() && !is_token_boundary(bytes[end]) {
                end += 1;
            }
            rebuilt.push_str(&out[idx..val_start]);
            rebuilt.push_str("<REDACTED>");
            idx = end;
        }
        rebuilt.push_str(&out[idx..]);
        out = rebuilt;
    }
    out
}

fn is_token_boundary(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b',' | b')' | b']' | b'}' | b'&' | b';')
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}...")
    } else {
        taken
    }
}

/// Record a crash report locally (`last_crash.json` + one-shot `pending_crash_notice.json`).
pub fn record_crash(
    home: &Path,
    component: &str,
    location: &str,
    message: &str,
) -> Option<CrashRecord> {
    let log_file = daemon_log_path(home);
    let record = CrashRecord {
        timestamp_ms: now_ms(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        component: component.to_owned(),
        location: redact_sensitive(location),
        message: truncate_chars(&redact_sensitive(message), MAX_CRASH_MESSAGE_CHARS),
        log_file: redact_sensitive(&log_file.display().to_string()),
    };
    let json = serde_json::to_vec_pretty(&record).ok()?;
    let _ = write_private_file(&last_crash_path(home), &json);
    let _ = write_private_file(&pending_crash_path(home), &json);
    Some(record)
}

pub fn read_last_crash(home: &Path) -> Option<CrashRecord> {
    let raw = fs::read_to_string(last_crash_path(home)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn peek_pending_crash(home: &Path) -> Option<CrashRecord> {
    let raw = fs::read_to_string(pending_crash_path(home)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Atomically consume the one-shot crash notice so only the next top-level turn
/// prompts the user about opening a GitHub issue.
pub fn take_pending_crash_notice(home: &Path) -> Option<CrashRecord> {
    let src = pending_crash_path(home);
    let seq = CLAIM_SEQ.fetch_add(1, Ordering::Relaxed);
    let claimed = logs_dir(home).join(format!(
        "pending_crash_notice.claimed.{}.{seq}",
        std::process::id()
    ));
    if fs::rename(&src, &claimed).is_err() {
        return None;
    }
    let parsed = fs::read_to_string(&claimed)
        .ok()
        .and_then(|raw| serde_json::from_str::<CrashRecord>(&raw).ok());
    let _ = fs::remove_file(&claimed);
    parsed
}

pub fn clear_crash_records(home: &Path) {
    let _ = fs::remove_file(last_crash_path(home));
    let _ = fs::remove_file(pending_crash_path(home));
}

pub fn mark_daemon_alive(home: &Path) {
    let payload = format!("{}\n{}\n", std::process::id(), now_ms());
    let _ = write_private_file(&daemon_alive_path(home), payload.as_bytes());
}

pub fn clear_daemon_alive(home: &Path) {
    let _ = fs::remove_file(daemon_alive_path(home));
}

/// Detect an abrupt daemon death (`daemon.alive` left behind with no live daemon
/// listening) and emit a fallback crash marker unless a specific panic marker already exists.
pub fn record_unclean_daemon_exit_if_needed(home: &Path) -> Option<CrashRecord> {
    let alive = daemon_alive_path(home);
    if !alive.exists() {
        return None;
    }
    let prev = peek_pending_crash(home);
    let _ = fs::remove_file(&alive);
    if prev.is_some() {
        return prev;
    }
    record_crash(
        home,
        "daemon",
        "daemon.alive",
        "previous daemon process exited unexpectedly without a clean shutdown",
    )
}

/// Build the one-shot `<system-reminder>` injected before the next user message
/// after a crash. Never triggers automatic telemetry upload.
pub fn crash_issue_system_reminder(record: &CrashRecord) -> String {
    let crash_file = Path::new(&record.log_file)
        .with_file_name("last_crash.json")
        .display()
        .to_string();
    format!(
        "<system-reminder>\n\
         The previous Feilian process (`{}` v{} on {}/{}) terminated unexpectedly ({}: {}).\n\
         No telemetry or crash data was uploaded automatically. Detailed local logs are at `{}` (crash summary in `{}` / `feilian logs --crash`).\n\
         Alongside or before answering the user's message below, briefly inform the user about this crash and the local log path, and ask whether they would like to report it as a GitHub issue at {} (offer to prepare an anonymized summary or submit via `gh issue create` only if they explicitly say yes; reply in the same language as the user).\n\
         </system-reminder>",
        record.component,
        record.version,
        record.os,
        record.arch,
        record.location,
        record.message,
        record.log_file,
        crash_file,
        GITHUB_ISSUES_URL,
    )
}

pub fn format_crash_banner(record: &CrashRecord) -> String {
    format!(
        "Previous crash recorded:\n\
         - component: {} (v{}, {}/{})\n\
         - location:  {}\n\
         - message:   {}\n\
         - logs:      {}\n\
         No data was sent automatically. Report if helpful: {}",
        record.component,
        record.version,
        record.os,
        record.arch,
        record.location,
        record.message,
        record.log_file,
        GITHUB_ISSUES_URL,
    )
}

/// Install a process-wide panic hook that writes a redacted local crash record
/// and prints local log + GitHub issue instructions while preserving any prior hook.
pub fn install_panic_hook(home: PathBuf, component: &'static str) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|loc| format!("{}:{}", loc.file(), loc.line()))
            .unwrap_or_else(|| "unknown".to_owned());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("panic");
        if let Some(record) = record_crash(&home, component, &location, payload) {
            eprintln!("\n[feilian] unexpected crash recorded locally (no data uploaded):");
            eprintln!("[feilian] log file: {}", record.log_file);
            eprintln!("[feilian] report issue: {GITHUB_ISSUES_URL}");
        }
        previous(info);
    }));
}

/// Size-bounded rolling log writer keeping `daemon.log` as the newest file and
/// `daemon.1.log` .. `daemon.<N>.log` as older backups with `0600` permissions.
pub struct RollingLogFile {
    path: PathBuf,
    file: File,
    bytes_written: u64,
    max_bytes: u64,
    max_files: usize,
}

impl RollingLogFile {
    pub fn open(path: PathBuf) -> std::io::Result<Self> {
        Self::open_with_limits(path, DEFAULT_MAX_LOG_BYTES, DEFAULT_MAX_LOG_FILES)
    }

    pub fn open_with_limits(
        path: PathBuf,
        max_bytes: u64,
        max_files: usize,
    ) -> std::io::Result<Self> {
        let file = open_private_append(&path)?;
        let bytes_written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path,
            file,
            bytes_written,
            max_bytes: max_bytes.max(1),
            max_files: max_files.max(1),
        })
    }

    fn rotate(&mut self) -> std::io::Result<()> {
        let _ = self.file.flush();
        for idx in (1..self.max_files).rev() {
            let src = rotated_path(&self.path, idx);
            if src.exists() {
                let dst = rotated_path(&self.path, idx + 1);
                let _ = fs::rename(src, dst);
            }
        }
        let first_backup = rotated_path(&self.path, 1);
        if self.path.exists() {
            let _ = fs::rename(&self.path, first_backup);
        }
        self.file = open_private_append(&self.path)?;
        self.bytes_written = 0;
        Ok(())
    }
}

impl Write for RollingLogFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let incoming = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        if self.bytes_written > 0 && self.bytes_written.saturating_add(incoming) > self.max_bytes {
            self.rotate()?;
        }
        let n = self.file.write(buf)?;
        self.bytes_written = self
            .bytes_written
            .saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn rotated_path(base: &Path, idx: usize) -> PathBuf {
    let name = base
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("daemon.log");
    let rotated = if let Some((stem, ext)) = name.rsplit_once('.') {
        format!("{stem}.{idx}.{ext}")
    } else {
        format!("{name}.{idx}")
    };
    base.with_file_name(rotated)
}

/// Read up to `max_lines` trailing lines from a local log file safely.
pub fn tail_log_lines(path: &Path, max_lines: usize) -> std::io::Result<Vec<String>> {
    if max_lines == 0 {
        return Ok(Vec::new());
    }
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let offset = len.saturating_sub(MAX_TAIL_READ_BYTES);
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.lines().collect();
    if offset > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let keep = lines.len().saturating_sub(max_lines);
    Ok(lines[keep..].iter().map(|s| (*s).to_owned()).collect())
}

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let seq = CLAIM_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("feilian-diag-{tag}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn redacts_api_keys_bot_tokens_bearer_and_kv_secrets() {
        let raw = "POST https://api.telegram.org/bot12345678:AAH_MOCK_SECRET_TOKEN_XYZ/sendMessage \
                   Authorization: Bearer super-secret-jwt api_key=sk-proj-1234567890abcdef";
        let clean = redact_sensitive(raw);
        assert!(!clean.contains("AAH_MOCK_SECRET_TOKEN_XYZ"), "{clean}");
        assert!(!clean.contains("super-secret-jwt"), "{clean}");
        assert!(!clean.contains("1234567890abcdef"), "{clean}");
        assert!(clean.contains("bot12345678:<BOT_TOKEN>"));
        assert!(clean.contains("Bearer <REDACTED>"));
    }

    #[test]
    fn rolls_log_files_with_private_permissions() {
        let home = temp_home("roll");
        let log_path = daemon_log_path(&home);
        let mut writer = RollingLogFile::open_with_limits(log_path.clone(), 30, 3).expect("open");
        for i in 0..5 {
            writeln!(writer, "event line number {i:02} padded").expect("write");
        }
        writer.flush().expect("flush");
        assert!(log_path.is_file());
        assert!(rotated_path(&log_path, 1).is_file());
        assert!(rotated_path(&log_path, 2).is_file());
        #[cfg(unix)]
        {
            let mode = fs::metadata(&log_path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn consumes_pending_crash_notice_exactly_once_and_keeps_last_crash() {
        let home = temp_home("crash");
        let rec = record_crash(
            &home,
            "daemon",
            "src/main.rs:42",
            "boom with bot9876543:ABCDE_SECRET_12345",
        )
        .expect("record");
        assert!(!rec.message.contains("ABCDE_SECRET_12345"));
        assert!(peek_pending_crash(&home).is_some());

        let first = take_pending_crash_notice(&home);
        assert!(first.is_some());
        assert!(take_pending_crash_notice(&home).is_none());
        assert!(read_last_crash(&home).is_some());

        let reminder = crash_issue_system_reminder(&rec);
        assert!(reminder.contains(GITHUB_ISSUES_URL));
        assert!(reminder.contains("<system-reminder>"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn tails_last_lines_without_loading_whole_file() {
        let home = temp_home("tail");
        let path = daemon_log_path(&home);
        let mut f = open_private_append(&path).expect("open");
        for i in 1..=10 {
            writeln!(f, "line-{i}").expect("write");
        }
        let lines = tail_log_lines(&path, 3).expect("tail");
        assert_eq!(lines, vec!["line-8", "line-9", "line-10"]);
        let _ = fs::remove_dir_all(&home);
    }
}
