use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use std::os::windows::process::CommandExt;

use crate::diagnose;
use crate::localization::Strings;
use crate::models::{UsageData, UsageSection};
use crate::native_interop;

const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollError {
    AuthRequired,
    NoCredentials,
    #[allow(dead_code)]
    TokenExpired,
    NetworkUnavailable,
    RateLimited(Option<u32>),
    ServerError,
    RequestFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageWindowKind {
    Session,
    Weekly,
}

impl PollError {
    pub fn category(self) -> &'static str {
        match self {
            Self::AuthRequired => "auth_required",
            Self::NoCredentials => "no_credentials",
            Self::TokenExpired => "token_expired",
            Self::NetworkUnavailable => "network_unavailable",
            Self::RateLimited(_) => "rate_limited",
            Self::ServerError => "server_error",
            Self::RequestFailed => "invalid_response",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialWatchMode {
    ActiveSource,
    AllSources,
    Antigravity,
    Codex,
}

pub type CredentialWatchSnapshot = Vec<String>;

#[derive(Deserialize)]
struct CodexAuthFile {
    tokens: Option<CodexTokenData>,
}

#[derive(Clone, Deserialize)]
struct CodexTokenData {
    access_token: String,
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct CodexUsageResponse {
    rate_limit: Option<Option<Box<CodexRateLimitDetails>>>,
}

#[derive(Deserialize)]
struct CodexRateLimitDetails {
    primary_window: Option<Option<Box<CodexRateLimitWindow>>>,
    secondary_window: Option<Option<Box<CodexRateLimitWindow>>>,
}

#[derive(Deserialize)]
struct CodexRateLimitWindow {
    used_percent: f64,
    reset_at: i64,
    limit_window_seconds: Option<u64>,
}

const CODEX_SESSION_WINDOW_MAX_SECONDS: u64 = 24 * 60 * 60;

#[derive(Deserialize)]
struct AgyUsageCliResponse {
    status: Option<String>,
    command: Option<AgyUsageCommand>,
}

#[derive(Deserialize)]
struct AgyUsageCommand {
    data: Option<AntigravityQuotaSummaryResponse>,
}

#[derive(Deserialize)]
struct AntigravityQuotaSummaryResponse {
    groups: Option<Vec<AntigravityQuotaSummaryGroup>>,
}

#[derive(Deserialize)]
struct AntigravityQuotaSummaryGroup {
    #[serde(alias = "displayName")]
    name: Option<String>,
    description: Option<String>,
    buckets: Option<Vec<AntigravityQuotaSummaryBucket>>,
}

#[derive(Clone, Deserialize)]
struct AntigravityQuotaSummaryBucket {
    #[serde(alias = "bucketId")]
    id: Option<String>,
    #[serde(alias = "displayName")]
    name: Option<String>,
    window: Option<String>,
    #[serde(alias = "remainingFraction")]
    remaining_fraction: Option<f64>,
    #[serde(alias = "resetTime")]
    reset_time: Option<String>,
}

pub fn poll_provider(id: usize) -> Result<UsageData, PollError> {
    match id {
        0 => poll_claude_code(),
        1 => poll_codex(),
        2 => poll_antigravity(),
        _ => Err(PollError::RequestFailed),
    }
}

fn poll_claude_code() -> Result<UsageData, PollError> {
    crate::claude_pty::poll_usage()
}

fn poll_codex() -> Result<UsageData, PollError> {
    // The pinned account's folder belongs to the widget, so the widget keeps
    // its token fresh itself; nothing else refreshes it.
    let pinned_auth = crate::codex_account::pinned_home().map(|home| home.join("auth.json"));
    if let Some(path) = pinned_auth.as_deref() {
        if crate::codex_account::needs_refresh(path) {
            crate::codex_account::refresh(path);
        }
    }

    let result = poll_codex_once();
    match (result, pinned_auth.as_deref()) {
        (Err(PollError::AuthRequired), Some(path)) if crate::codex_account::refresh(path) => {
            poll_codex_once()
        }
        (result, _) => result,
    }
}

fn poll_codex_once() -> Result<UsageData, PollError> {
    let creds = match read_codex_credentials() {
        Some(creds) => creds,
        None => {
            diagnose::log("Codex usage poll failed: no Codex credentials found");
            return Err(PollError::NoCredentials);
        }
    };

    // Never run an AI session to refresh credentials. The provider monitor
    // pauses on AuthRequired and resumes after an external login or refresh.
    fetch_codex_usage(&creds.access_token, creds.account_id.as_deref())
}

fn resolve_agy_path() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let official = PathBuf::from(local_app_data)
            .join("agy")
            .join("bin")
            .join("agy.exe");
        if official.is_file() {
            return official;
        }
    }
    PathBuf::from("agy.exe")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunCommandError {
    NotFound,
    TimedOut,
    SpawnFailed,
}

fn poll_antigravity() -> Result<UsageData, PollError> {
    let agy = resolve_agy_path();
    let mut cmd = Command::new(&agy);
    // Clear SSH_* variables so `agy` reads its standard Windows Credential Manager session.
    // Disable `agy`'s background auto-updater: every ~15 minutes it otherwise spawns a detached
    // child `agy.exe` without CREATE_NO_WINDOW, flashing an empty Windows Terminal window.
    cmd.args(["usage", "--json"])
        .env_remove("SSH_CLIENT")
        .env_remove("SSH_CONNECTION")
        .env_remove("SSH_TTY")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let output = match run_with_timeout(&mut cmd, Duration::from_secs(30)) {
        Ok(output) => output,
        Err(RunCommandError::NotFound) => {
            diagnose::log(format!(
                "Antigravity CLI executable not found at {}",
                agy.display()
            ));
            return Err(PollError::NoCredentials);
        }
        Err(RunCommandError::TimedOut) => {
            diagnose::log(format!(
                "Antigravity `{} usage --json` timed out; will retry automatically",
                agy.display()
            ));
            return Err(PollError::RequestFailed);
        }
        Err(RunCommandError::SpawnFailed) => {
            diagnose::log(format!(
                "Antigravity `{} usage --json` failed to start; will retry automatically",
                agy.display()
            ));
            return Err(PollError::RequestFailed);
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        let combined = format!("{stdout}\n{stderr}");
        diagnose::log(format!(
            "Antigravity `agy usage --json` failed ({}): {}",
            output.status,
            combined.trim()
        ));
        return Err(classify_agy_cli_failure(&combined));
    }

    parse_agy_usage_cli_output(&stdout)
}

fn classify_agy_cli_failure(output: &str) -> PollError {
    let lower = output.to_ascii_lowercase();
    if lower.contains("please sign in")
        || lower.contains("launch the cli without arguments to sign in")
        || lower.contains("not authenticated")
        || lower.contains("please login")
    {
        return PollError::AuthRequired;
    }
    if lower.contains("network")
        || lower.contains("connect")
        || lower.contains("dns")
        || lower.contains("timeout")
        || lower.contains("deadline exceeded")
    {
        return PollError::NetworkUnavailable;
    }
    if lower.contains("429") || lower.contains("rate limit") || lower.contains("resource_exhausted")
    {
        return PollError::RateLimited(None);
    }
    PollError::RequestFailed
}

fn parse_agy_usage_cli_output(stdout: &str) -> Result<UsageData, PollError> {
    let parsed: AgyUsageCliResponse = serde_json::from_str(stdout.trim()).map_err(|error| {
        diagnose::log_error("unable to parse `agy usage --json` output", error);
        PollError::RequestFailed
    })?;
    if parsed.status.as_deref() != Some("SUCCESS") {
        diagnose::log(format!(
            "Antigravity `agy usage --json` returned status {:?}",
            parsed.status
        ));
        return Err(PollError::RequestFailed);
    }
    let summary = parsed
        .command
        .and_then(|command| command.data)
        .ok_or(PollError::RequestFailed)?;
    antigravity_usage_from_summary(summary).ok_or(PollError::RequestFailed)
}

/// Spawn a command, drain stdout/stderr concurrently so pipe buffers never deadlock,
/// and enforce `timeout`.
fn run_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
) -> Result<std::process::Output, RunCommandError> {
    let mut child = cmd.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            RunCommandError::NotFound
        } else {
            RunCommandError::SpawnFailed
        }
    })?;

    let stdout_handle = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
            buf
        })
    });

    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(RunCommandError::TimedOut);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(RunCommandError::SpawnFailed);
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn build_agent() -> Result<ureq::Agent, PollError> {
    let tls = native_tls::TlsConnector::new().map_err(|_| PollError::RequestFailed)?;
    Ok(ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .tls_connector(std::sync::Arc::new(tls))
        .build())
}

