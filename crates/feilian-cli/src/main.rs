//! `feilian` entry point.
//!
//! `serve` runs the daemon; `tui`, `run`, `sessions`, `doctor`, and `config`
//! are front-end commands. Everything that talks to sessions goes through
//! `feilian-client`.

mod im;
mod logging;
mod web;

use std::error::Error;
use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;

use feilian_client::Client;
use feilian_config::diagnostics::{
    clear_daemon_alive, daemon_log_path, daemon_stderr_log_path, install_panic_hook,
    mark_daemon_alive, open_private_append, peek_pending_crash, read_last_crash, record_crash,
    record_unclean_daemon_exit_if_needed,
};
use feilian_config::{CliOverrides, feilian_home};
use feilian_protocol::{ServerEvent, TurnSummary};
use feilian_store::Store;
use tokio::sync::mpsc;

fn main() -> ExitCode {
    // The sandbox's egress relay re-executes this binary with a hidden argument, and
    // it must run before the runtime, logging or any thread exists: its network
    // namespace is process-wide.
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(feilian_exec::RELAY_HELPER_ARG))
    {
        feilian_exec::run_relay_helper();
    }

    let args: Vec<String> = std::env::args().collect();
    let home = feilian_home();
    let subcmd = args.get(1).map(String::as_str);
    let component = match subcmd {
        Some("serve") => "daemon",
        Some("tui") | None => "tui",
        Some("im") => "im",
        _ => "cli",
    };
    install_panic_hook(home.clone(), component);
    let is_im_serve = subcmd == Some("im") && args.get(2).map(String::as_str) == Some("serve");
    if is_im_serve {
        logging::init_tracing(&daemon_log_path(&home), true);
    } else if !matches!(subcmd, Some("serve" | "logs")) {
        logging::init_tracing(&feilian_config::diagnostics::client_log_path(&home), false);
    }

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("failed to start the async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    let result = match subcmd {
        Some("serve") => {
            let res = runtime.block_on(serve());
            if let Err(ref err) = res {
                let _ = record_crash(&home, "daemon", "serve", &err.to_string());
            }
            res
        }
        Some("tui") => runtime.block_on(run_tui()),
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
        Some("doctor") => runtime.block_on(doctor()),
        Some("logs") => runtime.block_on(logging::run_logs_cmd(&args[2..])),
        Some("im") => runtime.block_on(im::run_im_cmd(&args[2..])),
        Some("web") => runtime.block_on(web::run_web_cmd(&args[2..])),
        Some("config") => config_cmd(&args[2..]),
        Some("--version" | "-V" | "version") => {
            print_version();
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h" | "help") => {
            print_usage();
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("unknown command: {other}");
            print_usage();
            return ExitCode::from(2);
        }
        None => {
            if std::io::stdout().is_terminal() {
                runtime.block_on(run_tui())
            } else {
                print_version();
                return ExitCode::SUCCESS;
            }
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

fn print_version() {
    println!(
        "feilian {} (protocol v{})",
        env!("CARGO_PKG_VERSION"),
        feilian_protocol::PROTOCOL_VERSION
    );
}

fn print_usage() {
    eprintln!(
        "usage: feilian [tui|serve|run <prompt>|sessions|im <cmd>|web <cmd>|logs|prompt [anthropic]|doctor|config|version]"
    );
}

async fn run_tui() -> Result<(), Box<dyn Error>> {
    ensure_daemon().await?;
    feilian_tui::run().await?;
    Ok(())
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

    clear_daemon_alive(&home);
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

/// Which channels and binaries this machine can actually use.
///
/// Skills that need a channel or a binary are hidden from the prompt when it is missing:
/// an index line the model cannot act on costs tokens every turn.
fn skill_env(home: &std::path::Path) -> feilian_gateway::SkillEnv {
    let mut channels = Vec::new();
    if feilian_config::resolve_feishu(home)
        .ok()
        .flatten()
        .is_some()
    {
        channels.push("feishu".to_owned());
    }
    if feilian_config::resolve_telegram(home)
        .ok()
        .flatten()
        .is_some()
    {
        channels.push("telegram".to_owned());
    }

    let mut bins = Vec::new();
    let found = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("lark-cli").is_file()));
    if found {
        bins.push("lark-cli".to_owned());
    }

    feilian_gateway::SkillEnv { channels, bins }
}

async fn serve() -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    std::fs::create_dir_all(&home)?;
    logging::init_tracing(&daemon_log_path(&home), true);
    let _ = record_unclean_daemon_exit_if_needed(&home);

    let store = Arc::new(Store::open(home.join("state.db"))?);

    // Index the skills directory once at startup so turn assembly stays cheap.
    let skills_dir = home.join("skills");
    match feilian_skills::bundled::release(&skills_dir, &|name| {
        store
            .skill_source(name)
            .ok()
            .flatten()
            .filter(|source| source == "bundled")
            .and_then(|_| store.skill_hash(name).ok().flatten())
    }) {
        Ok(report) if report.touched_anything() || !report.kept_user_edited.is_empty() => {
            println!(
                "bundled skills: {} written, {} updated, {} kept (edited locally)",
                report.written.len(),
                report.updated.len(),
                report.kept_user_edited.len()
            );
        }
        Ok(_) => {}
        Err(error) => eprintln!("warning: could not release bundled skills: {error}"),
    }
    match feilian_skills::sync(&store, &skills_dir) {
        Ok(0) => {}
        Ok(count) => println!("indexed {count} skill(s) from {}", skills_dir.display()),
        Err(error) => tracing::warn!(error = %error, "failed to index skills"),
    }
    // Mark what came from the binary and what it needs. Runs after the sync, which is
    // what creates the rows in the first place.
    for (name, channel, bin, hash) in feilian_skills::bundled::metadata() {
        if let Err(error) =
            store.set_skill_source(&name, "bundled", channel.as_deref(), bin.as_deref(), &hash)
        {
            tracing::warn!(error = %error, skill = %name, "could not record bundled skill");
        }
    }
    let model = feilian_gateway::ModelConfig::load(&home)?;
    let socket = home.join("feilian.sock");

    // Recorded so a client can tell whether this daemon predates its own binary.
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let _ = std::fs::write(home.join("daemon.started"), started.to_string());
    let _ = std::fs::write(home.join("daemon.pid"), std::process::id().to_string());
    mark_daemon_alive(&home);

    println!("feilian daemon listening on {}", socket.display());
    println!(
        "provider: {} ({:?})  model: {} at {}",
        model.provider, model.wire, model.model, model.base_url
    );

    // Where sessions work by default. Deliberately not `current_dir()`: the directory a
    // service was launched from is an accident of the launch script, and using it made
    // the same question behave differently in two clients.
    let cwd = feilian_config::default_workspace(&home);
    println!("workspace: {}", cwd.display());
    let repaired = store
        .migrate_placeholder_cwds(feilian_config::CWD_PLACEHOLDERS, &cwd.display().to_string())?;
    if repaired > 0 {
        println!("repaired {repaired} session workspace path(s)");
    }
    let im_enabled = feilian_im::any_enabled(&home);
    let web_resolved = feilian_config::resolve_web(&home)?;
    let web_cfg = if web_resolved.enabled {
        Some(feilian_web::WebServerConfig::from_resolved(
            &web_resolved,
            socket.clone(),
        )?)
    } else {
        None
    };
    let (allow, deny) = feilian_config::sandbox_egress(&home);
    let egress = feilian_gateway::Gateway::start_egress(&home, allow, deny).await?;
    let gateway = Arc::new(
        feilian_gateway::Gateway::new(store, model, cwd.clone())
            .with_egress(egress)
            // Naming a conversation is a daemon behaviour, so it is switched on
            // here rather than inside the gateway: a test harness must not fire
            // background model calls it did not ask for.
            .with_auto_title(feilian_config::auto_title(&home))
            .with_skill_env(skill_env(&home)),
    );
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let gw_task = tokio::spawn({
        let gw = Arc::clone(&gateway);
        let sock = socket.clone();
        let rx = shutdown_rx.clone();
        async move { gw.serve_with_ready(&sock, Some(ready_tx), rx).await }
    });

    if im_enabled || web_cfg.is_some() {
        let _ = ready_rx.await;
    }

    let im_task = im_enabled.then(|| {
        let home_clone = home.clone();
        let sock_clone = socket.clone();
        let rx = shutdown_rx.clone();
        tokio::spawn(async move {
            if let Err(err) = feilian_im::run(&home_clone, &sock_clone, cwd, rx).await {
                tracing::error!(error = %err, "IM gateway exited");
            }
        })
    });

    let web_task = web_cfg.map(|cfg| {
        println!("feilian web listening on http://{}", cfg.listen_addr);
        let rx = shutdown_rx.clone();
        tokio::spawn(async move {
            if let Err(err) = feilian_web::serve(cfg, rx).await {
                tracing::error!(error = %err, "web UI server exited");
            }
        })
    });

    wait_for_daemon_stop(&shutdown_tx, gw_task).await?;
    if let Some(task) = im_task {
        let _ = task.await;
    }
    if let Some(task) = web_task {
        let _ = task.await;
    }
    clear_daemon_alive(&home);
    Ok(())
}

