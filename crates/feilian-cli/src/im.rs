//! CLI helpers for IM gateway adapters, pairing, and Feishu setup.

use std::error::Error;
use std::path::Path;

use feilian_config::{feilian_home, load_file_config, resolve_feishu, resolve_telegram, secrets};
use feilian_im::adapter::PlatformId;
use feilian_im::pairing::PairingStore;

pub async fn run_im_cmd(args: &[String]) -> Result<(), Box<dyn Error>> {
    match args.first().map(String::as_str) {
        Some("serve") => {
            crate::ensure_daemon().await?;
            let home = feilian_home();
            let socket = home.join("feilian.sock");
            let cwd = std::env::current_dir()?;
            if !feilian_im::any_enabled(&home) {
                return Err(
                    "no IM platform is enabled in config.toml; run `feilian im setup <feishu|telegram>` first"
                        .into(),
                );
            }
            let (tx, rx) = tokio::sync::watch::channel(false);
            let runner =
                tokio::spawn(async move { feilian_im::run(&home, &socket, cwd, rx).await });
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    let _ = tx.send(true);
                }
                res = runner => {
                    res??;
                    return Ok(());
                }
            }
            Ok(())
        }
        Some("status") => show_status(),
        Some("pairing") => show_pairing(args.get(1).map(String::as_str).unwrap_or("feishu")),
        Some("approve") => {
            let (Some(platform_raw), Some(code)) = (args.get(1), args.get(2)) else {
                return Err("usage: feilian im approve <platform> <code_or_open_id>".into());
            };
            approve_sender(platform_raw, code)
        }
        Some("setup") => match args.get(1).map(String::as_str) {
            Some("feishu") | None => setup_feishu(&args[args.len().min(2)..]),
            Some("telegram") | Some("tg") => setup_telegram(&args[args.len().min(2)..]),
            Some(other) => {
                Err(format!("unknown setup platform: {other} (supported: feishu, telegram)").into())
            }
        },
        _ => {
            println!(
                "usage: feilian im <serve|status|pairing [platform]|approve <platform> <code>|setup <feishu|telegram>>"
            );
            Ok(())
        }
    }
}

pub fn print_doctor_im(home: &Path) {
    let lark_cli = lark_cli_in_path();
    println!(
        "lark-cli:     {}",
        if lark_cli {
            "detected in PATH (available for Feishu console/office workflows)"
        } else {
            "not found in PATH (optional; runtime uses built-in Rust WS)"
        }
    );
    match resolve_feishu(home) {
        Ok(Some(cfg)) => {
            println!(
                "im.feishu:    enabled (app_id={}, endpoint={})",
                cfg.app_id, cfg.base_url
            );
        }
        Ok(None) => println!("im.feishu:    disabled"),
        Err(err) => println!("im.feishu:    misconfigured ({err})"),
    }
    match resolve_telegram(home) {
        Ok(Some(cfg)) => {
            println!(
                "im.telegram:  enabled (api_base={}, reaction={}, typing={})",
                cfg.api_base, cfg.processing_reaction, cfg.typing_indicator
            );
        }
        Ok(None) => println!("im.telegram:  disabled"),
        Err(err) => println!("im.telegram:  misconfigured ({err})"),
    }
}

pub fn lark_cli_in_path() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join("lark-cli").is_file())
}

fn show_status() -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    let pairing = PairingStore::for_home(&home);
    let feishu_state = pairing.platform_state("feishu")?;
    let tg_state = pairing.platform_state("telegram")?;

    println!("home:         {}", home.display());
    println!(
        "lark-cli:     {}",
        if lark_cli_in_path() {
            "found in PATH"
        } else {
            "not installed (optional)"
        }
    );
    match resolve_feishu(&home) {
        Ok(Some(cfg)) => {
            println!("feishu:       enabled");
            println!("app_id:       {}", cfg.app_id);
            println!("endpoint:     {}", cfg.base_url);
            println!("language:     {}", cfg.language);
            println!("cards:        interactive={}", cfg.interactive_cards);
            println!(
                "approval:     {:?} ({}s timeout)",
                cfg.approval_mode, cfg.approval_timeout_secs
            );
            println!(
                "allowlist:    static_users={} allow_all={} paired_users={} pending_codes={}",
                cfg.allowed_users.len(),
                cfg.allow_all_users,
                feishu_state.approved.len(),
                feishu_state.pending.len()
            );
        }
        Ok(None) => {
            println!("feishu:       disabled");
            println!(
                "paired_users: {}  pending_codes: {}",
                feishu_state.approved.len(),
                feishu_state.pending.len()
            );
        }
        Err(err) => println!("feishu:       misconfigured ({err})"),
    }
    match resolve_telegram(&home) {
        Ok(Some(cfg)) => {
            println!("telegram:     enabled");
            println!("api_base:     {}", cfg.api_base);
            println!(
                "ux:           reaction={} ({}) typing={}",
                cfg.processing_reaction, cfg.reaction_on_receive, cfg.typing_indicator
            );
            println!(
                "keyboards:    interactive={} language={}",
                cfg.interactive_keyboards, cfg.language
            );
            println!(
                "approval:     {:?} ({}s timeout)",
                cfg.approval_mode, cfg.approval_timeout_secs
            );
            println!(
                "allowlist:    static_users={} allow_all={} paired_users={} pending_codes={}",
                cfg.allowed_users.len(),
                cfg.allow_all_users,
                tg_state.approved.len(),
                tg_state.pending.len()
            );
        }
        Ok(None) => {
            println!("telegram:     disabled");
            println!(
                "tg_paired:    {}  pending_codes: {}",
                tg_state.approved.len(),
                tg_state.pending.len()
            );
        }
        Err(err) => println!("telegram:     misconfigured ({err})"),
    }
    Ok(())
}

