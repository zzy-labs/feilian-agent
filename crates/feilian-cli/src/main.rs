//! `feilian` entry point.
//!
//! M0 wires `run` (one headless turn) plus the version banner. `serve` and the
//! TUI arrive with the daemon split; keeping the shape here makes that a
//! matter of adding arms rather than restructuring.

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

use feilian_core::Agent;
use feilian_provider::ChatCompletionsClient;
use feilian_store::{NewSession, Store};
use feilian_tools::ToolRegistry;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();

    match args.get(1).map(String::as_str) {
        Some("run") => {
            let Some(prompt) = args.get(2) else {
                eprintln!("usage: feilian run <prompt>");
                return ExitCode::from(2);
            };

            let runtime = match tokio::runtime::Runtime::new() {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("failed to start the async runtime: {error}");
                    return ExitCode::FAILURE;
                }
            };

            match runtime.block_on(run_once(prompt)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            println!(
                "feilian {} (protocol v{})",
                env!("CARGO_PKG_VERSION"),
                feilian_protocol::PROTOCOL_VERSION
            );
            ExitCode::SUCCESS
        }
    }
}

/// One headless turn. Credentials come from the environment, never from the
/// repository: `FEILIAN_PROVIDER` selects a preset and the matching `*_API_KEY`
/// is read from the environment.
async fn run_once(prompt: &str) -> Result<(), Box<dyn Error>> {
    let (base_url, api_key, default_model) = provider_from_env()?;
    let model = std::env::var("FEILIAN_MODEL").unwrap_or(default_model);

    let home = feilian_home();
    std::fs::create_dir_all(&home)?;
    let store = Store::open(home.join("dev-state.db"))?;

    let session = store.create_session(NewSession {
        title: prompt.chars().take(60).collect(),
        cwd: std::env::current_dir()?.display().to_string(),
        provider: Some(base_url.clone()),
        model: Some(model.clone()),
        parent_id: None,
    })?;

    let agent = Agent::new(
        ChatCompletionsClient::new(base_url, api_key),
        ToolRegistry::with_builtins(),
        std::sync::Arc::new(store),
        std::env::current_dir()?,
        model,
    );

    let outcome = agent.run_turn(&session.id, prompt).await?;

    println!("{}", outcome.text);
    eprintln!(
        "[session {} · {} step(s) · {} tool call(s)]",
        session.id, outcome.steps, outcome.tools_run
    );
    Ok(())
}

fn provider_from_env() -> Result<(String, String, String), Box<dyn Error>> {
    let provider = std::env::var("FEILIAN_PROVIDER").unwrap_or_else(|_| "deepseek".to_owned());

    let (base_url, key_var, default_model) = match provider.as_str() {
        "openrouter" => (
            "https://openrouter.ai/api/v1",
            "OPENROUTER_API_KEY",
            "nvidia/nemotron-3-ultra-550b-a55b:free",
        ),
        "deepseek" => (
            "https://api.deepseek.com/v1",
            "DEEPSEEK_API_KEY",
            "deepseek-chat",
        ),
        other => return Err(format!("unknown FEILIAN_PROVIDER: {other}").into()),
    };

    let api_key = std::env::var(key_var)
        .map_err(|_| format!("{key_var} is not set for provider {provider}"))?;

    Ok((base_url.to_owned(), api_key, default_model.to_owned()))
}

fn feilian_home() -> PathBuf {
    if let Ok(home) = std::env::var("FEILIAN_HOME") {
        return PathBuf::from(home);
    }
    let base = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    PathBuf::from(base).join(".feilian")
}
