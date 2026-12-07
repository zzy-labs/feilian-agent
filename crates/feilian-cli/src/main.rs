//! `feilian` entry point.
//!
//! `serve` runs the daemon; `tui`, `run`, and `sessions` are thin clients on the
//! same socket. Everything but `serve` goes through `feilian-client`, so there is
//! one client implementation for all front ends.

use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;

use feilian_client::Client;
use feilian_protocol::{ServerEvent, TurnSummary};
use feilian_store::Store;
use tokio::sync::mpsc;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("failed to start the async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    let result = match args.get(1).map(String::as_str) {
        Some("serve") => runtime.block_on(serve()),
        Some("tui") => runtime.block_on(async {
            ensure_daemon().await?;
            feilian_tui::run().await?;
            Ok::<(), Box<dyn Error>>(())
        }),
        Some("run") => match args.get(2) {
            Some(prompt) => runtime.block_on(run_once(prompt)),
            None => {
                eprintln!("usage: feilian run <prompt>");
                return ExitCode::from(2);
            }
        },
        Some("sessions") => runtime.block_on(list_sessions()),
        Some("prompt") => {
            let variant = match args.get(2).map(String::as_str) {
                Some("anthropic") => feilian_prompts::Variant::Anthropic,
                _ => feilian_prompts::Variant::Default,
            };
            dump_prompt(variant);
            Ok(())
        }
        Some(other) => {
            eprintln!("unknown command: {other}");
            eprintln!("usage: feilian [serve|tui|run <prompt>|sessions|prompt [anthropic]]");
            return ExitCode::from(2);
        }
        None => {
            println!(
                "feilian {} (protocol v{})",
                env!("CARGO_PKG_VERSION"),
                feilian_protocol::PROTOCOL_VERSION
            );
            return ExitCode::SUCCESS;
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// True when the running daemon started before this executable was built.
fn daemon_is_stale() -> bool {
    let home = feilian_home();
    // No record at all means the daemon predates this mechanism, which only a
    // stale daemon can be: every reachable daemon writes these files at startup.
    let Ok(started) = std::fs::read_to_string(home.join("daemon.started")) else {
        return true;
    };
    let Ok(started) = started.trim().parse::<u128>() else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Ok(modified) = std::fs::metadata(exe).and_then(|meta| meta.modified()) else {
        return false;
    };
    let built = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    built > started
}

/// Ask the old daemon to stop. The pid file is only trusted when the process it
/// names still looks like our daemon.
fn stop_stale_daemon() {
    let home = feilian_home();
    let Ok(pid) = std::fs::read_to_string(home.join("daemon.pid")) else {
        return;
    };
    let Ok(pid) = pid.trim().parse::<u32>() else {
        return;
    };

    #[allow(clippy::disallowed_methods)]
    let looks_right = std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).contains("feilian"))
        .unwrap_or(false);
    if !looks_right {
        return;
    }

    #[allow(clippy::disallowed_methods)]
    let _ = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();

    // Give it a moment to release the socket before the replacement binds.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let _ = std::fs::remove_file(home.join("feilian.sock"));
}

async fn daemon_reachable(socket: &std::path::Path) -> bool {
    tokio::net::UnixStream::connect(socket).await.is_ok()
}

async fn serve() -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    std::fs::create_dir_all(&home)?;
    load_local_secrets(&home);

    let store = Arc::new(Store::open(home.join("state.db"))?);

    // Index the skills directory once at startup so turn assembly stays cheap.
    let skills_dir = home.join("skills");
    match feilian_skills::sync(&store, &skills_dir) {
        Ok(0) => {}
        Ok(count) => println!("indexed {count} skill(s) from {}", skills_dir.display()),
        Err(error) => eprintln!("failed to index skills: {error}"),
    }
    let model = feilian_gateway::ModelConfig::from_env()?;
    let socket = home.join("feilian.sock");

    // Recorded so a client can tell whether this daemon predates its own binary.
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let _ = std::fs::write(home.join("daemon.started"), started.to_string());
    let _ = std::fs::write(home.join("daemon.pid"), std::process::id().to_string());

    println!("feilian daemon listening on {}", socket.display());
    println!("model: {} at {}", model.model, model.base_url);

    Arc::new(feilian_gateway::Gateway::new(
        store,
        model,
        std::env::current_dir()?,
    ))
    .serve(&socket)
    .await?;
    Ok(())
}

