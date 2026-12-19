//! Google Calendar bridge. The vault stays the only source of truth:
//!
//! - **Publish** (vault → Google, one way): every open task with a due date becomes an event in
//!   a calendar this app creates. The calendar is regenerated from the vault, never read back.
//! - **Import** (Google → vault, once per event): events that someone else (an assistant, for
//!   example) adds to a second calendar become tasks in the vault's task inbox and leave that
//!   calendar. From then on they are ordinary tasks.
//!
//! Settings, the authorization and the list of published events live in a private file next to
//! the app configuration, on this device only: one device per vault should run the bridge.
mod api;
mod oauth;
mod plan;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::state::AppState;
use crate::types::TaskItem;

const PUBLISH_CALENDAR: &str = "HelixNotes";
const INBOX_CALENDAR: &str = "HelixNotes Inbox";
const DEFAULT_TAG: &str = "cal";
const FIRST_RUN_DELAY: Duration = Duration::from_secs(30);
const INTERVAL: Duration = Duration::from_secs(300);

/// One sync at a time, whether the scheduler or the user starts it.
static RUN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// One sign-in at a time.
static CONNECTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Serializes read-modify-write cycles on the store file.
static STORE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn default_tag() -> String {
    DEFAULT_TAG.to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    client_secret: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    enabled: bool,
    /// The vault whose tasks are published. The bridge is idle while another vault is open.
    #[serde(default)]
    vault: Option<String>,
    /// Only tasks with this tag are published. Empty publishes every task with a due date.
    #[serde(default = "default_tag")]
    tag: String,
    #[serde(default = "default_true")]
    import: bool,
    #[serde(default)]
    publish_calendar: Option<String>,
    #[serde(default)]
    inbox_calendar: Option<String>,
    /// Ids of the events currently in the publish calendar.
    #[serde(default)]
    events: BTreeSet<String>,
    /// Inbox events already written to the vault whose removal is not confirmed yet.
    #[serde(default)]
    imported: BTreeSet<String>,
    #[serde(default)]
    last_sync: Option<String>,
    #[serde(default)]
    last_error: Option<String>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            client_id: String::new(),
            client_secret: String::new(),
            refresh_token: None,
            enabled: false,
            vault: None,
            tag: default_tag(),
            import: true,
            publish_calendar: None,
            inbox_calendar: None,
            events: BTreeSet::new(),
            imported: BTreeSet::new(),
            last_sync: None,
            last_error: None,
        }
    }
}

/// What the settings screen shows. It never carries the client secret or a token.
#[derive(Clone, Debug, Serialize)]
pub struct Status {
    client_id: String,
    has_secret: bool,
    connected: bool,
    enabled: bool,
    vault: Option<String>,
    tag: String,
    import: bool,
    published: usize,
    last_sync: Option<String>,
    last_error: Option<String>,
}

impl From<&Store> for Status {
    fn from(store: &Store) -> Self {
        Self {
            client_id: store.client_id.clone(),
            has_secret: !store.client_secret.is_empty(),
            connected: store.refresh_token.is_some(),
            enabled: store.enabled,
            vault: store.vault.clone(),
            tag: store.tag.clone(),
            import: store.import,
            published: store.events.len(),
            last_sync: store.last_sync.clone(),
            last_error: store.last_error.clone(),
        }
    }
}

fn store_path() -> Result<PathBuf, String> {
    crate::commands::app_config_path()?
        .parent()
        .map(|dir| dir.join("google-calendar.json"))
        .ok_or_else(|| "Config directory not available".to_string())
}

fn read_store(path: &std::path::Path) -> Result<Store, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw)
            .map_err(|e| format!("The Google Calendar settings file is damaged: {e}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(error) => Err(error.to_string()),
    }
}

fn load() -> Result<Store, String> {
    let _guard = STORE.lock();
    read_store(&store_path()?)
}

/// Change the stored state. Each change re-reads the file, so a long sync never writes back
/// settings the user changed in the meantime.
fn update<R>(change: impl FnOnce(&mut Store) -> R) -> Result<(R, Store), String> {
    let _guard = STORE.lock();
    let path = store_path()?;
    let mut store = read_store(&path)?;
    let result = change(&mut store);
    let json = serde_json::to_vec_pretty(&store).map_err(|e| e.to_string())?;
    crate::commands::write_private_file(&path, &json)?;
    Ok((result, store))
}

fn active_vault(app: &AppHandle) -> Result<Option<String>, String> {
    let state = app.state::<AppState>();
    let config = state.config.lock().map_err(|e| e.to_string())?;
    Ok(config.active_vault.clone())
}

