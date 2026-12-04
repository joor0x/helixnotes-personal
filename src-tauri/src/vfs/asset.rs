//! `ssh-asset://` — images and attachments of an SSH vault for the webview.
//!
//! The local `asset:` protocol reads from disk, which a remote vault does not have. This one
//! downloads the file over SFTP into memory and answers the request from there. Responses are
//! marked `no-store` so the webview keeps no copy.

use super::{fs, remote_path};
use crate::state::AppState;
use std::path::{Path, PathBuf};
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{AppHandle, Manager, Runtime};

pub const SCHEME: &str = "ssh-asset";

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                output.push(byte);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

/// The virtual path a request URI names. `convertFileSrc` encodes the whole path as one segment.
fn requested_path(uri_path: &str) -> Option<PathBuf> {
    let decoded = percent_decode(uri_path.strip_prefix('/').unwrap_or(uri_path));
    let path = PathBuf::from(decoded);
    let (authority, remote) = remote_path::split(&path)?;
    // Rebuilt from its parts, so `..` and stray separators are already resolved.
    Some(remote_path::to_virtual(&authority, &remote))
}

fn content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "json" => "application/json",
        "csv" => "text/csv; charset=utf-8",
        // Never hand markup to the webview as a document it would run.
        "txt" | "md" | "html" | "htm" | "xml" | "js" | "css" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `bytes=start-end` for a body of `len` bytes, as an inclusive range.
fn parse_range(value: &str, len: u64) -> Option<(u64, u64)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let range = match (start.trim(), end.trim()) {
        ("", suffix) => {
            let suffix: u64 = suffix.parse().ok()?;
            (len.saturating_sub(suffix), len - 1)
        }
        (start, "") => (start.parse().ok()?, len - 1),
        (start, end) => (start.parse().ok()?, end.parse::<u64>().ok()?.min(len - 1)),
    };
    (range.0 <= range.1 && range.0 < len).then_some(range)
}

/// The file must sit inside a vault the user configured, after resolving symlinks on the server.
fn authorize<R: Runtime>(app: &AppHandle<R>, path: &Path) -> Result<PathBuf, StatusCode> {
    let state = app.try_state::<AppState>().ok_or(StatusCode::FORBIDDEN)?;
    let roots: Vec<String> = {
        let config = state.config.lock().map_err(|_| StatusCode::FORBIDDEN)?;
        config
            .vaults
            .iter()
            .map(|vault| vault.path.clone())
            .chain(config.active_vault.clone())
            .filter(|root| remote_path::is_remote(Path::new(root)))
            .collect()
    };
    if !roots.iter().any(|root| path.starts_with(root)) {
        return Err(StatusCode::FORBIDDEN);
    }
    let resolved = fs::canonicalize(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        _ => StatusCode::BAD_GATEWAY,
    })?;
    let inside = roots.iter().any(|root| {
        fs::canonicalize(root).is_ok_and(|root| resolved.starts_with(&root) && resolved != root)
    });
    if inside {
        Ok(resolved)
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

fn empty(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Vec::new())
        .expect("valid empty response")
}

/// Answers one request. Blocks on the network, so it runs off the main thread.
pub fn respond<R: Runtime>(app: &AppHandle<R>, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let Some(path) = requested_path(request.uri().path()) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    let path = match authorize(app, &path) {
        Ok(path) => path,
        Err(status) => return empty(status),
    };
    let data = match fs::read(&path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return empty(StatusCode::NOT_FOUND)
        }
        Err(_) => return empty(StatusCode::BAD_GATEWAY),
    };
    let total = data.len() as u64;
    let builder = Response::builder()
        .header(header::CONTENT_TYPE, content_type(&path))
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header("X-Content-Type-Options", "nosniff");
    let range = request
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok());
    let response = match range {
        Some(range) => match parse_range(range, total) {
            Some((start, end)) => builder
                .status(StatusCode::PARTIAL_CONTENT)
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{end}/{total}"),
                )
                .body(data[start as usize..=end as usize].to_vec()),
            None => builder
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                .body(Vec::new()),
        },
        None => builder.status(StatusCode::OK).body(data),
    };
    response.unwrap_or_else(|_| empty(StatusCode::INTERNAL_SERVER_ERROR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_paths_decode_to_virtual_paths() {
        assert_eq!(
            requested_path(
                "/%2F__helix_ssh__%2Fjoor%40workstation%3A22%2Fsrv%2Fvault%2F.helixnotes%2Fattachments%2Ffoto%20a%C3%B1o.png"
            ),
            Some(PathBuf::from(
                "/__helix_ssh__/joor@workstation:22/srv/vault/.helixnotes/attachments/foto año.png"
            ))
        );
        // A Windows webview may hand back backslashes.
        assert_eq!(
            requested_path(
                r"/%2F__helix_ssh__%2Fjoor%40workstation%3A22%2Fsrv%2Fvault%5Cimg%5Ca.png"
            ),
            Some(PathBuf::from(
                "/__helix_ssh__/joor@workstation:22/srv/vault/img/a.png"
            ))
        );
    }

    #[test]
    fn local_and_escaping_paths_are_refused_or_contained() {
        assert_eq!(requested_path("/%2Fetc%2Fpasswd"), None);
        assert_eq!(requested_path("/C%3A%5CUsers%5Cjoor%5Csecret.txt"), None);
        assert_eq!(
            requested_path("/%2F__helix_ssh__%2Fjoor%40workstation%3A22%2Fsrv%2Fvault%2F..%2F..%2Fetc%2Fpasswd"),
            Some(PathBuf::from(
                "/__helix_ssh__/joor@workstation:22/etc/passwd"
            ))
        );
    }

    #[test]
    fn content_types_follow_the_extension() {
        assert_eq!(content_type(Path::new("a/B.PNG")), "image/png");
        assert_eq!(content_type(Path::new("doc.pdf")), "application/pdf");
        assert_eq!(
            content_type(Path::new("page.html")),
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            content_type(Path::new("unknown.bin")),
            "application/octet-stream"
        );
    }

    #[test]
    fn ranges_are_clamped_to_the_body() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=900-", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=0-5000", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=5-2", 1000), None);
        assert_eq!(parse_range("bytes=0-1,5-6", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
    }
}
