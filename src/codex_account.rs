//! Pinned Codex account for the widget.
//!
//! When `%APPDATA%\CodexUsage\codex-home.txt` holds a folder path, the widget
//! reads Codex usage only from `<folder>\auth.json`, whatever account the
//! Codex app itself is signed in to. That folder belongs to the widget, so the
//! widget also keeps its token fresh: it refreshes the OAuth token before it
//! gets old and after a 401, and writes the new tokens back to that file.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const PIN_FILE: &str = "codex-home.txt";
const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// Access tokens live about ten days; refresh well before that.
const REFRESH_AFTER: Duration = Duration::from_secs(5 * 24 * 60 * 60);

fn pin_file_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("CodexUsage").join(PIN_FILE))
}

/// The pinned Codex home folder, if one is configured and exists.
pub fn pinned_home() -> Option<PathBuf> {
    let content = std::fs::read_to_string(pin_file_path()?).ok()?;
    parse_pin(&content).filter(|path| path.is_dir())
}

fn parse_pin(content: &str) -> Option<PathBuf> {
    let line = content
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))?;
    Some(PathBuf::from(line.trim_matches('"')))
}

/// True when the token file has not been rewritten for a while.
pub fn needs_refresh(auth_path: &Path) -> bool {
    std::fs::metadata(auth_path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age >= REFRESH_AFTER)
}

/// Exchange the refresh token for new tokens and save them. Returns true on success.
pub fn refresh(auth_path: &Path) -> bool {
    match try_refresh(auth_path) {
        Ok(()) => {
            crate::diagnose::log("refreshed pinned Codex account token");
            true
        }
        Err(error) => {
            crate::diagnose::log(format!("pinned Codex token refresh failed: {error}"));
            false
        }
    }
}

fn try_refresh(auth_path: &Path) -> Result<(), String> {
    let content = std::fs::read_to_string(auth_path).map_err(|e| e.to_string())?;
    let mut auth: serde_json::Value = serde_json::from_str(&content).map_err(|e| e.to_string())?;
    let refresh_token = auth["tokens"]["refresh_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or("no refresh token")?
        .to_string();

    let response: serde_json::Value = ureq::post(TOKEN_URL)
        .timeout(Duration::from_secs(20))
        .send_json(serde_json::json!({
            "client_id": CLIENT_ID,
            "grant_type": "refresh_token",
            "refresh_token": refresh_token,
            "scope": "openid profile email",
        }))
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;

    let tokens = auth["tokens"].as_object_mut().ok_or("no tokens object")?;
    let mut updated = false;
    for key in ["access_token", "id_token", "refresh_token"] {
        if let Some(value) = response[key].as_str().filter(|value| !value.is_empty()) {
            tokens.insert(key.to_string(), serde_json::Value::String(value.to_string()));
            updated |= key == "access_token";
        }
    }
    if !updated {
        return Err("response has no access token".into());
    }
    if let Some(stamp) = httpdate_to_rfc3339(SystemTime::now()) {
        auth["last_refresh"] = serde_json::Value::String(stamp);
    }

    let text = serde_json::to_string_pretty(&auth).map_err(|e| e.to_string())?;
    let tmp = auth_path.with_extension("json.widget-tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, auth_path).map_err(|e| e.to_string())
}

/// RFC 3339 UTC timestamp, built from the HTTP date to avoid a date crate.
fn httpdate_to_rfc3339(time: SystemTime) -> Option<String> {
    // "Thu, 03 Dec 2026 21:56:34 GMT"
    let http = httpdate::fmt_http_date(time);
    let parts: Vec<&str> = http.split_whitespace().collect();
    let month = match *parts.get(2)? {
        "Jan" => 1, "Feb" => 2, "Mar" => 3, "Apr" => 4, "May" => 5, "Jun" => 6,
        "Jul" => 7, "Aug" => 8, "Sep" => 9, "Oct" => 10, "Nov" => 11, "Dec" => 12,
        _ => return None,
    };
    Some(format!("{}-{:02}-{}T{}Z", parts.get(3)?, month, parts.get(1)?, parts.get(4)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_takes_first_real_line_without_quotes_or_bom() {
        let pin = parse_pin("\u{feff}# comment\n\n  \"C:\\acct 2\"  \n");
        assert_eq!(pin, Some(PathBuf::from("C:\\acct 2")));
        assert_eq!(parse_pin("  \n# only comment"), None);
    }

    #[test]
    fn timestamp_is_rfc3339() {
        let stamp = httpdate_to_rfc3339(SystemTime::UNIX_EPOCH + Duration::from_secs(86_400 * 31))
            .unwrap();
        assert_eq!(stamp, "1970-02-01T00:00:00Z");
    }
}
