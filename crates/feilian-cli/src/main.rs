//! `feilian` entry point.
//!
//! `serve` runs the daemon, `run` is a thin client that starts one turn and
//! prints its stream, and `sessions` lists what the daemon knows about. The TUI
//! will be another client on the same socket; nothing here needs to change.

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use feilian_gateway::{Gateway, ModelConfig};
use feilian_protocol::{PROTOCOL_VERSION, Request, Response, ServerEvent};
use feilian_store::Store;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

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
        Some("run") => match args.get(2) {
            Some(prompt) => runtime.block_on(run(prompt)),
            None => {
                eprintln!("usage: feilian run <prompt>");
                return ExitCode::from(2);
            }
        },
        Some("sessions") => runtime.block_on(sessions()),
        Some(other) => {
            eprintln!("unknown command: {other}");
            eprintln!("usage: feilian [serve|run <prompt>|sessions]");
            return ExitCode::from(2);
        }
        None => {
            println!(
                "feilian {} (protocol v{})",
                env!("CARGO_PKG_VERSION"),
                PROTOCOL_VERSION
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
    let model = ModelConfig::from_env()?;
    let socket = home.join("feilian.sock");

    println!("feilian daemon listening on {}", socket.display());
    println!("model: {} at {}", model.model, model.base_url);

    Arc::new(Gateway::new(store, model, std::env::current_dir()?))
        .serve(&socket)
        .await?;
    Ok(())
}

/// One headless turn against the daemon.
async fn run(prompt: &str) -> Result<(), Box<dyn Error>> {
    let mut client = Client::connect().await?;
    client.initialize().await?;

    let session = client
        .create_session(
            prompt.chars().take(60).collect(),
            &std::env::current_dir()?.display().to_string(),
        )
        .await?;

    client.turn(&session, prompt).await?;
    Ok(())
}

async fn sessions() -> Result<(), Box<dyn Error>> {
    let mut client = Client::connect().await?;
    client.initialize().await?;

    let response = client.request(&Request::SessionList).await?;
    match response {
        Response::Sessions { sessions } => {
            if sessions.is_empty() {
                println!("no sessions yet");
            }
            for session in sessions {
                println!("{}  {}", session.id, session.title);
            }
        }
        other => return Err(format!("unexpected response: {other:?}").into()),
    }
    Ok(())
}

/// Minimal line-oriented client over the daemon socket.
struct Client {
    stream: BufReader<UnixStream>,
}

impl Client {
    async fn connect() -> Result<Self, Box<dyn Error>> {
        let socket = feilian_home().join("feilian.sock");
        let stream = UnixStream::connect(&socket).await.map_err(|error| {
            format!(
                "cannot reach the daemon at {}: {error}\nstart it with `feilian serve`",
                socket.display()
            )
        })?;
        Ok(Self {
            stream: BufReader::new(stream),
        })
    }

    async fn send(&mut self, request: &Request) -> Result<(), Box<dyn Error>> {
        let mut line = serde_json::to_string(request)?;
        line.push('\n');
        self.stream.get_mut().write_all(line.as_bytes()).await?;
        self.stream.get_mut().flush().await?;
        Ok(())
    }

    async fn read_line(&mut self) -> Result<String, Box<dyn Error>> {
        let mut line = String::new();
        if self.stream.read_line(&mut line).await? == 0 {
            return Err("daemon closed the connection".into());
        }
        Ok(line)
    }

    /// Send a request and read the single response that answers it.
    async fn request(&mut self, request: &Request) -> Result<Response, Box<dyn Error>> {
        self.send(request).await?;
        let line = self.read_line().await?;
        Ok(serde_json::from_str(line.trim())?)
    }

    async fn initialize(&mut self) -> Result<(), Box<dyn Error>> {
        let response = self
            .request(&Request::Initialize {
                client: format!("feilian-cli/{}", env!("CARGO_PKG_VERSION")),
                protocol_version: PROTOCOL_VERSION,
            })
            .await?;

        match response {
            Response::Initialized { .. } => Ok(()),
            other => Err(format!("daemon refused the handshake: {other:?}").into()),
        }
    }

    async fn create_session(&mut self, title: String, cwd: &str) -> Result<String, Box<dyn Error>> {
        let response = self
            .request(&Request::SessionCreate {
                title,
                cwd: cwd.to_owned(),
            })
            .await?;

        match response {
            Response::Session { session } => Ok(session.id),
            other => Err(format!("unexpected response: {other:?}").into()),
        }
    }

    /// Start a turn and stream events until the daemon reports completion.
    async fn turn(&mut self, session_id: &str, prompt: &str) -> Result<(), Box<dyn Error>> {
        self.send(&Request::TurnStart {
            session_id: session_id.to_owned(),
            prompt: prompt.to_owned(),
        })
        .await?;

        loop {
            let line = self.read_line().await?;
            let value: serde_json::Value = serde_json::from_str(line.trim())?;

            if value.get("event").is_some() {
                let event: ServerEvent = serde_json::from_value(value)?;
                match event {
                    ServerEvent::TextDelta { text } => {
                        print!("{text}");
                        std::io::Write::flush(&mut std::io::stdout())?;
                    }
                    ServerEvent::ToolStarted { name } => eprintln!("\n[tool] {name}"),
                    ServerEvent::ToolFinished { name, is_error } => {
                        eprintln!("[tool] {name} {}", if is_error { "failed" } else { "ok" });
                    }
                    ServerEvent::TurnFailed { message } => eprintln!("\n[turn failed] {message}"),
                    ServerEvent::TurnStarted { .. }
                    | ServerEvent::TurnCompleted { .. }
                    | ServerEvent::Unknown => {}
                }
                continue;
            }

            let response: Response = serde_json::from_value(value)?;
            match response {
                Response::TurnCompleted { outcome } => {
                    println!();
                    eprintln!(
                        "[{} step(s) · {} tool call(s)]",
                        outcome.steps, outcome.tools_run
                    );
                    return Ok(());
                }
                Response::Error { message } => return Err(message.into()),
                other => return Err(format!("unexpected response: {other:?}").into()),
            }
        }
    }
}

fn feilian_home() -> PathBuf {
    if let Ok(home) = std::env::var("FEILIAN_HOME") {
        return PathBuf::from(home);
    }
    let base = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    PathBuf::from(base).join(".feilian")
}
