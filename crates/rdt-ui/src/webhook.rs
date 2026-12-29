//! One JSON message to a webhook: the target of `RDT_WEBHOOK_URL`, and those of `diagnostics::alerts`,
//! which decides what is sent and when. `text` is what Slack, Mattermost and Teams workflows show;
//! `alerts` carries the details.

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use serde_json::{json, Value};

use crate::diagnostics::alerts::plain;
use crate::{blocking, ApiError, AppState};

/// An https URL that also survives a `.env` file unquoted. The address holds a secret, so http only
/// goes to a receiver on this computer.
pub(crate) fn valid_url(url: &str) -> bool {
    url.len() <= 2048
        && url.bytes().all(|b| b.is_ascii_graphic() && !b"\"'`\\$#".contains(&b))
        && url
            .parse::<ureq::http::Uri>()
            .is_ok_and(|uri| match (uri.scheme_str(), uri.host()) {
                (Some("https"), Some(host)) => !host.is_empty(),
                (Some("http"), Some(host)) => crate::users::caller::is_loopback_host(host),
                _ => false,
            })
}

/// The address without its secret path.
pub(crate) fn host(url: &str) -> String {
    url.parse::<ureq::http::Uri>()
        .ok()
        .and_then(|uri| uri.host().map(str::to_string))
        .unwrap_or_default()
}

pub(crate) fn send(url: &str, body: &Value) -> Result<(), String> {
    // The URL is a secret: errors name its host only.
    let response = ureq::post(url)
        .config()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|error| match error {
            ureq::Error::Timeout(_) => format!("{} did not answer in 10 seconds", host(url)),
            _ => format!("cannot reach {}", host(url)),
        })?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("{} answered {}", host(url), response.status()))
    }
}

/// The name an operator knows the share by.
pub(crate) fn share_name(state: &AppState) -> String {
    crate::shares::short_name(&state.share.display_root())
}

pub(crate) async fn test(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let url = state.webhook.clone().filter(|url| valid_url(url)).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "no webhook is active: set RDT_WEBHOOK_URL and restart the server",
        )
    })?;
    let body = json!({ "text": format!("RDT {}: test message", plain(&share_name(&state))), "alerts": [] });
    blocking(move || send(&url, &body).map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_http_urls_are_accepted() {
        assert!(valid_url("https://hooks.example.com/services/T0/B0/x?sig=a%2Fb&v=1"));
        assert!(valid_url("http://127.0.0.1:9000/hook"));
        for bad in [
            "",
            "ftp://x/y",
            "http://hooks.example.com/x",
            "https://",
            "hooks.example.com/x",
            "https://x/a b",
            "https://x/$HOME",
            "https://x/#a",
        ] {
            assert!(!valid_url(bad), "{bad}");
        }
        assert_eq!(host("https://hooks.example.com/services/secret"), "hooks.example.com");
    }

    #[test]
    fn sends_json_and_treats_other_answers_as_failures() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook/secret", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for answer in ["204 No Content", "302 Found\r\nLocation: http://127.0.0.1:1/"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut text = String::new();
                let mut buffer = [0; 4096];
                while !text.contains("\"text\"") {
                    let read = stream.read(&mut buffer).unwrap();
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                }
                seen.push(text);
                write!(
                    stream,
                    "HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
            seen
        });
        let body = json!({ "text": "hello" });
        assert_eq!(send(&url, &body), Ok(()));
        let error = send(&url, &body).unwrap_err();
        assert!(error.contains("302") && !error.contains("secret"), "{error}");
        assert!(server.join().unwrap()[0].contains("{\"text\":\"hello\"}"));
    }
}