fn classify_http_status(status: u16) -> PollError {
    match status {
        401 | 403 => PollError::AuthRequired,
        429 => PollError::RateLimited(None),
        500..=599 => PollError::ServerError,
        _ => PollError::RequestFailed,
    }
}

fn classify_ureq_error(error: &ureq::Error) -> PollError {
    match error {
        ureq::Error::Status(429, response) => PollError::RateLimited(
            response
                .header("Retry-After")
                .and_then(|value| crate::retry_after::delay_ms(value, SystemTime::now())),
        ),
        ureq::Error::Status(status, _) => classify_http_status(*status),
        ureq::Error::Transport(_) => PollError::NetworkUnavailable,
    }
}

pub fn credential_watch_snapshot(mode: CredentialWatchMode) -> CredentialWatchSnapshot {
    match mode {
        CredentialWatchMode::Codex => codex_auth_path()
            .map(|p| vec![windows_credential_watch_signature(&p)])
            .unwrap_or_default(),
        CredentialWatchMode::Antigravity => vec![antigravity_credential_watch_signature()],
        CredentialWatchMode::ActiveSource | CredentialWatchMode::AllSources => {
            vec![crate::claude_pty::watch_signature()]
        }
    }
}

fn windows_credential_watch_signature(path: &PathBuf) -> String {
    let key = format!("win:{}", path.display());
    match std::fs::metadata(path) {
        Ok(metadata) => {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|value| value.duration_since(UNIX_EPOCH).ok())
                .map(|value| value.as_nanos())
                .unwrap_or(0);
            format!("{key}|present|{}|{modified}", metadata.len())
        }
        Err(_) => format!("{key}|missing"),
    }
}

