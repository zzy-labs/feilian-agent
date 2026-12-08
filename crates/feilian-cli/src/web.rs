//! CLI helpers for configuring and operating the embedded Web UI (`feilian web`).

use std::error::Error;
use std::path::Path;

use feilian_config::web::DEFAULT_WEB_LISTEN;
use feilian_config::{feilian_home, load_file_config, resolve_web, save_file_config};
use feilian_web::WebServerConfig;

pub async fn run_web_cmd(args: &[String]) -> Result<(), Box<dyn Error>> {
    match args.first().map(String::as_str) {
        Some("setup") => setup_web(&args[1..]),
        Some("status") => show_status(),
        Some("pingclair") => {
            let domain = flag_value(&args[1..], "--domain").unwrap_or("feilian.example.com");
            print_pingclairfile(domain)?;
            Ok(())
        }
        Some("serve") => serve_standalone().await,
        _ => {
            println!("usage: feilian web <setup|status|pingclair [--domain host]|serve>");
            Ok(())
        }
    }
}

pub fn print_doctor_web(home: &Path) {
    match resolve_web(home) {
        Ok(cfg) if cfg.enabled => {
            let auth = if cfg.insecure {
                "INSECURE local-dev bypass"
            } else if cfg.access_team_domain.is_some() && cfg.access_aud.is_some() {
                "Cloudflare Access JWT"
            } else {
                "INCOMPLETE (missing access_team_domain/access_aud)"
            };
            println!("web:          enabled ({}, auth={auth})", cfg.listen_addr);
        }
        Ok(_) => println!("web:          disabled"),
        Err(err) => println!("web:          misconfigured ({err})"),
    }
}

fn setup_web(args: &[String]) -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    setup_web_at(&home, args)
}

fn setup_web_at(home: &Path, args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut file = load_file_config(home)?;
    let listen = flag_value(args, "--listen")
        .or(file.web.listen_addr.as_deref())
        .unwrap_or(DEFAULT_WEB_LISTEN)
        .to_owned();
    let team = flag_value(args, "--team")
        .or(file.web.access_team_domain.as_deref())
        .map(str::to_owned);
    let aud = flag_value(args, "--aud")
        .or(file.web.access_aud.as_deref())
        .map(str::to_owned);
    let origin = flag_value(args, "--origin")
        .or(file.web.public_origin.as_deref())
        .map(str::to_owned);

    file.web.enabled = Some(true);
    file.web.listen_addr = Some(listen);
    file.web.access_team_domain = team;
    file.web.access_aud = aud;
    file.web.public_origin = origin;

    let preview = feilian_config::web::resolve_web_from_file(home, &file)?;
    save_file_config(home, &file)?;

    println!(
        "Saved [web] configuration to {}",
        home.join("config.toml").display()
    );
    println!("  listen_addr: {}", preview.listen_addr);
    if preview.access_team_domain.is_none() || preview.access_aud.is_none() {
        println!(
            "  note: set --team <https://your-team.cloudflareaccess.com> and --aud <TAG> before running without FEILIAN_WEB_INSECURE=1"
        );
    }
    println!("\nNext:");
    println!("  - Production behind Pingclair: `feilian web pingclair --domain chat.example.com`");
    println!("  - Local loopback dev:          `FEILIAN_WEB_INSECURE=1 feilian serve`");
    Ok(())
}

fn show_status() -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    let cfg = resolve_web(&home)?;
    println!("enabled:      {}", cfg.enabled);
    println!("listen_addr:  {}", cfg.listen_addr);
    println!(
        "access_team:  {}",
        cfg.access_team_domain.as_deref().unwrap_or("(unset)")
    );
    println!(
        "access_aud:   {}",
        if cfg.access_aud.is_some() {
            "(set)"
        } else {
            "(unset)"
        }
    );
    println!(
        "public_orig:  {}",
        cfg.public_origin.as_deref().unwrap_or("(auto from Host)")
    );
    println!("insecure_dev: {}", cfg.insecure);
    Ok(())
}

fn print_pingclairfile(domain: &str) -> Result<(), Box<dyn Error>> {
    let home = feilian_home();
    let cfg = resolve_web(&home)?;
    println!("# Pingclairfile — the only process listening on a public address");
    println!("{domain} {{");
    println!("    tls auto");
    println!("    reverse_proxy {}", cfg.listen_addr);
    println!("}}");
    Ok(())
}

async fn serve_standalone() -> Result<(), Box<dyn Error>> {
    crate::ensure_daemon().await?;
    let home = feilian_home();
    let resolved = resolve_web(&home)?;
    let cfg = WebServerConfig::from_resolved(&resolved, home.join("feilian.sock"))?;
    println!("feilian web listening on http://{}", cfg.listen_addr);
    let (tx, rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move { feilian_web::serve(cfg, rx).await });
    tokio::pin!(handle);
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            let _ = tx.send(true);
            let _ = handle.await;
        }
        res = &mut handle => {
            res??;
        }
    }
    Ok(())
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).map(String::as_str);
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{flag}=")) {
            return Some(rest);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_web_persists_loopback_config_and_rejects_public_bind() {
        let dir = std::env::temp_dir().join(format!("feilian-cli-web-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        let ok_args: Vec<String> = [
            "--listen",
            "127.0.0.1:8090",
            "--team",
            "myteam.cloudflareaccess.com",
            "--aud",
            "aud_xyz",
        ]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
        setup_web_at(&dir, &ok_args).expect("setup ok");

        let resolved = resolve_web(&dir).expect("resolve");
        assert!(resolved.enabled);
        assert_eq!(resolved.listen_addr.port(), 8090);
        assert_eq!(
            resolved.access_team_domain.as_deref(),
            Some("https://myteam.cloudflareaccess.com")
        );

        let bad_args: Vec<String> = ["--listen", "0.0.0.0:8080"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        assert!(setup_web_at(&dir, &bad_args).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
