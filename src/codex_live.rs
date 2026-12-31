//! Live Codex quota readings through the installed Codex CLI.
//!
//! `codex app-server` speaks newline-delimited JSON-RPC and owns sign-in and
//! token refresh, so PromptPetrol never handles OpenAI credentials.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use color_eyre::eyre::{Result, eyre};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::codex_import::{CodexRateLimit, CodexRateLimits};
use crate::models::AppConfig;

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
/// Protects the usage endpoint when the app runs with a sub-10s refresh.
const MIN_FETCH_INTERVAL: Duration = Duration::from_secs(10);
/// Recycling the server picks up a `codex login` to a different account.
const MAX_SERVER_AGE: Duration = Duration::from_secs(300);

/// Outcome of the live source. `limits` keeps the last good reading, so it is
/// only current while `error` is `None`.
#[derive(Debug, Clone, Default)]
pub(crate) struct CodexLiveStatus {
    pub(crate) limits: Option<CodexRateLimits>,
    pub(crate) error: Option<String>,
    pub(crate) last_success_at: Option<SystemTime>,
}

#[derive(Default)]
pub(crate) struct CodexLiveClient {
    server: Option<AppServer>,
    last_attempt: Option<Instant>,
    status: CodexLiveStatus,
}

impl CodexLiveClient {
    pub(crate) fn refresh(&mut self, config: &AppConfig, force: bool) -> CodexLiveStatus {
        if !config.codex_import.enabled || !config.codex_import.live_limits {
            *self = Self::default();
            return CodexLiveStatus::default();
        }
        let recent = self
            .last_attempt
            .is_some_and(|last| last.elapsed() < MIN_FETCH_INTERVAL);
        if recent && !force {
            return self.status.clone();
        }
        self.last_attempt = Some(Instant::now());

        match self.fetch() {
            Ok(limits) => {
                self.status = CodexLiveStatus {
                    limits: Some(limits),
                    error: None,
                    last_success_at: Some(SystemTime::now()),
                };
            }
            Err(error) => {
                // A failed server may be wedged; start fresh next time.
                self.server = None;
                self.status.error = Some(error.to_string());
            }
        }
        self.status.clone()
    }

    fn fetch(&mut self) -> Result<CodexRateLimits> {
        if self
            .server
            .as_ref()
            .is_some_and(|server| server.started.elapsed() >= MAX_SERVER_AGE)
        {
            self.server = None;
        }
        if self.server.is_none() {
            self.server = Some(AppServer::start()?);
        }
        let server = self.server.as_mut().expect("server was just started");
        parse_limits(server.request("account/rateLimits/read", Value::Null)?)
    }
}

struct AppServer {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
    started: Instant,
}

impl AppServer {
    fn start() -> Result<Self> {
        let mut command = Command::new("codex");
        command.arg("app-server");
        let mut server = Self::spawn(command)?;
        server.request(
            "initialize",
            json!({"clientInfo": {
                "name": "promptpetrol",
                "version": env!("CARGO_PKG_VERSION"),
            }}),
        )?;
        server.send(&json!({"method": "initialized"}))?;
        Ok(server)
    }

    fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => eyre!("codex CLI not found on PATH"),
                _ => eyre!("could not start codex: {error}"),
            })?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, lines) = mpsc::channel();
        // Built before the reader starts so Drop cleans up if spawning fails.
        let server = Self {
            child,
            stdin,
            lines,
            next_id: 0,
            started: Instant::now(),
        };
        // Pipe reads cannot time out, so a thread turns them into messages.
        thread::Builder::new()
            .name("promptpetrol-codex".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })?;
        Ok(server)
    }

    fn send(&mut self, message: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| eyre!("codex closed"))?;
        writeln!(stdin, "{message}")?;
        stdin.flush()?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"id": id, "method": method, "params": params}))?;

        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(remaining)
                .map_err(|error| match error {
                    RecvTimeoutError::Timeout => eyre!("codex did not respond"),
                    RecvTimeoutError::Disconnected => eyre!("codex app-server exited"),
                })?;
            if let Some(result) = match_response(&line, id) {
                return result;
            }
        }
    }
}

