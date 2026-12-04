//! Tauri commands for SSH vaults.

use super::remote_path;
use super::sftp::{self, ConnectError, ConnectRequest, ConnectionStatus};
use crate::state::AppState;
use crate::types::AppConfig;
use std::path::Path;
use std::sync::OnceLock;
use tauri::{AppHandle, Emitter, State};

/// Event carrying a [`ConnectionStatus`] whenever a connection changes state.
pub const STATUS_EVENT: &str = "ssh-connection-status";

static PRIVATE_WEBVIEW: OnceLock<bool> = OnceLock::new();

/// Records, once at startup, whether this run's windows keep their web data in memory only.
pub fn set_private_webview(active: bool) {
    let _ = PRIVATE_WEBVIEW.set(active);
}

/// True when the webview was started without a profile on disk. SSH vaults require it.
pub fn private_webview() -> bool {
    PRIVATE_WEBVIEW.get().copied().unwrap_or(false)
}

/// Forwards connection state changes to every window.
pub fn install_status_events(app: &AppHandle) {
    let app = app.clone();
    sftp::set_status_listener(move |status| {
        let _ = app.emit(STATUS_EVENT, &status);
    });
}

/// Refuses to show remote content in a webview that stores its data on disk.
pub fn ensure_private_webview(path: &Path) -> Result<(), String> {
    if remote_path::is_remote(path) && !private_webview() {
        return Err(
            "SSH vaults need private mode. Restart HelixNotes in private mode to open them."
                .to_string(),
        );
    }
    Ok(())
}

pub fn has_remote_vault(config: &AppConfig) -> bool {
    config
        .vaults
        .iter()
        .map(|vault| vault.path.as_str())
        .chain(config.active_vault.as_deref())
        .any(|path| remote_path::is_remote(Path::new(path)))
}

/// Closes the connections no configured vault uses any more.
pub fn release_unused_sessions(config: &AppConfig) {
    let used: Vec<remote_path::Authority> = config
        .vaults
        .iter()
        .map(|vault| vault.path.as_str())
        .chain(config.active_vault.as_deref())
        .filter_map(|path| remote_path::split(Path::new(path)))
        .map(|(authority, _)| authority)
        .collect();
    sftp::retain_sessions(|authority| used.contains(authority));
}

/// Connects to a server (or reuses its live connection) and returns the vault's path for
/// `open_vault`. The secrets stay in memory, for reconnections, until the vault is forgotten or
/// the app exits.
#[tauri::command]
pub async fn ssh_connect(
    uri: String,
    password: Option<String>,
    trust_fingerprint: Option<String>,
) -> Result<String, ConnectError> {
    if !private_webview() {
        return Err(ConnectError::PrivateModeRequired {
            message: "SSH vaults need private mode, so that nothing from the vault is stored on this computer.".into(),
        });
    }
    tauri::async_runtime::spawn_blocking(move || {
        let target = remote_path::parse_ssh_uri(&uri)?;
        let root = sftp::connect(ConnectRequest {
            target,
            password: password.filter(|password| !password.is_empty()),
            trust_fingerprint,
        })?;
        Ok(root.to_string_lossy().into_owned())
    })
    .await
    .map_err(|error| ConnectError::from(error.to_string()))?
}

#[tauri::command]
pub fn ssh_connection_statuses() -> Vec<ConnectionStatus> {
    sftp::statuses()
}

/// Whether this run can open SSH vaults.
#[tauri::command]
pub fn ssh_private_mode() -> bool {
    private_webview()
}

/// Turns private mode on for the next start and restarts the app. The interface saves open
/// notes before calling this.
#[tauri::command]
pub fn enable_ssh_private_mode(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut config = state.config.lock().map_err(|error| error.to_string())?;
        let mut next = config.clone();
        next.ssh_private_webview = true;
        crate::commands::save_app_config(&next)?;
        *config = next;
    }
    app.restart()
}

/// Returns to the normal webview profile on the next start. Refused while an SSH vault is
/// configured, since its content must never reach that profile.
#[tauri::command]
pub fn disable_ssh_private_mode(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut config = state.config.lock().map_err(|error| error.to_string())?;
        if has_remote_vault(&config) {
            return Err("Remove the SSH vaults from the list before leaving private mode.".into());
        }
        let mut next = config.clone();
        next.ssh_private_webview = false;
        crate::commands::save_app_config(&next)?;
        *config = next;
    }
    app.restart()
}
