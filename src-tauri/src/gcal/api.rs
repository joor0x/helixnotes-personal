//! The few Google Calendar and OAuth token calls the bridge needs.
use std::fmt;
use std::time::Duration;

use serde_json::{json, Value};

const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";
const BASE: &str = "https://www.googleapis.com/calendar/v3";
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum Error {
    /// Google no longer accepts the stored authorization.
    Auth(String),
    NotFound,
    Conflict,
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth(message) => write!(f, "Google rejected the authorization: {message}"),
            Self::NotFound => write!(f, "Not found in Google Calendar"),
            Self::Conflict => write!(f, "Already exists in Google Calendar"),
            Self::Other(message) => write!(f, "{message}"),
        }
    }
}

fn network(error: reqwest::Error) -> Error {
    // The URL of a failed request can carry identifiers; the cause is enough.
    Error::Other(format!("Could not reach Google: {}", error.without_url()))
}

fn http() -> Result<reqwest::Client, Error> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(network)
}

/// The human-readable reason in a Google error body.
fn error_message(body: &Value) -> String {
    let error = &body["error"];
    error["message"]
        .as_str()
        .or(body["error_description"].as_str())
        .or(error.as_str())
        .unwrap_or("unknown error")
        .to_string()
}

/// POST to the token endpoint. `invalid_grant` and `invalid_client` mean the authorization
/// itself is no longer usable.
async fn token_request(params: &[(&str, &str)]) -> Result<Value, Error> {
    let response = http()?
        .post(TOKEN_URL)
        .form(params)
        .send()
        .await
        .map_err(network)?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if status.is_success() {
        return Ok(body);
    }
    let message = error_message(&body);
    match body["error"].as_str() {
        Some("invalid_grant" | "invalid_client" | "unauthorized_client") => {
            Err(Error::Auth(message))
        }
        _ => Err(Error::Other(format!("Google sign-in failed: {message}"))),
    }
}

/// Trade an authorization code for a refresh token.
pub async fn exchange_code(
    client_id: &str,
    client_secret: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<String, Error> {
    let body = token_request(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
    ])
    .await?;
    body["refresh_token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| Error::Other("Google did not return a refresh token".into()))
}

/// Best effort: a token that cannot be revoked now is still forgotten locally.
pub async fn revoke(refresh_token: &str) {
    if let Ok(client) = http() {
        let _ = client
            .post(REVOKE_URL)
            .form(&[("token", refresh_token)])
            .send()
            .await;
    }
}

pub struct Client {
    http: reqwest::Client,
    access_token: String,
}

impl Client {
    /// A client holding a fresh access token.
    pub async fn connect(
        client_id: &str,
        client_secret: &str,
        refresh_token: &str,
    ) -> Result<Self, Error> {
        let body = token_request(&[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("refresh_token", refresh_token),
        ])
        .await?;
        let access_token = body["access_token"]
            .as_str()
            .ok_or_else(|| Error::Other("Google did not return an access token".into()))?
            .to_string();
        Ok(Self {
            http: http()?,
            access_token,
        })
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, Error> {
        let response = request
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(body);
        }
        match status.as_u16() {
            401 => Err(Error::Auth(error_message(&body))),
            404 | 410 => Err(Error::NotFound),
            409 => Err(Error::Conflict),
            code => Err(Error::Other(format!(
                "Google Calendar error {code}: {}",
                error_message(&body)
            ))),
        }
    }

    fn events_url(calendar: &str) -> String {
        format!("{BASE}/calendars/{}/events", urlencoding::encode(calendar))
    }

    /// Create a secondary calendar and return its id.
    pub async fn create_calendar(&self, name: &str) -> Result<String, Error> {
        let body = self
            .send(
                self.http
                    .post(format!("{BASE}/calendars"))
                    .json(&json!({ "summary": name })),
            )
            .await?;
        body["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Error::Other("Google did not return the new calendar".into()))
    }

    /// Create the event, or bring it back when its id was used before: Google keeps the ids
    /// of deleted events reserved, so a task that returns unchanged revives its old event.
    pub async fn put_event(&self, calendar: &str, event: &Value) -> Result<(), Error> {
        let url = Self::events_url(calendar);
        match self.send(self.http.post(&url).json(event)).await {
            Err(Error::Conflict) => {
                let id = event["id"].as_str().unwrap_or_default();
                self.send(self.http.put(format!("{url}/{id}")).json(event))
                    .await
                    .map(|_| ())
            }
            other => other.map(|_| ()),
        }
    }

    /// Delete an event. One that is already gone counts as deleted.
    pub async fn delete_event(&self, calendar: &str, event_id: &str) -> Result<(), Error> {
        let url = format!(
            "{}/{}",
            Self::events_url(calendar),
            urlencoding::encode(event_id)
        );
        match self.send(self.http.delete(url)).await {
            Ok(_) | Err(Error::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Every event of a calendar: recurring events come once, as their series.
    pub async fn list_events(&self, calendar: &str) -> Result<Vec<Value>, Error> {
        let url = Self::events_url(calendar);
        let mut events = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut request = self
                .http
                .get(&url)
                .query(&[("maxResults", "250"), ("singleEvents", "false")]);
            if let Some(token) = &page {
                request = request.query(&[("pageToken", token)]);
            }
            let mut body = self.send(request).await?;
            if let Some(items) = body["items"].as_array_mut() {
                events.append(items);
            }
            match body["nextPageToken"].as_str() {
                Some(token) => page = Some(token.to_string()),
                None => return Ok(events),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_messages_come_from_either_google_error_shape() {
        let api = json!({ "error": { "code": 403, "message": "Rate limit" } });
        let oauth = json!({ "error": "invalid_grant", "error_description": "Token revoked" });
        let bare = json!({ "error": "invalid_client" });
        assert_eq!(error_message(&api), "Rate limit");
        assert_eq!(error_message(&oauth), "Token revoked");
        assert_eq!(error_message(&bare), "invalid_client");
        assert_eq!(error_message(&Value::Null), "unknown error");
    }

    #[test]
    fn calendar_ids_are_escaped_in_urls() {
        assert_eq!(
            Client::events_url("abc@group.calendar.google.com"),
            "https://www.googleapis.com/calendar/v3/calendars/abc%40group.calendar.google.com/events"
        );
    }
}