fn fetch_codex_usage(token: &str, account_id: Option<&str>) -> Result<UsageData, PollError> {
    let agent = build_agent()?;
    let mut request = agent
        .get(CODEX_USAGE_URL)
        .set("Authorization", &format!("Bearer {token}"))
        .set("User-Agent", "codex-cli");

    if let Some(account_id) = account_id.filter(|value| !value.is_empty()) {
        request = request.set("ChatGPT-Account-Id", account_id);
    }

    let resp = match request.call() {
        Ok(resp) => resp,
        Err(error) => {
            let classified = classify_ureq_error(&error);
            diagnose::log_error("Codex usage endpoint request failed", error);
            return Err(classified);
        }
    };

    let response: CodexUsageResponse = match resp.into_json() {
        Ok(response) => response,
        Err(error) => {
            diagnose::log_error("unable to parse Codex usage response", error);
            return Err(PollError::RequestFailed);
        }
    };

    codex_usage_from_response(response).ok_or(PollError::RequestFailed)
}

fn codex_usage_from_response(response: CodexUsageResponse) -> Option<UsageData> {
    let details = *response.rate_limit.flatten()?;
    let mut data = UsageData::default();
    let mut has_session = false;
    let mut has_weekly = false;

    let primary = details.primary_window.flatten();
    let secondary = details.secondary_window.flatten();

    for window in [primary.as_deref(), secondary.as_deref()]
        .into_iter()
        .flatten()
    {
        match codex_window_kind(window) {
            Some(UsageWindowKind::Session) if !has_session => {
                data.session = codex_section_from_window(window);
                has_session = true;
            }
            Some(UsageWindowKind::Weekly) if !has_weekly => {
                data.weekly = codex_section_from_window(window);
                has_weekly = true;
            }
            _ => {}
        }
    }

    // Older responses did not include a window duration. Preserve their
    // positional meaning while avoiding overwriting a duration-classified
    // window from the newer response shape.
    if let Some(window) = primary
        .as_deref()
        .filter(|window| window.limit_window_seconds.is_none() && !has_session)
    {
        data.session = codex_section_from_window(window);
    }
    if let Some(window) = secondary
        .as_deref()
        .filter(|window| window.limit_window_seconds.is_none() && !has_weekly)
    {
        data.weekly = codex_section_from_window(window);
    }

    Some(data)
}

fn codex_window_kind(window: &CodexRateLimitWindow) -> Option<UsageWindowKind> {
    window.limit_window_seconds.map(|seconds| {
        if seconds <= CODEX_SESSION_WINDOW_MAX_SECONDS {
            UsageWindowKind::Session
        } else {
            UsageWindowKind::Weekly
        }
    })
}

fn codex_section_from_window(window: &CodexRateLimitWindow) -> UsageSection {
    UsageSection {
        percentage: window.used_percent,
        resets_at: unix_to_system_time(Some(window.reset_at)),
    }
}

fn antigravity_credential_watch_signature() -> String {
    let agy = resolve_agy_path();
    let mut parts = vec![format!("agy:{}|exists={}", agy.display(), agy.is_file())];
    if let Some(home) = dirs::home_dir() {
        let cli_dir = home.join(".gemini").join("antigravity-cli");
        for path in [
            cli_dir.join("settings.json"),
            cli_dir.join("cache").join("onboarding.json"),
        ] {
            let sig = std::fs::metadata(&path)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs().to_string())
                .unwrap_or_else(|| "missing".to_string());
            parts.push(format!("{}={sig}", path.display()));
        }
    }
    parts.join("|")
}

fn antigravity_section_from_summary_bucket(
    bucket: &AntigravityQuotaSummaryBucket,
) -> Option<UsageSection> {
    let remaining = bucket.remaining_fraction?.clamp(0.0, 1.0);
    let resets_at = parse_iso8601(bucket.reset_time.as_deref()).filter(|t| *t > UNIX_EPOCH);
    Some(UsageSection {
        percentage: (1.0 - remaining) * 100.0,
        resets_at,
    })
}

fn antigravity_usage_from_summary(response: AntigravityQuotaSummaryResponse) -> Option<UsageData> {
    let mut fallback = None;

    for group in response.groups.unwrap_or_default() {
        let is_gemini = is_antigravity_gemini_summary_group(&group);
        let usage = antigravity_usage_from_summary_group(group);

        if is_gemini && usage.is_some() {
            return usage;
        }

        if fallback.is_none() {
            fallback = usage;
        }
    }

    fallback
}

