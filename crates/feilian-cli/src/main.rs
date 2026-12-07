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

async fn serve() -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    std::fs::create_dir_all(&home)?;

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

fn feilian_home() -> std::path::PathBuf {
    if let Ok(home) = std::env::var("FEILIAN_HOME") {
        return std::path::PathBuf::from(home);
    }
    let base = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    std::path::PathBuf::from(base).join(".feilian")
}