async fn run_once(prompt: &str) -> Result<(), Box<dyn Error>> {
    ensure_daemon().await?;
    let mut client = Client::connect_default().await?;
    let session = client
        .create_session(
            prompt.chars().take(60).collect(),
            std::env::current_dir()?.display().to_string(),
            // `run` is headless: it cannot answer an approval prompt.
            false,
        )
        .await?;

    let (events, mut rx) = mpsc::unbounded_channel::<ServerEvent>();
    let printing = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            match event {
                ServerEvent::TextDelta { text } => {
                    print!("{text}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }
                ServerEvent::ToolStarted { name } => eprintln!("\n[tool] {name}"),
                ServerEvent::ToolFinished { name, is_error } => {
                    eprintln!("[tool] {name} {}", if is_error { "failed" } else { "ok" });
                }
                _ => {}
            }
        }
    });

    let summary: TurnSummary = client.run_turn(&session.id, prompt, events).await?;
    let _ = printing.await;

    println!();
    eprintln!(
        "[{} step(s) · {} tool call(s)]",
        summary.steps, summary.tools_run
    );
    Ok(())
}

async fn list_sessions() -> Result<(), Box<dyn Error>> {
    ensure_daemon().await?;
    let mut client = Client::connect_default().await?;
    let sessions = client.list_sessions().await?;

    if sessions.is_empty() {
        println!("no sessions yet");
    }
    for session in sessions {
        println!("{}  {}", session.id, session.title);
    }
    Ok(())
}

/// Print exactly what the model would receive, section by section.
fn dump_prompt(variant: feilian_prompts::Variant) {
    let context = feilian_prompts::PromptContext {
        os: std::env::consts::OS.to_owned(),
        shell: std::env::var("SHELL")
            .ok()
            .and_then(|shell| {
                std::path::Path::new(&shell)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "sh".to_owned()),
        workspace: std::env::current_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        model: std::env::var("FEILIAN_MODEL").unwrap_or_else(|_| "unknown".to_owned()),
    };

    match feilian_prompts::system(&context, variant) {
        Ok(rendered) => print!("{}", feilian_prompts::dump(&rendered)),
        Err(error) => eprintln!("failed to render the prompt: {error}"),
    }
}

/// Start the daemon if its socket is not there yet.
///
/// The architecture promises this: a client should not require the user to know
/// that a daemon exists, let alone to start one in another terminal.
async fn ensure_daemon() -> Result<(), Box<dyn Error>> {
    let socket = feilian_home().join("feilian.sock");

    // Reachability, not existence: a daemon killed without cleaning up leaves the
    // socket file behind, and connecting to it fails with "Connection refused".
    if daemon_reachable(&socket).await && !daemon_is_stale() {
        return Ok(());
    }
    if daemon_reachable(&socket).await {
        // A long-lived daemon outlives a rebuild, so a rebuilt client would keep
        // talking to the old code and wonder why its fixes do nothing.
        eprintln!("daemon is older than this binary; restarting it");
        stop_stale_daemon();
    }
    // A stale socket would also make the new daemon's bind fail on some systems;
    // `serve` removes it too, but doing it here keeps the failure local.
    let _ = std::fs::remove_file(&socket);

    // Spawning our own daemon is not a tool execution: it must not be sandboxed,
    // and it inherits this process's environment (which is where the API key is).
    #[allow(clippy::disallowed_methods)]
    let child = std::process::Command::new(std::env::current_exe()?)
        .arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();

    match child {
        Ok(_) => eprintln!("starting the daemon…"),
        Err(error) => {
            return Err(format!(
                "cannot reach the daemon at {} and failed to start one: {error}",
                socket.display()
            )
            .into());
        }
    }

    // Wait until the daemon actually accepts a connection, rather than guessing a
    // sleep duration or trusting that the path exists.
    for _ in 0..100 {
        if daemon_reachable(&socket).await {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err(format!(
        "the daemon did not come up on {}; run `feilian serve` to see why",
        socket.display()
    )
    .into())
}

/// Load `secrets.env` from the Feilian home if the provider key is not already in
/// the environment. Saves the user from exporting it in every terminal.
fn load_local_secrets(home: &std::path::Path) {
    if std::env::var_os("DEEPSEEK_API_KEY").is_some()
        || std::env::var_os("OPENROUTER_API_KEY").is_some()
    {
        return;
    }
    let Ok(content) = std::fs::read_to_string(home.join("secrets.env")) else {
        return;
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if std::env::var_os(key).is_some() {
            continue;
        }
        // Safety: called once at startup, before any threads read the environment.
        unsafe { std::env::set_var(key, value.trim()) };
    }
    eprintln!(
        "loaded credentials from {}",
        home.join("secrets.env").display()
    );
}

fn feilian_home() -> std::path::PathBuf {
    if let Ok(home) = std::env::var("FEILIAN_HOME") {
        return std::path::PathBuf::from(home);
    }
    let base = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    std::path::PathBuf::from(base).join(".feilian")
}