/// Tasks of every note in the vault. Unchanged notes are not read again between syncs.
fn scan_tasks(vault: &str) -> Vec<TaskItem> {
    type Cache = HashMap<PathBuf, (SystemTime, u64, Vec<TaskItem>)>;
    static CACHE: parking_lot::Mutex<Option<(String, Cache)>> = parking_lot::Mutex::new(None);

    let mut guard = CACHE.lock();
    let mut previous = match guard.take() {
        Some((cached_vault, cache)) if cached_vault == vault => cache,
        _ => Cache::new(),
    };
    let files = crate::commands::vault_markdown_files(vault);
    let mut next = Cache::with_capacity(files.len());
    for path in files {
        let Ok(meta) = crate::vfs::fs::metadata(&path) else {
            continue;
        };
        let (mtime, size) = (
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            meta.len(),
        );
        let entry = match previous.remove(&path) {
            Some(cached) if cached.0 == mtime && cached.1 == size => cached,
            _ => {
                let tasks = crate::vfs::fs::read_to_string(&path)
                    .map(|raw| {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let (meta, body) = crate::vault::frontmatter::parse_note(&raw, &name);
                        crate::commands::parse_note_tasks(
                            &path.to_string_lossy(),
                            &meta.title,
                            &body,
                            &meta.tags,
                        )
                        .into_iter()
                        .filter(|task| task.due.is_some() && !task.completed)
                        .collect()
                    })
                    .unwrap_or_default();
                (mtime, size, tasks)
            }
        };
        next.insert(path, entry);
    }
    let tasks = next
        .values()
        .flat_map(|(_, _, tasks)| tasks.iter().cloned())
        .collect();
    *guard = Some((vault.to_string(), next));
    tasks
}

/// The calendar id stored by `get`, creating the calendar when there is none yet.
async fn ensure_calendar(
    client: &api::Client,
    existing: Option<String>,
    name: &str,
    remember: fn(&mut Store, String),
) -> Result<String, String> {
    if let Some(id) = existing {
        return Ok(id);
    }
    let id = client
        .create_calendar(name)
        .await
        .map_err(|e| e.to_string())?;
    let stored = id.clone();
    update(move |store| remember(store, stored))?;
    Ok(id)
}

/// Move the events of the inbox calendar into the vault's task inbox.
async fn import_events(
    app: &AppHandle,
    client: &api::Client,
    store: &Store,
    vault: &str,
) -> Result<(), String> {
    let calendar = ensure_calendar(
        client,
        store.inbox_calendar.clone(),
        INBOX_CALENDAR,
        |store, id| {
            store.inbox_calendar = Some(id);
            store.imported.clear();
        },
    )
    .await?;
    let events = match client.list_events(&calendar).await {
        Ok(events) => events,
        Err(api::Error::NotFound) => {
            update(|store| {
                store.inbox_calendar = None;
                store.imported.clear();
            })?;
            return Err(format!(
                "The “{INBOX_CALENDAR}” calendar no longer exists; the next sync creates it again"
            ));
        }
        Err(error) => return Err(error.to_string()),
    };
    let listed: HashSet<&str> = events.iter().filter_map(|e| e["id"].as_str()).collect();
    // Already in the vault, but still in the calendar: only the removal is left to do.
    let mut remove: Vec<String> = store
        .imported
        .iter()
        .filter(|id| listed.contains(id.as_str()))
        .cloned()
        .collect();
    let incoming: Vec<plan::Incoming> = events
        .iter()
        .filter(|event| {
            event["id"]
                .as_str()
                .is_some_and(|id| !store.imported.contains(id))
        })
        .filter_map(|event| plan::task_from_event(event, &store.tag))
        .collect();
    if !incoming.is_empty() {
        let texts: Vec<String> = incoming.iter().map(|task| task.text.clone()).collect();
        let state = app.state::<AppState>();
        crate::task_inbox::append_inbox_tasks(&state, vault, &texts).await?;
        // Recorded before the events are removed, so a failed removal never imports twice.
        let ids: Vec<String> = incoming.into_iter().map(|task| task.event_id).collect();
        update(|store| store.imported.extend(ids.iter().cloned()))?;
        remove.extend(ids);
    }
    let mut failure = None;
    let mut removed = Vec::new();
    for id in remove {
        match client.delete_event(&calendar, &id).await {
            Ok(()) => removed.push(id),
            Err(error) => {
                failure = Some(error.to_string());
                break;
            }
        }
    }
    let listed: HashSet<String> = listed.into_iter().map(str::to_string).collect();
    update(|store| {
        store
            .imported
            .retain(|id| listed.contains(id) && !removed.contains(id));
    })?;
    failure.map_or(Ok(()), Err)
}

