//! Quick-added tasks go to one note per vault, the task inbox: `Inbox.md` at the vault root
//! unless the vault names another note. The note is created the first time it is needed.

use crate::vfs::VfsPathExt;
use std::path::Path;

use tauri::State;

use crate::state::AppState;
use crate::types::NoteContent;
use crate::vault::operations;

const DEFAULT_INBOX: &str = "Inbox.md";

/// A vault-relative note path with forward slashes and a `.md` extension. `None` for paths
/// that leave the vault, are hidden or name no note.
pub fn normalize_inbox(note: &str) -> Option<String> {
    let mut path = crate::git_sync::normalize_folder(note.trim())?;
    if path.split('/').any(|part| part.starts_with('.')) {
        return None;
    }
    if !path.to_lowercase().ends_with(".md") {
        path.push_str(".md");
    }
    let name = path.rsplit('/').next()?;
    (name.len() > ".md".len()).then_some(path)
}

/// The body with one more open task at the end.
pub fn append_task(body: &str, text: &str) -> Result<String, String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err("The task is empty".to_string());
    }
    let existing = body.trim_end();
    Ok(if existing.trim().is_empty() {
        format!("- [ ] {text}\n")
    } else {
        format!("{existing}\n- [ ] {text}\n")
    })
}

/// The inbox note of a vault, created (with its folder) when missing. Returns its path.
fn ensure_inbox(vault_path: &str, inbox: &str) -> Result<String, String> {
    let (folder, name) = match inbox.rsplit_once('/') {
        Some((folder, name)) => (Some(folder), name),
        None => (None, inbox),
    };
    let relative: std::path::PathBuf = inbox.split('/').collect();
    let target = Path::new(vault_path).join(relative);
    if target.v_is_file() {
        return Ok(target.to_string_lossy().into_owned());
    }
    if let Some(folder) = folder {
        operations::ensure_habits_folder(vault_path, folder)?;
    }
    let title = &name[..name.len() - ".md".len()];
    Ok(operations::create_note(vault_path, folder, title)?.path)
}

/// Choose the active vault's task inbox note, or go back to the default with `None`.
/// Returns the note as stored.
#[tauri::command]
pub fn set_tasks_inbox(
    state: State<'_, AppState>,
    note: Option<String>,
) -> Result<Option<String>, String> {
    let note = match note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(note) => {
            Some(normalize_inbox(note).ok_or("The inbox must be a note inside the vault")?)
        }
        None => None,
    };
    let mut config = state.config.lock().map_err(|e| e.to_string())?;
    let active_index = crate::commands::active_vault_index(&config)?;
    config.vaults[active_index].tasks_inbox = note.clone();
    crate::commands::save_app_config(&config)?;
    Ok(note)
}

/// Path of the vault's task inbox note; the note is created when it does not exist yet.
#[tauri::command]
pub async fn ensure_tasks_inbox(
    state: State<'_, AppState>,
    vault_path: String,
) -> Result<String, String> {
    let search = state.vault_snapshot(&vault_path)?;
    let inbox = {
        let config = state.config.lock().map_err(|e| e.to_string())?;
        crate::commands::active_vault_config(&config)?
            .tasks_inbox
            .clone()
            .and_then(|note| normalize_inbox(&note))
            .unwrap_or_else(|| DEFAULT_INBOX.to_string())
    };
    let _write_guard = state.note_save.lock().await;
    let path = ensure_inbox(&vault_path, &inbox)?;
    crate::commands::index_note_bg(search, &path);
    Ok(path)
}

/// Add open tasks at the end of the active vault's task inbox, creating the note when needed.
#[cfg(desktop)]
pub(crate) async fn append_inbox_tasks(
    state: &AppState,
    vault_path: &str,
    texts: &[String],
) -> Result<(), String> {
    let search = state.vault_snapshot(vault_path)?;
    let inbox = {
        let config = state.config.lock().map_err(|e| e.to_string())?;
        crate::commands::active_vault_config(&config)?
            .tasks_inbox
            .clone()
            .and_then(|note| normalize_inbox(&note))
            .unwrap_or_else(|| DEFAULT_INBOX.to_string())
    };
    let _write_guard = state.note_save.lock().await;
    let path = ensure_inbox(vault_path, &inbox)?;
    let NoteContent {
        meta,
        content: mut body,
        raw,
        ..
    } = operations::read_vault_note(vault_path, &path)?;
    for text in texts {
        body = append_task(&body, text)?;
    }
    operations::save_note(vault_path, &path, &meta, &body, &raw)?;
    crate::commands::index_note_bg(search, &path);
    Ok(())
}

/// Add an open task as the last line of a note.
#[tauri::command]
pub async fn append_note_task(
    state: State<'_, AppState>,
    vault_path: String,
    note_path: String,
    text: String,
) -> Result<(), String> {
    let search = state.vault_snapshot(&vault_path)?;
    let _write_guard = state.note_save.lock().await;
    let NoteContent {
        meta,
        content: body,
        raw,
        ..
    } = operations::read_vault_note(&vault_path, &note_path)?;
    let new_body = append_task(&body, &text)?;
    if operations::save_note(&vault_path, &note_path, &meta, &new_body, &raw)?.is_some() {
        crate::commands::index_note_bg(search, &note_path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_paths_stay_inside_the_vault_and_name_a_markdown_note() {
        assert_eq!(normalize_inbox("Inbox").as_deref(), Some("Inbox.md"));
        assert_eq!(
            normalize_inbox(" /004_TASQUES\\Inbox.md ").as_deref(),
            Some("004_TASQUES/Inbox.md")
        );
        assert_eq!(normalize_inbox("../Inbox"), None);
        assert_eq!(normalize_inbox(".hidden/Inbox"), None);
        assert_eq!(normalize_inbox("Tasks/.md"), None);
        assert_eq!(normalize_inbox("  "), None);
    }

    #[test]
    fn a_task_is_appended_as_the_last_line() {
        assert_eq!(append_task("\n", "buy milk").unwrap(), "- [ ] buy milk\n");
        assert_eq!(
            append_task("# Inbox\n\n- [x] old\n\n", "new  one\nmore due:2026-12-01").unwrap(),
            "# Inbox\n\n- [x] old\n- [ ] new one more due:2026-12-01\n"
        );
        assert!(append_task("", "  \n ").is_err());
    }

    #[test]
    fn the_inbox_note_is_created_once_with_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().to_string_lossy().into_owned();
        let path = ensure_inbox(&vault, "Tasks/Inbox.md").unwrap();
        assert!(Path::new(&path).is_file());
        assert_eq!(ensure_inbox(&vault, "Tasks/Inbox.md").unwrap(), path);
        assert_eq!(
            std::fs::read_dir(dir.path().join("Tasks")).unwrap().count(),
            1
        );

        let note = operations::read_vault_note(&vault, &path).unwrap();
        let body = append_task(&note.content, "first").unwrap();
        operations::save_note(&vault, &path, &note.meta, &body, &note.raw).unwrap();
        let tasks = crate::commands::parse_note_tasks(&path, "Inbox", &body, &[]);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].text, "first");
    }
}
