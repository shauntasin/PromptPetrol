use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use color_eyre::eyre::{Result, eyre};
use reqwest::blocking::Client;
use serde::Deserialize;

use crate::codex_import::{CodexRateLimit, CodexRateLimits};
use crate::models::AppConfig;

const CREDENTIAL_LOOKUP_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct ClaudeOAuthUsage {
    five_hour: Option<ClaudeUsageWindow>,
    seven_day: Option<ClaudeUsageWindow>,
}

#[derive(Deserialize)]
struct ClaudeUsageWindow {
    // The OAuth usage endpoint reports `utilization` (already a percent, e.g.
    // 42.0) and `resets_at`. Other fields are ignored by serde.
    resets_at: Option<String>,
    utilization: f64,
}

#[derive(Clone, Default)]
pub(crate) struct ClaudeImportDiagnostics {
    client: Option<Client>,
    resolved_token: Option<String>,
    configured_token: Option<String>,
    token_lookup_at: Option<Instant>,
    pub(crate) last_attempt_at: Option<SystemTime>,
    pub(crate) last_success_at: Option<SystemTime>,
    pub(crate) last_duration: Option<Duration>,
    pub(crate) fetch_error: Option<String>,
    pub(crate) limits: Option<CodexRateLimits>,
}

fn build_client() -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(5))
        .build()?)
}

fn fetch_claude_usage(client: &Client, oauth_token: &str) -> Result<Option<ClaudeOAuthUsage>> {
    let response = client
        .get("https://api.anthropic.com/api/oauth/usage")
        .bearer_auth(oauth_token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", "claude-code/0.1")
        .send()?;

    if response.status() == 401 || response.status() == 403 {
        return Ok(None);
    }

    let response = response.error_for_status()?;
    if !response.status().is_success() {
        return Err(eyre!("unexpected HTTP status: {}", response.status()));
    }
    let usage: ClaudeOAuthUsage = serde_json::from_reader(response.take(1024 * 1024))?;
    validate_usage(&usage)?;
    Ok(Some(usage))
}

fn validate_usage(usage: &ClaudeOAuthUsage) -> Result<()> {
    for window in [&usage.five_hour, &usage.seven_day].into_iter().flatten() {
        let value = window.utilization;
        if !value.is_finite() || value < 0.0 {
            return Err(eyre!("API returned invalid utilization"));
        }
    }
    Ok(())
}

pub(crate) fn merge_claude_usage(config: &AppConfig, diagnostics: &mut ClaudeImportDiagnostics) {
    if !config.claude_import.enabled {
        *diagnostics = ClaudeImportDiagnostics {
            fetch_error: Some("Disabled".into()),
            ..Default::default()
        };
        return;
    }

    let started = Instant::now();
    diagnostics.last_attempt_at = Some(SystemTime::now());
    let configured_token = config
        .claude_oauth_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);

    if diagnostics.configured_token != configured_token {
        diagnostics.configured_token = configured_token.clone();
        diagnostics.resolved_token = None;
        diagnostics.token_lookup_at = None;
        diagnostics.limits = None;
        diagnostics.last_success_at = None;
    }

    let token = configured_token.or_else(|| resolve_local_token(diagnostics));

    let Some(oauth_token) = token else {
        record_failure(
            diagnostics,
            started,
            "No OAuth token (sign in to Claude Code)",
        );
        return;
    };

    // `utilization` from the OAuth endpoint is already a percentage (e.g. 42.0),
    // so it maps straight onto `used_percent`.
    let window = |w: &ClaudeUsageWindow| CodexRateLimit {
        used_percent: w.utilization,
        resets_at: parse_iso_to_epoch(&w.resets_at),
    };

    let client = match diagnostics.client.clone() {
        Some(client) => client,
        None => match build_client() {
            Ok(client) => {
                diagnostics.client = Some(client.clone());
                client
            }
            Err(error) => {
                record_failure(diagnostics, started, &format!("Client error: {error}"));
                return;
            }
        },
    };

    match fetch_claude_usage(&client, &oauth_token) {
        Ok(Some(usage)) => {
            diagnostics.last_success_at = Some(SystemTime::now());
            diagnostics.last_duration = Some(started.elapsed());
            diagnostics.fetch_error = None;
            diagnostics.limits = Some(CodexRateLimits {
                timestamp: chrono::Utc::now().to_rfc3339(),
                primary: usage.five_hour.as_ref().map(window),
                secondary: usage.seven_day.as_ref().map(window),
            });
        }
        Ok(None) => {
            diagnostics.resolved_token = None;
            diagnostics.token_lookup_at = Some(Instant::now());
            record_failure(diagnostics, started, "Auth failed (401/403)");
        }
        Err(e) => {
            record_failure(diagnostics, started, &format!("Fetch error: {e}"));
        }
    }
}