/// Make the publish calendar match the vault's tasks.
async fn publish_tasks(client: &api::Client, store: &Store, vault: &str) -> Result<(), String> {
    let calendar = ensure_calendar(
        client,
        store.publish_calendar.clone(),
        PUBLISH_CALENDAR,
        |store, id| {
            store.publish_calendar = Some(id);
            store.events.clear();
        },
    )
    .await?;
    // A calendar created just now is empty, whatever an older store says.
    let mut published = if store.publish_calendar.is_some() {
        store.events.clone()
    } else {
        BTreeSet::new()
    };
    let scanned = vault.to_string();
    let tasks = tauri::async_runtime::spawn_blocking(move || scan_tasks(&scanned))
        .await
        .map_err(|e| e.to_string())?;
    let desired = plan::desired_events(vault, &tasks, &store.tag);

    let mut failure = None;
    let mut calendar_gone = false;
    let stale: Vec<String> = published
        .iter()
        .filter(|id| !desired.contains_key(*id))
        .cloned()
        .collect();
    for id in stale {
        match client.delete_event(&calendar, &id).await {
            Ok(()) => {
                published.remove(&id);
            }
            Err(error) => {
                failure = Some(error.to_string());
                break;
            }
        }
    }
    if failure.is_none() {
        for (id, event) in &desired {
            if published.contains(id) {
                continue;
            }
            match client.put_event(&calendar, event).await {
                Ok(()) => {
                    published.insert(id.clone());
                }
                Err(api::Error::NotFound) => {
                    calendar_gone = true;
                    failure = Some(format!(
                        "The “{PUBLISH_CALENDAR}” calendar no longer exists; the next sync creates it again"
                    ));
                    break;
                }
                Err(error) => {
                    failure = Some(error.to_string());
                    break;
                }
            }
        }
    }
    // Whatever was done before a failure is remembered, so the next sync continues from there.
    update(|store| {
        if calendar_gone {
            store.publish_calendar = None;
            store.events.clear();
        } else {
            store.events = published;
        }
    })?;
    failure.map_or(Ok(()), Err)
}

/// One sync. `Ok(false)` when there was nothing to do: the bridge is off, not connected, or
/// another vault is open.
async fn sync(app: &AppHandle) -> Result<bool, String> {
    let store = load()?;
    let (Some(refresh_token), Some(vault)) = (store.refresh_token.clone(), store.vault.clone())
    else {
        return Ok(false);
    };
    if !store.enabled || active_vault(app)?.as_deref() != Some(vault.as_str()) {
        return Ok(false);
    }
    if crate::vfs::is_remote(std::path::Path::new(&vault)) {
        return Err("Tasks of an SSH vault are not sent to Google Calendar".into());
    }
    let client =
        match api::Client::connect(&store.client_id, &store.client_secret, &refresh_token).await {
            Ok(client) => client,
            Err(error @ api::Error::Auth(_)) => {
                // The authorization was revoked or expired: only a new sign-in fixes it.
                update(|store| store.refresh_token = None)?;
                return Err(format!("{error}. Connect to Google again."));
            }
            Err(error) => return Err(error.to_string()),
        };
    // Imported first, so the new tasks are published in the same run.
    let imported = if store.import {
        import_events(app, &client, &store, &vault).await
    } else {
        Ok(())
    };
    publish_tasks(&client, &store, &vault).await?;
    imported.map(|()| true)
}

/// Sync and record the outcome for the settings screen.
async fn run(app: &AppHandle) -> Result<Status, String> {
    let _guard = RUN.lock().await;
    let outcome = sync(app).await;
    let (_, store) = update(|store| match &outcome {
        Ok(true) => {
            store.last_sync = Some(chrono::Local::now().to_rfc3339());
            store.last_error = None;
        }
        Ok(false) => {}
        Err(error) => store.last_error = Some(error.clone()),
    })?;
    outcome.map(|_| Status::from(&store))
}