fn show_pairing(platform_raw: &str) -> Result<(), Box<dyn Error>> {
    let platform = PlatformId::parse(platform_raw)
        .ok_or_else(|| format!("unknown IM platform: {platform_raw}"))?;
    let home = feilian_home();
    let state = PairingStore::for_home(&home).platform_state(platform.as_str())?;

    println!("platform: {}", platform.as_str());
    println!(
        "allowlist file: {}",
        home.join("im_allowlist.toml").display()
    );
    println!("\napproved ({}):", state.approved.len());
    for entry in state.approved {
        println!("  - {} ({})", entry.user_id, entry.user_name);
    }
    println!("\npending ({}):", state.pending.len());
    for item in state.pending {
        println!(
            "  - code={}  sender={}  name={}",
            item.code, item.user_id, item.user_name
        );
    }
    Ok(())
}

fn approve_sender(platform_raw: &str, token: &str) -> Result<(), Box<dyn Error>> {
    let platform = PlatformId::parse(platform_raw)
        .ok_or_else(|| format!("unknown IM platform: {platform_raw}"))?;
    let home = feilian_home();
    let store = PairingStore::for_home(&home);

    let is_direct_user_id = match platform {
        PlatformId::Feishu => token.starts_with("ou_") || token.starts_with("on_"),
        PlatformId::Telegram => token.starts_with('@') || token.chars().all(|c| c.is_ascii_digit()),
    };
    if is_direct_user_id {
        let sender = store.approve_user(platform.as_str(), token, &[token.to_owned()], token)?;
        println!(
            "✅ Approved sender {} on {}",
            sender.user_id,
            platform.as_str()
        );
        return Ok(());
    }

    let sender = store.approve_code(platform.as_str(), token)?;
    println!(
        "✅ Approved {} ({}) on {}",
        sender.user_id,
        sender.user_name,
        platform.as_str()
    );
    Ok(())
}

fn setup_feishu(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut app_id: Option<String> = None;
    let mut domain: Option<String> = None;
    let mut lang: Option<String> = None;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--app-id" if idx + 1 < args.len() => {
                app_id = Some(args[idx + 1].clone());
                idx += 2;
            }
            "--domain" if idx + 1 < args.len() => {
                domain = Some(args[idx + 1].clone());
                idx += 2;
            }
            "--lang" | "--language" if idx + 1 < args.len() => {
                lang = Some(args[idx + 1].clone());
                idx += 2;
            }
            other => {
                return Err(format!(
                    "unknown flag `{other}`; usage: feilian im setup feishu [--app-id <id>] [--domain feishu|lark] [--lang en|zh]"
                )
                .into());
            }
        }
    }

    let home = feilian_home();
    std::fs::create_dir_all(&home)?;
    let mut cfg = load_file_config(&home)?;
    cfg.im.feishu.enabled = true;
    if let Some(id) = app_id {
        cfg.im.feishu.app_id = Some(id);
    }
    if let Some(d) = domain {
        cfg.im.feishu.domain = Some(d);
    }
    if let Some(l) = lang {
        cfg.im.feishu.language = Some(l);
    }
    let encoded = toml::to_string_pretty(&cfg)?;
    std::fs::write(home.join("config.toml"), encoded)?;

    let secret_ready = secrets::resolve_secret(&home, "FEILIAN_FEISHU_APP_SECRET", true).is_some();
    println!(
        "✅ Updated [im.feishu] in {}",
        home.join("config.toml").display()
    );
    if !secret_ready {
        println!("Next steps:");
        println!("  1. Save bot App Secret:");
        println!("     feilian config set-secret FEILIAN_FEISHU_APP_SECRET <APP_SECRET>");
    } else {
        println!("  1. FEILIAN_FEISHU_APP_SECRET is already stored.");
    }
    if cfg.im.feishu.app_id.is_none() {
        println!("  2. Set app_id in config.toml under [im.feishu] (e.g. `app_id = \"cli_xxx\"`).");
    }
    println!("  3. In Feishu / Lark Developer Console -> Events & Callbacks:");
    println!("     - Choose Long Connection (WebSocket)");
    println!("     - Subscribe to event: im.message.receive_v1");
    println!("     - Enable callback:    card.action.trigger");
    if lark_cli_in_path() {
        println!("  4. Detected `lark-cli`! Useful commands:");
        println!("     - lark-cli whoami");
        println!("     - lark-cli event list --domain im");
    }
    Ok(())
}

