//! Local rolling `tracing` subscriber setup and `feilian logs` viewer.

use std::error::Error;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use feilian_config::diagnostics::{
    RollingLogFile, clear_crash_records, client_log_path, daemon_log_path, daemon_stderr_log_path,
    format_crash_banner, read_last_crash, tail_log_lines,
};
use feilian_config::feilian_home;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const DEFAULT_TAIL_LINES: usize = 80;
const FOLLOW_POLL_MS: u64 = 250;

#[derive(Clone)]
struct SharedRollingWriter {
    inner: Arc<Mutex<RollingLogFile>>,
}

struct LockedRollingWriter {
    inner: Arc<Mutex<RollingLogFile>>,
}

impl SharedRollingWriter {
    fn open(path: PathBuf) -> std::io::Result<Self> {
        Ok(Self {
            inner: Arc::new(Mutex::new(RollingLogFile::open(path)?)),
        })
    }
}

impl<'a> MakeWriter<'a> for SharedRollingWriter {
    type Writer = LockedRollingWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LockedRollingWriter {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl Write for LockedRollingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let Ok(mut guard) = self.inner.lock() else {
            return Ok(buf.len());
        };
        guard.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let Ok(mut guard) = self.inner.lock() else {
            return Ok(());
        };
        guard.flush()
    }
}

/// Initialize local rolling-file `tracing` logs (and optional stderr output).
pub(crate) fn init_tracing(log_path: &Path, also_stderr: bool) {
    let filter = std::env::var("FEILIAN_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .unwrap_or_else(|_| {
            "feilian=info,feilian_gateway=info,feilian_im=info,feilian_core=info,feilian_provider=info".to_owned()
        });
    let env_filter = EnvFilter::try_new(filter).unwrap_or_else(|_| EnvFilter::new("info"));

    let Ok(writer) = SharedRollingWriter::open(log_path.to_path_buf()) else {
        return;
    };

    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .with_target(true);

    let stderr_layer = also_stderr.then(|| {
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)
            .with_target(false)
    });

    let _ = tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init();
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LogsArgs {
    pub lines: usize,
    pub follow: bool,
    pub show_crash: bool,
    pub clear_crash: bool,
    pub target: LogTarget,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogTarget {
    #[default]
    Daemon,
    Client,
    Stderr,
}

pub(crate) fn parse_logs_args(args: &[String]) -> Result<LogsArgs, Box<dyn Error>> {
    let mut parsed = LogsArgs {
        lines: DEFAULT_TAIL_LINES,
        ..LogsArgs::default()
    };
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--crash" => parsed.show_crash = true,
            "--clear-crash" => parsed.clear_crash = true,
            "-f" | "--follow" => parsed.follow = true,
            "--client" => parsed.target = LogTarget::Client,
            "--stderr" => parsed.target = LogTarget::Stderr,
            "-n" | "--lines" => {
                idx += 1;
                let Some(val) = args.get(idx) else {
                    return Err("missing number after --lines".into());
                };
                parsed.lines = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --lines value: {val}"))?;
            }
            arg if arg.starts_with("--lines=") => {
                let val = &arg["--lines=".len()..];
                parsed.lines = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --lines value: {val}"))?;
            }
            other => {
                return Err(format!(
                    "unknown `feilian logs` option: {other}\n\
                     usage: feilian logs [-n N|--lines N] [-f|--follow] [--crash|--clear-crash] [--client|--stderr]"
                )
                .into());
            }
        }
        idx += 1;
    }
    Ok(parsed)
}

pub(crate) async fn run_logs_cmd(args: &[String]) -> Result<(), Box<dyn Error>> {
    let opts = parse_logs_args(args)?;
    let home = feilian_home();

    if opts.clear_crash {
        clear_crash_records(&home);
        println!("cleared local crash markers under {}", home.display());
        return Ok(());
    }

    if opts.show_crash {
        match read_last_crash(&home) {
            Some(record) => println!("{}", format_crash_banner(&record)),
            None => println!("no crash records under {}", home.join("logs").display()),
        }
        return Ok(());
    }

    let path = match opts.target {
        LogTarget::Daemon => daemon_log_path(&home),
        LogTarget::Client => client_log_path(&home),
        LogTarget::Stderr => daemon_stderr_log_path(&home),
    };
    println!("log file: {}", path.display());

    if path.exists() {
        for line in tail_log_lines(&path, opts.lines)? {
            println!("{line}");
        }
    } else if !opts.follow {
        println!("(no entries yet)");
        return Ok(());
    }

    if opts.follow {
        follow_log_file(&path).await?;
    }
    Ok(())
}

async fn follow_log_file(path: &Path) -> Result<(), Box<dyn Error>> {
    let mut offset = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    loop {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() < offset {
                offset = 0;
            }
            if meta.len() > offset
                && let Ok(mut file) = std::fs::File::open(path)
                && file.seek(SeekFrom::Start(offset)).is_ok()
            {
                let mut chunk = Vec::new();
                if file.read_to_end(&mut chunk).is_ok() {
                    offset = offset.saturating_add(u64::try_from(chunk.len()).unwrap_or(0));
                    print!("{}", String::from_utf8_lossy(&chunk));
                    let _ = std::io::stdout().flush();
                }
            }
        }
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep(Duration::from_millis(FOLLOW_POLL_MS)) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_logs_subcommand_flags() {
        let args: Vec<String> = ["-n", "120", "-f", "--stderr"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        let parsed = parse_logs_args(&args).expect("parse");
        assert_eq!(parsed.lines, 120);
        assert!(parsed.follow);
        assert_eq!(parsed.target, LogTarget::Stderr);

        let crash: Vec<String> = ["--crash"].into_iter().map(ToOwned::to_owned).collect();
        assert!(parse_logs_args(&crash).expect("crash").show_crash);
    }
}