async fn wait_for_daemon_stop(
    shutdown_tx: &tokio::sync::watch::Sender<bool>,
    gw_task: tokio::task::JoinHandle<feilian_gateway::Result<()>>,
) -> Result<(), Box<dyn Error>> {
    #[cfg(unix)]
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(not(unix))]
    let mut sigterm = std::future::pending::<()>();

    #[cfg(unix)]
    let wait_term = async {
        sigterm.recv().await;
    };
    #[cfg(not(unix))]
    let wait_term = async {
        sigterm.await;
    };

    tokio::select! {
        res = gw_task => {
            let _ = shutdown_tx.send(true);
            res??;
        }
        _ = tokio::signal::ctrl_c() => {
            let _ = shutdown_tx.send(true);
        }
        _ = wait_term => {
            let _ = shutdown_tx.send(true);
        }
    }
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
                ServerEvent::TextDelta { text, .. } => {
                    print!("{text}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }
                ServerEvent::ToolStarted { name, .. } => eprintln!("\n[tool] {name}"),
                ServerEvent::ToolFinished { name, is_error, .. } => {
                    eprintln!("[tool] {name} {}", if is_error { "failed" } else { "ok" });
                }
                _ => {}
            }
        }
    });

    let summary: TurnSummary = client.run_turn(&session.id, prompt, events).await?;
    let _ = printing.await;

    println!();
    if let (Some(in_tok), Some(out_tok)) = (summary.input_tokens, summary.output_tokens)
        && (in_tok > 0 || out_tok > 0)
    {
        eprintln!(
            "[{} step(s) · {} tool call(s) · {} in / {} out tokens]",
            summary.steps, summary.tools_run, in_tok, out_tok
        );
    } else {
        eprintln!(
            "[{} step(s) · {} tool call(s)]",
            summary.steps, summary.tools_run
        );
    }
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
    let (_provider, model) = feilian_config::resolve_display_settings(&feilian_home());
    let home = feilian_home();
    let context = feilian_prompts::PromptContext {
        persona: feilian_config::read_persona(),
        network: {
            let network = feilian_config::sandbox_network(&home);
            let (allow, deny) = feilian_config::sandbox_egress(&home);
            match (network, allow.is_empty() && deny.is_empty()) {
                (false, _) => "disabled: sandboxed commands cannot open sockets".to_owned(),
                (true, true) => "enabled".to_owned(),
                (true, false) => format!(
                    "enabled, allowing only {} and denying {}",
                    allow.join(", "),
                    deny.join(", ")
                ),
            }
        },
        approval: "auto".to_owned(),
        approval_effect:
            "commands that modify state are classified first and only ambiguous ones reach the user"
                .to_owned(),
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
        model,
    };

    match feilian_prompts::system(&context, variant) {
        Ok(rendered) => print!("{}", feilian_prompts::dump(&rendered)),
        Err(error) => eprintln!("failed to render the prompt: {error}"),
    }
}