/// Sync shortly after start and then every few minutes while the app runs (also in the tray).
pub fn spawn_scheduler(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_RUN_DELAY).await;
        loop {
            // Nothing is configured on most installs: do not even create the store file then.
            let configured = load().is_ok_and(|store| store.enabled);
            if configured {
                if let Err(error) = run(&app).await {
                    log::warn!("Google Calendar sync failed: {error}");
                }
            }
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

#[tauri::command]
pub fn gcal_status() -> Result<Status, String> {
    load().map(|store| Status::from(&store))
}

/// Save the settings. `client_secret` is only replaced when one is given. Turning the bridge
/// on binds it to the vault that is open now.
#[tauri::command]
pub fn gcal_set_settings(
    app: AppHandle,
    client_id: String,
    client_secret: Option<String>,
    tag: String,
    import: bool,
    enabled: bool,
) -> Result<Status, String> {
    let tag = plan::normalize_tag(&tag)?;
    let client_id = client_id.trim().to_string();
    let client_secret = client_secret
        .map(|secret| secret.trim().to_string())
        .filter(|secret| !secret.is_empty());
    let vault = active_vault(&app)?;
    if enabled {
        let vault = vault.as_deref().ok_or("No active vault")?;
        if crate::vfs::is_remote(std::path::Path::new(vault)) {
            return Err("Tasks of an SSH vault are not sent to Google Calendar".into());
        }
    }
    let (result, store) = update(|store| {
        // An authorization belongs to the client that asked for it.
        let secret_changed = client_secret
            .as_deref()
            .is_some_and(|secret| secret != store.client_secret);
        if store.client_id != client_id || secret_changed {
            store.refresh_token = None;
        }
        store.client_id = client_id;
        if let Some(secret) = client_secret {
            store.client_secret = secret;
        }
        if enabled && store.refresh_token.is_none() {
            store.enabled = false;
            return Err("Connect to Google before turning the calendar on".to_string());
        }
        store.tag = tag;
        store.import = import;
        if enabled && !store.enabled {
            store.vault = vault;
            store.last_error = None;
        }
        store.enabled = enabled;
        Ok(())
    })?;
    result.map(|()| Status::from(&store))
}

/// Sign in to Google in the system browser. Returns once the user has answered (or gave up).
#[tauri::command]
pub async fn gcal_connect() -> Result<Status, String> {
    let _guard = CONNECTING
        .try_lock()
        .map_err(|_| "A Google sign-in is already in progress".to_string())?;
    let store = load()?;
    if store.client_id.is_empty() || store.client_secret.is_empty() {
        return Err("Enter the OAuth client ID and secret first".into());
    }
    let refresh_token = oauth::authorize(&store.client_id, &store.client_secret).await?;
    let (_, store) = update(|current| {
        // Only for the client that started the sign-in.
        if current.client_id == store.client_id {
            current.refresh_token = Some(refresh_token);
            current.last_error = None;
        }
    })?;
    Ok(Status::from(&store))
}

/// Forget the authorization (and revoke it at Google). The calendars and their events stay.
#[tauri::command]
pub async fn gcal_disconnect() -> Result<Status, String> {
    let (token, store) = update(|store| {
        store.enabled = false;
        store.last_error = None;
        store.refresh_token.take()
    })?;
    if let Some(token) = token {
        api::revoke(&token).await;
    }
    Ok(Status::from(&store))
}

#[tauri::command]
pub async fn gcal_sync_now(app: AppHandle) -> Result<Status, String> {
    let before = load()?;
    if !before.enabled {
        return Err("The Google Calendar bridge is turned off".into());
    }
    if active_vault(&app)? != before.vault {
        return Err(
            "The calendar belongs to another vault. Turn it off and on again to use this one."
                .into(),
        );
    }
    run(&app).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_store_is_the_default_and_a_damaged_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("google-calendar.json");
        let store = read_store(&path).unwrap();
        assert!(!store.enabled && store.import && store.tag == "cal");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(read_store(&path).is_err());
    }

    #[test]
    fn older_store_files_get_the_defaults_for_new_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("google-calendar.json");
        std::fs::write(&path, r#"{"client_id":"id","enabled":true}"#).unwrap();
        let store = read_store(&path).unwrap();
        assert_eq!(store.client_id, "id");
        assert!(store.enabled && store.import);
        assert_eq!(store.tag, "cal");
    }

    #[test]
    fn status_never_exposes_secrets() {
        let store = Store {
            client_id: "id".into(),
            client_secret: "s3cret".into(),
            refresh_token: Some("r3fresh".into()),
            events: BTreeSet::from(["a".to_string(), "b".to_string()]),
            ..Store::default()
        };
        let status = Status::from(&store);
        assert!(status.has_secret && status.connected);
        assert_eq!(status.published, 2);
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains("s3cret") && !json.contains("r3fresh"));
    }
}
