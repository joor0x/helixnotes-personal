//! Google sign-in for a desktop app: the system browser asks for consent and hands the
//! authorization code back to a one-shot listener on the loopback interface (with PKCE).
use std::time::Duration;

use base64::Engine;
use sha2::{Digest, Sha256};
use tauri::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::api;

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Only calendars this app creates: it can neither read nor change the user's other calendars.
const SCOPE: &str = "https://www.googleapis.com/auth/calendar.app.created";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

fn random_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn consent_url(client_id: &str, redirect_uri: &str, state: &str, verifier: &str) -> String {
    let mut url = Url::parse(AUTH_URL).expect("valid constant URL");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", SCOPE)
        .append_pair("state", state)
        .append_pair("code_challenge", &challenge(verifier))
        .append_pair("code_challenge_method", "S256")
        // A refresh token is only issued with offline access and an explicit consent.
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent");
    url.into()
}

/// What the browser's redirect says: the code, a refusal, or a request that is not the redirect.
#[derive(Debug, PartialEq, Eq)]
enum Redirect {
    Code(String),
    Denied(String),
    Unrelated,
}

/// Read the redirect from the first line of an HTTP request (`GET /?code=…&state=… HTTP/1.1`).
fn parse_redirect(request: &str, expected_state: &str) -> Redirect {
    let Some(target) = request.split_whitespace().nth(1) else {
        return Redirect::Unrelated;
    };
    let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        return Redirect::Unrelated;
    };
    let param = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if url.path() != "/" || param("state").as_deref() != Some(expected_state) {
        return Redirect::Unrelated;
    }
    match (param("code"), param("error")) {
        (Some(code), _) if !code.is_empty() => Redirect::Code(code),
        (_, Some(error)) => Redirect::Denied(error),
        _ => Redirect::Unrelated,
    }
}

async fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>HelixNotes</title>\
         <body style=\"font-family:sans-serif;margin:3em\"><p>{message}</p></body>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let mut buffer = vec![0u8; 8192];
        let read =
            match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buffer)).await {
                Ok(Ok(read)) => read,
                _ => continue,
            };
        let request = String::from_utf8_lossy(&buffer[..read]);
        match parse_redirect(request.lines().next().unwrap_or_default(), state) {
            Redirect::Code(code) => {
                respond(
                    &mut stream,
                    "200 OK",
                    "HelixNotes is connected to Google Calendar. You can close this tab.",
                )
                .await;
                return Ok(code);
            }
            Redirect::Denied(error) => {
                respond(
                    &mut stream,
                    "200 OK",
                    "Google Calendar was not connected. You can close this tab.",
                )
                .await;
                return Err(format!("Google sign-in was not completed: {error}"));
            }
            // Browsers also ask for a favicon; anything else is not ours to answer.
            Redirect::Unrelated => respond(&mut stream, "404 Not Found", "Not found.").await,
        }
    }
}

/// Run the consent flow in the system browser and return the refresh token.
pub async fn authorize(client_id: &str, client_secret: &str) -> Result<String, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| format!("Could not listen for the Google sign-in: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}");
    let (state, verifier) = (random_token(), random_token());
    crate::commands::open_url_with_system(&consent_url(
        client_id,
        &redirect_uri,
        &state,
        &verifier,
    ))?;
    let code = tokio::time::timeout(SIGN_IN_TIMEOUT, wait_for_code(&listener, &state))
        .await
        .map_err(|_| "Timed out waiting for the Google sign-in".to_string())??;
    api::exchange_code(client_id, client_secret, &code, &verifier, &redirect_uri)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_url_carries_the_pkce_challenge_and_offline_access() {
        let url = Url::parse(&consent_url(
            "id",
            "http://127.0.0.1:4000",
            "st",
            "verifier",
        ))
        .unwrap();
        let get = |name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
                .unwrap()
        };
        assert_eq!(get("client_id"), "id");
        assert_eq!(get("redirect_uri"), "http://127.0.0.1:4000");
        assert_eq!(get("scope"), SCOPE);
        assert_eq!(get("access_type"), "offline");
        assert_eq!(get("code_challenge_method"), "S256");
        // RFC 7636 appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(!get("code_challenge").is_empty());
    }

    #[test]
    fn redirect_is_only_accepted_with_the_expected_state() {
        assert_eq!(
            parse_redirect("GET /?state=st&code=4%2Fabc&scope=x HTTP/1.1", "st"),
            Redirect::Code("4/abc".into())
        );
        assert_eq!(
            parse_redirect("GET /?state=other&code=abc HTTP/1.1", "st"),
            Redirect::Unrelated
        );
        assert_eq!(
            parse_redirect("GET /?error=access_denied&state=st HTTP/1.1", "st"),
            Redirect::Denied("access_denied".into())
        );
        assert_eq!(
            parse_redirect("GET /favicon.ico HTTP/1.1", "st"),
            Redirect::Unrelated
        );
        assert_eq!(parse_redirect("", "st"), Redirect::Unrelated);
    }

    #[test]
    fn random_tokens_fit_the_pkce_verifier_length() {
        let token = random_token();
        assert_eq!(token.len(), 64);
        assert_ne!(token, random_token());
    }
}