async fn doctor() -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    let socket = home.join("feilian.sock");
    let sandbox_ok = feilian_exec::sandbox_available();
    let daemon_up = daemon_reachable(&socket).await;

    println!("feilian_home: {}", home.display());
    println!(
        "sandbox:      {}",
        if sandbox_ok {
            "available"
        } else {
            "MISSING (turns will fail closed)"
        }
    );
    println!(
        "daemon:       {} ({})",
        if daemon_up { "running" } else { "stopped" },
        socket.display()
    );

    match feilian_config::resolve(&home, &CliOverrides::default()) {
        Ok(cfg) => {
            println!("profile:      {}", cfg.profile_name);
            println!("provider:     {} ({:?})", cfg.provider, cfg.wire);
            println!("model:        {} (ctx {})", cfg.model, cfg.context_window);
            println!("approval:     {:?}", cfg.approval_mode);
        }
        Err(error) => {
            println!("config:       error ({error})");
        }
    }
    println!("logs:         {}", daemon_log_path(&home).display());
    if let Some(crash) = peek_pending_crash(&home).or_else(|| read_last_crash(&home)) {
        println!(
            "last_crash:   {} ({}: {}) — run `feilian logs --crash`",
            crash.component, crash.location, crash.message
        );
    }
    im::print_doctor_im(&home);
    web::print_doctor_web(&home);
    Ok(())
}