impl Drop for AppServer {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Returns `None` for notifications and other traffic interleaved with replies.
fn match_response(line: &str, id: u64) -> Option<Result<Value>> {
    let mut message: Value = serde_json::from_str(line).ok()?;
    if message.get("method").is_some() || message.get("id")?.as_u64()? != id {
        return None;
    }
    if let Some(error) = message.get("error") {
        let text = error["message"].as_str().unwrap_or("request failed");
        return Some(Err(eyre!("{text}")));
    }
    Some(Ok(message["result"].take()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimitsResponse {
    rate_limits: Snapshot,
    #[serde(default)]
    rate_limits_by_limit_id: Option<std::collections::HashMap<String, Snapshot>>,
}

#[derive(Deserialize)]
struct Snapshot {
    primary: Option<Window>,
    secondary: Option<Window>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    used_percent: f64,
    resets_at: Option<u64>,
}

fn parse_limits(result: Value) -> Result<CodexRateLimits> {
    let response: RateLimitsResponse = serde_json::from_value(result)
        .map_err(|error| eyre!("unexpected codex response: {error}"))?;
    let snapshot = response
        .rate_limits_by_limit_id
        .and_then(|mut limits| limits.remove("codex"))
        .unwrap_or(response.rate_limits);
    let window = |window: Window| {
        (window.used_percent.is_finite() && window.used_percent >= 0.0).then_some(CodexRateLimit {
            used_percent: window.used_percent,
            resets_at: window.resets_at,
        })
    };
    let limits = CodexRateLimits {
        timestamp: chrono::Utc::now().to_rfc3339(),
        primary: snapshot.primary.and_then(window),
        secondary: snapshot.secondary.and_then(window),
    };
    if limits.primary.is_none() && limits.secondary.is_none() {
        return Err(eyre!("no plan limits reported"));
    }
    Ok(limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_limits_and_prefers_the_codex_bucket() {
        let limits = parse_limits(json!({
            "rateLimits": {"primary": {"usedPercent": 3}, "secondary": null},
            "rateLimitsByLimitId": {"codex": {
                "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": 1798726708},
                "secondary": {"usedPercent": 31, "windowDurationMins": 10080, "resetsAt": 1799223121}
            }}
        }))
        .expect("limits");
        let primary = limits.primary.expect("primary");
        assert_eq!(primary.used_percent, 100.0);
        assert_eq!(primary.resets_at, Some(1798726708));
        assert_eq!(limits.secondary.expect("secondary").used_percent, 31.0);
    }

    #[test]
    fn rejects_responses_without_any_window() {
        assert!(parse_limits(json!({"rateLimits": {}})).is_err());
        assert!(parse_limits(json!({})).is_err());
    }

    #[test]
    fn matches_only_the_reply_to_our_request() {
        assert!(match_response(r#"{"method":"skills/changed"}"#, 2).is_none());
        assert!(match_response(r#"{"id":1,"result":{}}"#, 2).is_none());
        assert!(match_response("not json", 2).is_none());
        assert!(match_response(r#"{"id":2,"result":{}}"#, 2).is_some_and(|r| r.is_ok()));
        let error = match_response(r#"{"id":2,"error":{"code":1,"message":"signed out"}}"#, 2)
            .expect("reply")
            .expect_err("error reply");
        assert_eq!(error.to_string(), "signed out");
    }

    #[cfg(unix)]
    #[test]
    fn request_skips_notifications_and_reports_server_exit() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"read line; echo '{"method":"noise"}'; echo '{"id":1,"result":{"ok":true}}'; read line"#,
        ]);
        let mut server = AppServer::spawn(command).expect("fake server");
        assert_eq!(
            server.request("first", Value::Null).expect("reply")["ok"],
            true
        );
        let error = server.request("second", Value::Null).expect_err("exit");
        assert_eq!(error.to_string(), "codex app-server exited");
    }

    #[test]
    fn disabled_live_limits_never_start_codex() {
        let mut config = AppConfig::default();
        config.codex_import.live_limits = false;
        let mut client = CodexLiveClient::default();
        let status = client.refresh(&config, true);
        assert!(client.server.is_none());
        assert!(status.limits.is_none() && status.error.is_none());
    }
}