fn setup_telegram(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut token_env: Option<String> = None;
    let mut reaction: Option<String> = None;
    let mut lang: Option<String> = None;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--token-env" if idx + 1 < args.len() => {
                token_env = Some(args[idx + 1].clone());
                idx += 2;
            }
            "--reaction" if idx + 1 < args.len() => {
                reaction = Some(args[idx + 1].clone());
                idx += 2;
            }
            "--lang" | "--language" if idx + 1 < args.len() => {
                lang = Some(args[idx + 1].clone());
                idx += 2;
            }
            other => {
                return Err(format!(
                    "unknown flag `{other}`; usage: feilian im setup telegram [--token-env <ENV>] [--reaction 👀] [--lang en|zh]"
                )
                .into());
            }
        }
    }

    let home = feilian_home();
    std::fs::create_dir_all(&home)?;
    let mut cfg = load_file_config(&home)?;
    cfg.im.telegram.enabled = true;
    if let Some(env_name) = token_env.as_deref() {
        cfg.im.telegram.bot_token_env = Some(env_name.to_owned());
    }
    if let Some(emoji) = reaction {
        cfg.im.telegram.processing_reaction = Some(emoji);
    }
    if let Some(l) = lang {
        cfg.im.telegram.language = Some(l);
    }
    let secret_env = cfg
        .im
        .telegram
        .bot_token_env
        .clone()
        .unwrap_or_else(|| "FEILIAN_TG_BOT_TOKEN".to_owned());
    std::fs::write(home.join("config.toml"), toml::to_string_pretty(&cfg)?)?;

    let secret_ready = secrets::resolve_secret(&home, &secret_env, true).is_some();
    println!(
        "✅ Updated [im.telegram] in {}",
        home.join("config.toml").display()
    );
    if !secret_ready {
        println!("Next steps:");
        println!("  1. Create a bot with @BotFather in Telegram (/newbot)");
        println!("  2. Save your Bot Token:");
        println!("     feilian config set-secret {secret_env} <BOT_TOKEN>");
    } else {
        println!("  1. {secret_env} is already stored.");
    }
    println!("  3. Start daemon (`feilian serve`) and send a DM to receive a pairing code.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use feilian_im::pairing::PairingIssue;

    #[test]
    fn setup_and_approve_write_config_and_allowlist() {
        let dir = std::env::temp_dir().join(format!("feilian-cli-im-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        // Verify setup writes valid TOML and PairingStore approves codes cleanly.
        let mut cfg = feilian_config::FileConfig::default();
        cfg.im.feishu.enabled = true;
        cfg.im.feishu.app_id = Some("cli_unit_1".to_owned());
        cfg.im.feishu.domain = Some("feishu".to_owned());
        std::fs::write(
            dir.join("config.toml"),
            toml::to_string_pretty(&cfg).expect("toml"),
        )
        .expect("write");
        secrets::store_secret(&dir, "FEILIAN_FEISHU_APP_SECRET", "sec_unit", false)
            .expect("secret");

        let resolved = resolve_feishu(&dir).expect("resolve").expect("enabled");
        assert_eq!(resolved.app_id, "cli_unit_1");

        let pairing = PairingStore::for_home(&dir);
        let code = match pairing
            .request_pairing("feishu", "ou_cli_user", &["ou_cli_user".to_owned()], "CLI")
            .expect("pair")
        {
            PairingIssue::Issued(c) => c,
            other => panic!("unexpected {other:?}"),
        };
        let approved = pairing.approve_code("feishu", &code).expect("approve");
        assert_eq!(approved.user_id, "ou_cli_user");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