fn resolve_local_token(diagnostics: &mut ClaudeImportDiagnostics) -> Option<String> {
    if diagnostics
        .token_lookup_at
        .is_some_and(|last| last.elapsed() < CREDENTIAL_LOOKUP_INTERVAL)
    {
        return diagnostics.resolved_token.clone();
    }

    diagnostics.token_lookup_at = Some(Instant::now());
    diagnostics.resolved_token = detect_claude_token();
    diagnostics.resolved_token.clone()
}

fn record_failure(diagnostics: &mut ClaudeImportDiagnostics, started: Instant, error: &str) {
    diagnostics.fetch_error = Some(error.to_owned());
    diagnostics.last_duration = Some(started.elapsed());
}

fn detect_claude_token() -> Option<String> {
    let path = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".claude")))?
        .join(".credentials.json");
    let file_token = crate::models::open_regular_file(&path)
        .ok()
        .and_then(|file| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;

                if file.metadata().ok()?.permissions().mode() & 0o077 != 0 {
                    return None;
                }
            }
            read_claude_token(file.take(64 * 1024))
        });
    file_token.or_else(detect_keychain_token)
}

fn read_claude_token(reader: impl Read) -> Option<String> {
    #[derive(Deserialize)]
    struct Credentials {
        #[serde(rename = "claudeAiOauth")]
        oauth: OAuth,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OAuth {
        access_token: String,
        expires_at: Option<i64>,
    }

    let oauth = serde_json::from_reader::<_, Credentials>(reader)
        .ok()?
        .oauth;
    if oauth
        .expires_at
        .is_some_and(|expiry| expiry <= chrono::Utc::now().timestamp_millis())
        || !oauth.access_token.starts_with("sk-ant-oat")
    {
        return None;
    }
    Some(oauth.access_token)
}

#[cfg(target_os = "macos")]
fn detect_keychain_token() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            "Claude Code-credentials",
            "-w",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    read_claude_token(output.stdout.as_slice())
}

#[cfg(not(target_os = "macos"))]
fn detect_keychain_token() -> Option<String> {
    None
}

fn parse_iso_to_epoch(iso: &Option<String>) -> Option<u64> {
    let s = iso.as_deref()?;
    let dt = chrono::DateTime::parse_from_rfc3339(s).ok()?;
    dt.timestamp().try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_valid_credentials_and_rejects_expired_tokens() {
        let valid =
            br#"{"claudeAiOauth":{"accessToken":"sk-ant-oat-test","expiresAt":4102444800000}}"#;
        let expired = br#"{"claudeAiOauth":{"accessToken":"sk-ant-oat-test","expiresAt":1}}"#;
        assert!(read_claude_token(valid.as_slice()).is_some());
        assert!(read_claude_token(expired.as_slice()).is_none());
    }

    #[test]
    fn a_null_window_preserves_the_other_usage_window() {
        let usage: ClaudeOAuthUsage =
            serde_json::from_str(r#"{"five_hour":null,"seven_day":{"utilization":42}}"#)
                .expect("parse usage");
        validate_usage(&usage).expect("valid usage");
        assert!(usage.five_hour.is_none());
        assert_eq!(usage.seven_day.expect("weekly window").utilization, 42.0);
    }

    #[test]
    fn disabled_import_clears_stale_claude_data() {
        let mut config = AppConfig::default();
        config.claude_import.enabled = false;
        let mut diagnostics = ClaudeImportDiagnostics {
            limits: Some(CodexRateLimits {
                timestamp: "2026-08-19T00:00:00Z".into(),
                primary: Some(CodexRateLimit {
                    used_percent: 50.0,
                    resets_at: None,
                }),
                secondary: None,
            }),
            ..Default::default()
        };

        merge_claude_usage(&config, &mut diagnostics);

        assert_eq!(diagnostics.fetch_error.as_deref(), Some("Disabled"));
        assert!(diagnostics.limits.is_none());
    }

    #[test]
    fn reset_timestamps_reject_invalid_and_pre_epoch_values() {
        assert_eq!(parse_iso_to_epoch(&None), None);
        assert_eq!(parse_iso_to_epoch(&Some("not a timestamp".into())), None);
        assert_eq!(
            parse_iso_to_epoch(&Some("1960-01-01T00:00:00Z".into())),
            None
        );
    }
}