fn antigravity_usage_from_summary_group(group: AntigravityQuotaSummaryGroup) -> Option<UsageData> {
    let mut data = UsageData::default();
    let mut has_quota = false;

    for bucket in group.buckets.unwrap_or_default() {
        let Some(section) = antigravity_section_from_summary_bucket(&bucket) else {
            continue;
        };

        match bucket.window.as_deref() {
            Some(window) if window.eq_ignore_ascii_case("5h") => {
                data.session = section;
                has_quota = true;
            }
            Some(window) if window.eq_ignore_ascii_case("weekly") => {
                data.weekly = section;
                has_quota = true;
            }
            _ => {}
        }
    }

    has_quota.then_some(data)
}

fn is_antigravity_gemini_summary_group(group: &AntigravityQuotaSummaryGroup) -> bool {
    group
        .name
        .as_deref()
        .is_some_and(|name| name.to_ascii_lowercase().contains("gemini"))
        || group
            .description
            .as_deref()
            .is_some_and(|description| description.to_ascii_lowercase().contains("gemini"))
        || group.buckets.as_ref().is_some_and(|buckets| {
            buckets.iter().any(|bucket| {
                bucket
                    .id
                    .as_deref()
                    .is_some_and(|id| id.to_ascii_lowercase().starts_with("gemini-"))
                    || bucket
                        .name
                        .as_deref()
                        .is_some_and(|name| name.to_ascii_lowercase().contains("gemini"))
            })
        })
}

fn unix_to_system_time(unix_secs: Option<i64>) -> Option<SystemTime> {
    let secs = unix_secs?;
    if secs < 0 {
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_secs(secs as u64))
}

fn codex_auth_path() -> Option<PathBuf> {
    // A pinned account always wins over CODEX_HOME and the Codex app's own login.
    if let Some(pinned) = crate::codex_account::pinned_home() {
        return Some(pinned.join("auth.json"));
    }
    if let Some(codex_home) = std::env::var_os("CODEX_HOME").map(PathBuf::from) {
        return Some(codex_home.join("auth.json"));
    }

    Some(dirs::home_dir()?.join(".codex").join("auth.json"))
}

fn read_codex_credentials() -> Option<CodexTokenData> {
    let auth_path = codex_auth_path()?;
    let content = match std::fs::read_to_string(&auth_path) {
        Ok(content) => content,
        Err(error) => {
            diagnose::log_error(
                &format!(
                    "unable to read Codex credentials at {}",
                    auth_path.display()
                ),
                error,
            );
            return None;
        }
    };

    let auth: CodexAuthFile = serde_json::from_str(&content).ok()?;
    auth.tokens.filter(|tokens| !tokens.access_token.is_empty())
}

/// Parse an ISO 8601 timestamp string into a SystemTime.
fn parse_iso8601(s: Option<&str>) -> Option<SystemTime> {
    let s = s?;
    // Strip timezone offset to get "YYYY-MM-DDTHH:MM:SS" or with fractional seconds
    // The API returns formats like "2026-03-05T08:00:00.321598+00:00"
    let datetime_part = s.split('+').next().unwrap_or(s);
    let datetime_part = datetime_part.split('Z').next().unwrap_or(datetime_part);

    // Try parsing with and without fractional seconds
    let formats = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S"];
    for fmt in &formats {
        if let Ok(secs) = parse_datetime_to_unix(datetime_part, fmt) {
            return Some(UNIX_EPOCH + Duration::from_secs(secs));
        }
    }
    None
}

/// Minimal datetime parser — avoids pulling in chrono/time crates.
fn parse_datetime_to_unix(s: &str, _fmt: &str) -> Result<u64, ()> {
    // Extract date and time parts from "YYYY-MM-DDTHH:MM:SS[.frac]"
    let (date_str, time_str) = s.split_once('T').ok_or(())?;
    let date_parts: Vec<&str> = date_str.split('-').collect();
    if date_parts.len() != 3 {
        return Err(());
    }

    let year: u64 = date_parts[0].parse().map_err(|_| ())?;
    let month: u64 = date_parts[1].parse().map_err(|_| ())?;
    let day: u64 = date_parts[2].parse().map_err(|_| ())?;

    // Strip fractional seconds
    let time_base = time_str.split('.').next().unwrap_or(time_str);
    let time_parts: Vec<&str> = time_base.split(':').collect();
    if time_parts.len() != 3 {
        return Err(());
    }

    let hour: u64 = time_parts[0].parse().map_err(|_| ())?;
    let min: u64 = time_parts[1].parse().map_err(|_| ())?;
    let sec: u64 = time_parts[2].parse().map_err(|_| ())?;

    // Days from year (using a simplified calculation for dates after 1970)
    let mut days: u64 = 0;
    for y in 1970..year {
        days += if is_leap(y) { 366 } else { 365 };
    }

    let month_days = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for m in 1..month {
        days += month_days[m as usize];
        if m == 2 && is_leap(year) {
            days += 1;
        }
    }
    days += day - 1;

    Ok(days * 86400 + hour * 3600 + min * 60 + sec)
}

