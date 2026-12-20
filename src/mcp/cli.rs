//! `task mcp` subcommands.

use std::io::{self, Write};
use std::process::{Command, Stdio};

use super::store::Store;
use crate::cli::McpCommand;

pub const DEFAULT_PORT: u16 = 4289;

/// Port from a `TASK_MCP_PORT` value; unset or unparsable falls back to the default.
pub fn port_from(v: Option<&str>) -> u16 {
    v.and_then(|p| p.parse::<u16>().ok()).unwrap_or(DEFAULT_PORT)
}

/// The local MCP listener port, honoring `TASK_MCP_PORT`.
pub fn listener_port() -> u16 {
    port_from(std::env::var("TASK_MCP_PORT").ok().as_deref())
}

const FUNNEL_URL: &str = "https://omarchy.tail431c5d.ts.net:8443";

pub fn run(command: McpCommand) -> Result<(), String> {
    let store = Store::open(&Store::default_path()?);
    match command {
        McpCommand::SetPassphrase { passphrase } => {
            let pw = match passphrase {
                Some(p) => p,
                None => prompt_passphrase()?,
            };
            store.set_passphrase(&pw)?;
            println!("Passphrase set.");
            Ok(())
        }
        McpCommand::Status => {
            print!("{}", status_report(&store, crate::config::read_config_value("mcp-public-url"), now()));
            Ok(())
        }
        McpCommand::Revoke => {
            let n = store.revoke_all()?;
            println!("Revoked {} token(s); all registered clients removed. Passphrase kept.", n);
            Ok(())
        }
        McpCommand::Setup => {
            print!("{}", setup_text(crate::config::read_config_value("mcp-public-url").as_deref(), listener_port()));
            Ok(())
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `Ok(url)` when the public URL is usable (https), otherwise the reason it is not.
pub fn check_public_url(url: Option<&str>) -> Result<String, String> {
    match url.map(str::trim) {
        None | Some("") => Err("not set".to_string()),
        Some(u) if u.starts_with("https://") => {
            let rest = &u["https://".len()..];
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
            let host = authority.rsplit('@').next().unwrap_or("");
            let host = match host.rfind(':') {
                Some(i) if !host.ends_with(']') => &host[..i],
                _ => host,
            };
            if host.is_empty() {
                return Err("has no host".to_string());
            }
            Ok(u.trim_end_matches('/').to_string())
        }
        Some(_) => Err("must start with https://".to_string()),
    }
}

fn status_report(store: &Store, url: Option<String>, now: i64) -> String {
    let has_pw = store.has_passphrase();
    let (clients, tokens) = store.counts_at(now);
    let url_check = check_public_url(url.as_deref());
    let mut out = String::new();
    out.push_str(&format!("passphrase: {}\n", if has_pw { "set" } else { "not set" }));
    out.push_str(&format!(
        "mcp-public-url: {}\n",
        match (&url, &url_check) {
            (None, _) => "not set".to_string(),
            (Some(u), Ok(_)) => u.clone(),
            (Some(u), Err(e)) => format!("{} ({})", u, e),
        }
    ));
    out.push_str(&format!("clients: {}\n", clients));
    out.push_str(&format!("live access tokens: {}\n", tokens));
    let port = listener_port();
    if has_pw && url_check.is_ok() {
        out.push_str(&format!("listener: would start on 127.0.0.1:{} with `task serve`\n", port));
    } else {
        out.push_str("listener: would not start (needs a passphrase and an https mcp-public-url)\n");
    }
    out
}

fn setup_text(configured_url: Option<&str>, port: u16) -> String {
    let (url, note) = match check_public_url(configured_url) {
        Ok(u) => (u, String::new()),
        Err(why) => (
            FUNNEL_URL.to_string(),
            format!("(mcp-public-url is {}; using the suggested Funnel URL)\n\n", why),
        ),
    };
    format!("{}{}", note, setup_body(&url, port))
}

fn setup_body(url: &str, port: u16) -> String {
    format!(
        "Expose the MCP endpoint with Tailscale Funnel (run these yourself):\n\n  \
         task config set mcp-public-url {url}\n  \
         tailscale funnel --bg --https=8443 http://127.0.0.1:{port}\n\n\
         Then add this connector URL in Claude:\n\n  {url}/mcp\n\n\
         Reminder: Funnel must be enabled for this node in your tailnet policy file\n\
         (the \"funnel\" node attribute), or the command above will be refused.\n\
         Also set a passphrase with `task mcp set-passphrase`; `task serve` starts the\n\
         listener only when both the passphrase and mcp-public-url are set.\n",
        url = url,
        port = port
    )
}

fn read_line_trimmed() -> Result<String, String> {
    let mut input = String::new();
    io::stdin().read_line(&mut input).map_err(|e| format!("Failed to read passphrase: {}", e))?;
    Ok(input.trim_end_matches(['\n', '\r']).to_string())
}

fn set_echo(on: bool) {
    let _ = Command::new("stty")
        .arg(if on { "echo" } else { "-echo" })
        .stdin(Stdio::inherit())
        .stderr(Stdio::null())
        .status();
}

fn prompt_passphrase() -> Result<String, String> {
    set_echo(false);
    let result = (|| {
        print!("Passphrase: ");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let first = read_line_trimmed()?;
        println!();
        print!("Repeat passphrase: ");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let second = read_line_trimmed()?;
        println!();
        if first != second {
            return Err("Passphrases do not match.".to_string());
        }
        Ok(first)
    })();
    set_echo(true);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_url_must_be_https() {
        assert_eq!(check_public_url(Some("https://a.ts.net:8443/")).unwrap(), "https://a.ts.net:8443");
        assert!(check_public_url(Some("http://a")).is_err());
        assert!(check_public_url(None).is_err());
        assert!(check_public_url(Some("  ")).is_err());
    }

    #[test]
    fn public_url_must_have_a_host() {
        for bad in ["https://", "https:///x", "https://:8443", "https://?q=1"] {
            assert!(check_public_url(Some(bad)).is_err(), "{} should be rejected", bad);
        }
    }

    #[test]
    fn status_reports_unset_passphrase_and_listener_state() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("a.json"));
        let out = status_report(&s, None, 0);
        assert!(out.contains("passphrase: not set"));
        assert!(out.contains("would not start"));
        s.set_passphrase("correct horse battery").unwrap();
        let out = status_report(&s, Some("https://x.ts.net:8443".into()), 0);
        assert!(out.contains("passphrase: set"));
        assert!(out.contains("would start"));
        let out = status_report(&s, Some("http://x".into()), 0);
        assert!(out.contains("must start with https://"));
        assert!(out.contains("would not start"));
    }

    #[test]
    fn setup_prints_commands_and_connector_url() {
        let t = setup_text(None, DEFAULT_PORT);
        assert!(t.contains("tailscale funnel --bg --https=8443 http://127.0.0.1:4289"));
        assert!(t.contains("https://omarchy.tail431c5d.ts.net:8443/mcp"));
        assert!(t.contains("tailnet policy"));
    }

    #[test]
    fn setup_uses_configured_url_for_connector() {
        let t = setup_text(Some("https://other.example.net/"), DEFAULT_PORT);
        assert!(t.contains("  https://other.example.net/mcp\n"));
        assert!(!t.contains("omarchy.tail431c5d.ts.net/mcp"));
        let t = setup_text(Some("http://insecure"), DEFAULT_PORT);
        assert!(t.contains("must start with https://"));
        assert!(t.contains("https://omarchy.tail431c5d.ts.net:8443/mcp"));
    }

    #[test]
    fn setup_prints_the_configured_port() {
        assert_eq!(port_from(Some("5555")), 5555);
        assert_eq!(port_from(Some("junk")), DEFAULT_PORT);
        assert_eq!(port_from(None), DEFAULT_PORT);
        let t = setup_text(None, port_from(Some("5555")));
        assert!(t.contains("http://127.0.0.1:5555"));
        assert!(!t.contains("4289"));
    }
}