fn config_cmd(args: &[String]) -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    match args.first().map(String::as_str) {
        Some("show") | None => {
            let (provider, model) = feilian_config::resolve_display_settings(&home);
            println!("home:     {}", home.display());
            println!("config:   {}", home.join("config.toml").display());
            println!("provider: {provider}");
            println!("model:    {model}");
            Ok(())
        }
        Some("set-secret") => {
            let (Some(key), Some(val)) = (args.get(1), args.get(2)) else {
                return Err("usage: feilian config set-secret <ENV_KEY> <VALUE>".into());
            };
            let target = feilian_config::secrets::store_secret(&home, key, val, true)?;
            println!("saved {key} ({target:?})");
            Ok(())
        }
        Some(other) => Err(format!("unknown config subcommand: {other}").into()),
    }
}

/// Start the daemon if its socket is not there yet.
///
/// The architecture promises this: a client should not require the user to know
/// that a daemon exists, let alone to start one in another terminal.
async fn ensure_daemon() -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    let socket = home.join("feilian.sock");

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
    } else {
        let _ = record_unclean_daemon_exit_if_needed(&home);
    }
    // A stale socket would also make the new daemon's bind fail on some systems;
    // `serve` removes it too, but doing it here keeps the failure local.
    let _ = std::fs::remove_file(&socket);

    let stderr_path = daemon_stderr_log_path(&home);
    let stdout_stdio = open_private_append(&stderr_path)
        .map(std::process::Stdio::from)
        .unwrap_or_else(|_| std::process::Stdio::null());
    let stderr_stdio = open_private_append(&stderr_path)
        .map(std::process::Stdio::from)
        .unwrap_or_else(|_| std::process::Stdio::null());

    // Spawning our own daemon is not a tool execution: it must not be sandboxed,
    // and it inherits this process's environment (which is where the API key is).
    #[allow(clippy::disallowed_methods)]
    let child = std::process::Command::new(std::env::current_exe()?)
        .arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(stdout_stdio)
        .stderr(stderr_stdio)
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
        "the daemon did not come up on {}; run `feilian logs --stderr` or `feilian serve` to see why",
        socket.display()
    )
    .into())
}