fn is_leap(y: u64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// Codex leaves absent windows as default sections. Its reported windows
/// include a reset timestamp, including windows with zero usage.
pub fn format_codex_line(
    section: &UsageSection,
    strings: Strings,
    use_chinese_reset_time: bool,
    window: UsageWindowKind,
) -> String {
    if section.percentage == 0.0 && section.resets_at.is_none() {
        return "--".to_string();
    }
    format_line(section, strings, use_chinese_reset_time, window)
}

/// Format remaining quota for every language. Localization only affects reset time.
pub fn format_line(
    section: &UsageSection,
    strings: Strings,
    use_chinese_reset_time: bool,
    window: UsageWindowKind,
) -> String {
    if use_chinese_reset_time {
        return format_simplified_chinese_line(section, window);
    }

    let pct = format!("{:.0}%", remaining_percentage(section.percentage));
    let cd = format_countdown(section.resets_at, strings);
    if cd.is_empty() {
        pct
    } else {
        format!("{pct} \u{00b7} {cd}")
    }
}

/// Hover changes presentation only; missing quota windows keep their status.
pub fn format_line_with_detail(
    section: &UsageSection, strings: Strings, chinese: bool,
    window: UsageWindowKind, detailed: bool,
) -> String {
    if !detailed || section.resets_at.is_none() {
        return format_line(section, strings, chinese, window);
    }
    let reset = section.resets_at.unwrap();
    let countdown = match reset.duration_since(SystemTime::now()) {
        Ok(remaining) => detailed_countdown_from_secs(remaining.as_secs(), strings),
        Err(_) => strings.now.to_string(),
    };
    format!("{:.0}% \u{00b7} {countdown}", remaining_percentage(section.percentage))
}

pub fn format_codex_line_with_detail(
    section: &UsageSection, strings: Strings, chinese: bool,
    window: UsageWindowKind, detailed: bool,
) -> String {
    if !detailed {
        return format_codex_line(section, strings, chinese, window);
    }
    if section.percentage == 0.0 && section.resets_at.is_none() {
        return "--".to_string();
    }
    format_line_with_detail(section, strings, chinese, window, detailed)
}

/// Above one hour show minutes; below one hour also show seconds.
pub fn detailed_countdown_from_secs(secs: u64, strings: Strings) -> String {
    let days = secs / 86400;
    let hours = (secs / 3600) % 24;
    let minutes = (secs / 60) % 60;
    let seconds = secs % 60;
    if days > 0 {
        format!("{days}{} {hours}{} {minutes}{}", strings.day_suffix, strings.hour_suffix, strings.minute_suffix)
    } else if secs >= 3600 {
        format!("{hours}{} {minutes}{}", strings.hour_suffix, strings.minute_suffix)
    } else if secs >= 60 {
        format!("{minutes}{} {seconds}{}", strings.minute_suffix, strings.second_suffix)
    } else {
        format!("{seconds}{}", strings.second_suffix)
    }
}

pub fn time_until_detailed_display_change(reset: Option<SystemTime>) -> Option<Duration> {
    let remaining = reset?.duration_since(SystemTime::now()).ok()?;
    Some(detailed_display_delay(remaining.as_secs()))
}

fn detailed_display_delay(secs: u64) -> Duration {
    Duration::from_secs(if secs >= 3600 { secs % 60 + 1 } else { 1 })
}
fn format_simplified_chinese_line(section: &UsageSection, window: UsageWindowKind) -> String {
    let remaining = remaining_percentage(section.percentage);
    let reset = section
        .resets_at
        .and_then(native_interop::system_time_to_local);
    format_simplified_chinese_values(remaining, reset, window)
}

fn format_simplified_chinese_values(
    remaining: f64,
    reset: Option<windows::Win32::Foundation::SYSTEMTIME>,
    window: UsageWindowKind,
) -> String {
    let Some(reset) = reset else {
        return format!("{remaining:.0}%");
    };
    match window {
        UsageWindowKind::Session => {
            format!(
                "{remaining:.0}%  {:02}:{:02}重置",
                reset.wHour, reset.wMinute
            )
        }
        UsageWindowKind::Weekly => {
            format!("{remaining:.0}%  {:02}/{:02}重置", reset.wMonth, reset.wDay)
        }
    }
}

pub fn remaining_percentage(used_percentage: f64) -> f64 {
    (100.0 - used_percentage).clamp(0.0, 100.0)
}

fn format_countdown(resets_at: Option<SystemTime>, strings: Strings) -> String {
    let reset = match resets_at {
        Some(t) => t,
        None => return String::new(),
    };

    let remaining = match reset.duration_since(SystemTime::now()) {
        Ok(d) => d,
        Err(_) => return strings.now.to_string(),
    };

    format_countdown_from_secs(remaining.as_secs(), strings)
}

/// Calculate how long until the display text would change
pub fn time_until_display_change(resets_at: Option<SystemTime>) -> Option<Duration> {
    let reset = resets_at?;
    let remaining = reset.duration_since(SystemTime::now()).ok()?;
    Some(time_until_display_change_from_secs(remaining.as_secs()))
}

fn format_countdown_from_secs(total_secs: u64, strings: Strings) -> String {
    let total_mins = total_secs / 60;
    let total_hours = total_secs / 3600;
    let total_days = total_secs / 86400;

    if total_days >= 1 {
        format!("{total_days}{}", strings.day_suffix)
    } else if total_hours >= 1 {
        format!("{total_hours}{}", strings.hour_suffix)
    } else if total_mins >= 1 {
        format!("{total_mins}{}", strings.minute_suffix)
    } else {
        format!("{total_secs}{}", strings.second_suffix)
    }
}

fn time_until_display_change_from_secs(total_secs: u64) -> Duration {
    let total_mins = total_secs / 60;
    let total_hours = total_secs / 3600;
    let total_days = total_secs / 86400;

    let current_bucket_start = if total_days >= 1 {
        total_days * 86400
    } else if total_hours >= 1 {
        total_hours * 3600
    } else if total_mins >= 1 {
        total_mins * 60
    } else {
        total_secs
    };

    Duration::from_secs(total_secs.saturating_sub(current_bucket_start) + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detailed_countdown_covers_days_minutes_seconds_and_boundaries() {
        let strings = crate::localization::LanguageId::English.strings();
        for (seconds, expected) in [(0,"0s"),(59,"59s"),(60,"1m 0s"),
            (3599,"59m 59s"),(3600,"1h 0m"),(7920,"2h 12m"),
            (86399,"23h 59m"),(86400,"1d 0h 0m"),(218880,"2d 12h 48m")] {
            assert_eq!(detailed_countdown_from_secs(seconds, strings), expected);
        }
        assert_eq!(detailed_display_delay(7925), Duration::from_secs(6));
        assert_eq!(detailed_display_delay(3600), Duration::from_secs(1));
        assert_eq!(detailed_display_delay(3599), Duration::from_secs(1));
    }

    #[test]
    fn hover_preserves_remaining_percentage_localization_and_unknown_windows() {
        for language in crate::localization::LanguageId::ALL {
            let strings = language.strings();
            let chinese = language == crate::localization::LanguageId::SimplifiedChinese;
            let section = UsageSection { percentage: 56.0,
                resets_at: Some(SystemTime::now() + Duration::from_secs(7950)) };
            for window in [UsageWindowKind::Session, UsageWindowKind::Weekly] {
                assert_eq!(format_line_with_detail(&section, strings, chinese, window, false),
                    format_line(&section, strings, chinese, window));
                let expected = format!("44% \u{00b7} 2{} 12{}", strings.hour_suffix, strings.minute_suffix);
                assert_eq!(format_codex_line_with_detail(&section, strings, chinese, window, true), expected);
                let missing = UsageSection { percentage: 0.0, resets_at: None };
                assert_eq!(format_codex_line_with_detail(&missing, strings, chinese, window, true), "--");
                let expired = UsageSection { percentage: 100.0, resets_at: Some(UNIX_EPOCH) };
                assert_eq!(format_line_with_detail(&expired, strings, chinese, window, true),
                    format!("0% \u{00b7} {}", strings.now));
            }
        }
    }
    #[test]
    fn credential_signature_detects_same_length_rewrites_within_one_second() {
        let path = std::env::temp_dir().join(format!(
            "quota-credential-signature-{}.json",
            std::process::id()
        ));
        let mut file = std::fs::File::create(&path).unwrap();
        use std::io::Write;
        file.write_all(b"fixture").unwrap();
        let time = UNIX_EPOCH + Duration::from_secs(1700000000);
        file.set_modified(time + Duration::from_millis(100))
            .unwrap();
        let before = windows_credential_watch_signature(&path);
        file.set_modified(time + Duration::from_millis(200))
            .unwrap();
        let after = windows_credential_watch_signature(&path);
        assert_ne!(before, after);
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn remaining_percentage_is_clamped() {
        assert_eq!(remaining_percentage(30.0), 70.0);
        assert_eq!(remaining_percentage(-5.0), 100.0);
        assert_eq!(remaining_percentage(120.0), 0.0);
    }

    #[test]
    fn codex_weekly_only_window_is_not_misreported_as_session_usage() {
        let response: CodexUsageResponse = serde_json::from_str(
            r#"{
                "rate_limit": {
                    "primary_window": {
                        "used_percent": 21,
                        "limit_window_seconds": 604800,
                        "reset_at": 1784500338
                    },
                    "secondary_window": null
                }
            }"#,
        )
        .expect("weekly-only response should deserialize");

        let usage = codex_usage_from_response(response).expect("rate limit should be available");

        assert_eq!(usage.session.percentage, 0.0);
        assert!(usage.session.resets_at.is_none());
        assert_eq!(usage.weekly.percentage, 21.0);
        assert!(usage.weekly.resets_at.is_some());
        for language in [
            crate::localization::LanguageId::SimplifiedChinese,
            crate::localization::LanguageId::English,
        ] {
            assert_eq!(
                format_codex_line(
                    &usage.session,
                    language.strings(),
                    language == crate::localization::LanguageId::SimplifiedChinese,
                    UsageWindowKind::Session,
                ),
                "--"
            );
        }
    }

    #[test]
    fn codex_legacy_windows_keep_positional_mapping_without_durations() {
        let response: CodexUsageResponse = serde_json::from_str(
            r#"{
                "rate_limit": {
                    "primary_window": {
                        "used_percent": 18,
                        "reset_at": 1784500338
                    },
                    "secondary_window": {
                        "used_percent": 33,
                        "reset_at": 1785000000
                    }
                }
            }"#,
        )
        .expect("legacy response should deserialize");

        let usage = codex_usage_from_response(response).expect("rate limit should be available");

        assert_eq!(usage.session.percentage, 18.0);
        assert_eq!(usage.weekly.percentage, 33.0);
    }

    #[test]
    fn codex_session_only_zero_usage_keeps_real_quota_visible() {
        let response: CodexUsageResponse = serde_json::from_str(
            r#"{
                "rate_limit": {
                    "primary_window": {
                        "used_percent": 0,
                        "limit_window_seconds": 18000,
                        "reset_at": 1784500338
                    },
                    "secondary_window": null
                }
            }"#,
        )
        .unwrap();
        let usage = codex_usage_from_response(response).unwrap();
        let strings = crate::localization::LanguageId::SimplifiedChinese.strings();
        assert!(
            format_codex_line(&usage.session, strings, true, UsageWindowKind::Session)
                .starts_with("100%")
        );
        assert_eq!(
            format_codex_line(&usage.weekly, strings, true, UsageWindowKind::Weekly),
            "--"
        );
    }

    #[test]
    fn rate_limit_response_preserves_valid_retry_hints() {
        for (header, expected) in [("120", Some(120_000)), ("invalid", None)] {
            let response: ureq::Response =
                format!("HTTP/1.1 429 Too Many Requests\r\nRetry-After: {header}\r\n\r\n")
                    .parse()
                    .unwrap();
            assert_eq!(
                classify_ureq_error(&ureq::Error::Status(429, response)),
                PollError::RateLimited(expected)
            );
        }
    }

    #[test]
    fn classifies_http_failures_for_user_visible_recovery() {
        assert_eq!(classify_http_status(401), PollError::AuthRequired);
        assert_eq!(classify_http_status(403), PollError::AuthRequired);
        assert_eq!(classify_http_status(429), PollError::RateLimited(None));
        assert_eq!(classify_http_status(500), PollError::ServerError);
        assert_eq!(classify_http_status(503), PollError::ServerError);
        assert_eq!(classify_http_status(404), PollError::RequestFailed);
        assert_eq!(
            PollError::NetworkUnavailable.category(),
            "network_unavailable"
        );
    }

    #[test]
    fn simplified_chinese_line_labels_remaining_usage() {
        let strings = crate::localization::LanguageId::SimplifiedChinese.strings();
        assert_eq!(strings.session_window, "5h");
        assert_eq!(strings.weekly_window, "7d");
        let section = UsageSection {
            percentage: 30.0,
            resets_at: None,
        };
        assert_eq!(
            format_line(&section, strings, true, UsageWindowKind::Session),
            "70%"
        );
        let session_reset = windows::Win32::Foundation::SYSTEMTIME {
            wHour: 18,
            wMinute: 30,
            ..Default::default()
        };
        assert_eq!(
            format_simplified_chinese_values(82.0, Some(session_reset), UsageWindowKind::Session,),
            "82%  18:30重置"
        );
        let weekly_reset = windows::Win32::Foundation::SYSTEMTIME {
            wMonth: 7,
            wDay: 17,
            ..Default::default()
        };
        assert_eq!(
            format_simplified_chinese_values(97.0, Some(weekly_reset), UsageWindowKind::Weekly,),
            "97%  07/17重置"
        );
    }

    #[test]
    fn agy_usage_cli_json_parses_both_5h_and_weekly_windows() {
        let json = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "Models within this group: Gemini 4 Neon",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.9429786205291748,
                                    "reset_time": "2026-12-13T11:44:03Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.8003853559494019,
                                    "reset_time": "2026-12-06T16:44:03Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "window": "weekly",
                                    "remaining_fraction": 1,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;

        let usage = parse_agy_usage_cli_output(json).expect("agy CLI JSON should parse");
        assert!((usage.weekly.percentage - 5.702138).abs() < 0.001);
        assert!((usage.session.percentage - 19.961464).abs() < 0.001);
        assert!(usage.weekly.resets_at.is_some());
        assert!(usage.session.resets_at.is_some());
    }

    #[test]
    fn agy_cli_failure_distinguishes_sign_in_from_transient_errors() {
        assert_eq!(
            classify_agy_cli_failure("Error: Please sign in to view account usage."),
            PollError::AuthRequired
        );
        assert_eq!(
            classify_agy_cli_failure("transient rpc error: deadline exceeded"),
            PollError::NetworkUnavailable
        );
        assert_eq!(
            classify_agy_cli_failure("HTTP 429 rate limit exceeded"),
            PollError::RateLimited(None)
        );
        // Transient/internal error messages must NOT lock Antigravity in auth-paused mode.
        assert_eq!(
            classify_agy_cli_failure("warning: unauthorized cache entry refreshed; sqlite busy"),
            PollError::RequestFailed
        );
    }

    #[test]
    fn antigravity_summary_prefers_gemini_group() {
        let response: AntigravityQuotaSummaryResponse = serde_json::from_str(
            r#"{
                "groups": [
                    {
                        "displayName": "Claude and GPT models",
                        "buckets": [
                            {
                                "bucketId": "3p-weekly",
                                "window": "weekly",
                                "resetTime": "2026-06-20T18:32:02Z",
                                "remainingFraction": 1
                            },
                            {
                                "bucketId": "3p-5h",
                                "window": "5h",
                                "resetTime": "2026-06-13T23:32:02Z",
                                "remainingFraction": 1
                            }
                        ]
                    },
                    {
                        "displayName": "Gemini Models",
                        "description": "Models within this group: Gemini Flash, Gemini Pro",
                        "buckets": [
                            {
                                "bucketId": "gemini-weekly",
                                "displayName": "Weekly Limit",
                                "window": "weekly",
                                "resetTime": "2026-06-20T17:08:54Z",
                                "remainingFraction": 0.99304295
                            },
                            {
                                "bucketId": "gemini-5h",
                                "displayName": "Five Hour Limit",
                                "window": "5h",
                                "resetTime": "2026-06-13T22:08:54Z",
                                "remainingFraction": 0.9582575
                            }
                        ]
                    }
                ]
            }"#,
        )
        .expect("summary response should deserialize");

        let usage =
            antigravity_usage_from_summary(response).expect("Gemini quota should be selected");

        assert!((usage.weekly.percentage - 0.695705).abs() < 0.000001);
        assert!((usage.session.percentage - 4.17425).abs() < 0.000001);
        assert!(usage.weekly.resets_at.is_some());
        assert!(usage.session.resets_at.is_some());
    }

    #[test]
    fn codex_response_formats_remaining_for_both_windows_in_every_language() {
        use crate::localization::LanguageId;
        for (used_session, expected_session, used_weekly, expected_weekly) in [
            (0.0, 100, 0.0, 100),
            (50.0, 50, 56.0, 44),
            (56.0, 44, 88.0, 12),
            (100.0, 0, 100.0, 0),
        ] {
            let response: CodexUsageResponse = serde_json::from_value(serde_json::json!({
                "rate_limit": {
                    "primary_window": { "used_percent": used_session, "limit_window_seconds": 18000, "reset_at": 1784500338i64 },
                    "secondary_window": { "used_percent": used_weekly, "limit_window_seconds": 604800, "reset_at": 1785000000i64 }
                }
            })).unwrap();
            let usage = codex_usage_from_response(response).unwrap();
            // Raw usage semantics stay intact for adaptive polling and alerts.
            assert_eq!(usage.session.percentage, used_session);
            assert_eq!(usage.weekly.percentage, used_weekly);
            for language in LanguageId::ALL {
                let local_reset_time = language == LanguageId::SimplifiedChinese;
                let session = format_codex_line(
                    &usage.session,
                    language.strings(),
                    local_reset_time,
                    UsageWindowKind::Session,
                );
                let weekly = format_codex_line(
                    &usage.weekly,
                    language.strings(),
                    local_reset_time,
                    UsageWindowKind::Weekly,
                );
                assert_eq!(
                    session.split('%').next().unwrap(),
                    expected_session.to_string(),
                    "{language:?}: {session}"
                );
                assert_eq!(
                    weekly.split('%').next().unwrap(),
                    expected_weekly.to_string(),
                    "{language:?}: {weekly}"
                );
                assert_eq!(
                    format_codex_line(
                        &UsageSection::default(),
                        language.strings(),
                        local_reset_time,
                        UsageWindowKind::Weekly
                    ),
                    "--"
                );
            }
        }
    }
}
