//! Detects changes made on the server outside HelixNotes.
//!
//! The preferred source is `inotifywait -m -r` run through an SSH `exec` channel, which reports
//! changes as they happen. When the tool is missing, cannot start, or the server offers no
//! command execution, the watcher falls back to comparing directory listings (modification time
//! and size) at a fixed interval. Either way the result is fed to the same pipeline as the local
//! watcher, as `notify` events on virtual paths.

use super::remote_path::{self, Authority};
use super::sftp::{self, SftpFs};
use super::Metadata;
use notify::event::{CreateKind, DataChange, ModifyKind, RemoveKind, RenameMode};
use notify::{Event, EventKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Polling never takes more than about a fifth of the time: a slow walk lengthens the interval.
const POLL_BACKOFF_FACTOR: u32 = 4;
const RETRY_DELAY: Duration = Duration::from_secs(5);
const MISSING_MARKER: &str = "__HELIX_NO_INOTIFYWAIT__";
/// Directories the app never shows, so they are not listed while polling.
const SKIPPED_DIRS: [&str; 6] = [
    "_res",
    "_resources",
    "_attachments",
    "_assets",
    "assets",
    "node_modules",
];

type Events = Sender<notify::Result<Event>>;

/// Stops watching when dropped.
pub struct RemoteWatcher {
    task: tokio::task::JoinHandle<()>,
}

impl Drop for RemoteWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl RemoteWatcher {
    pub fn start(vault_path: &Path, events: Events) -> Result<Self, String> {
        let (authority, root) = remote_path::split(vault_path).ok_or("Not an SSH vault path")?;
        let vault = Vault {
            authority,
            path: vault_path.to_path_buf(),
            root,
        };
        let task = sftp::spawn(async move {
            watch(vault, events).await;
        });
        Ok(Self { task })
    }
}

/// The watched vault: its connection, its path in the app and its path on the server.
struct Vault {
    authority: Authority,
    path: PathBuf,
    root: String,
}

impl Vault {
    /// The app's path for a path on the server.
    fn local(&self, remote: &str) -> PathBuf {
        remote_path::to_virtual_in(&self.path, &self.root, remote)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    is_dir: bool,
    modified: Option<SystemTime>,
    size: u64,
}

type Snapshot = HashMap<String, Stamp>;

fn single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// The command for the `exec` channel. Hidden paths are excluded on the server unless the vault
/// itself lives below a hidden folder, in which case they are filtered by the app instead.
fn inotify_command(root: &str) -> String {
    let exclude = if root.contains("/.") {
        ""
    } else {
        r"--exclude '/\.' "
    };
    format!(
        "command -v inotifywait >/dev/null 2>&1 || {{ echo {MISSING_MARKER}; exit 0; }}; \
         exec inotifywait -m -r -q {exclude}-e close_write -e create -e delete -e move \
         --format '%e|%w%f' -- {}",
        single_quote(root)
    )
}

/// One `EVENTS|/path` line of `inotifywait` as a `notify` event on the virtual path.
fn parse_inotify_line(line: &str, vault: &Vault) -> Option<Event> {
    let (flags, path) = line.split_once('|')?;
    if !path.starts_with('/') {
        return None;
    }
    let flags: Vec<&str> = flags.split(',').collect();
    let is_dir = flags.contains(&"ISDIR");
    let kind = if flags.contains(&"CREATE") {
        EventKind::Create(if is_dir {
            CreateKind::Folder
        } else {
            CreateKind::File
        })
    } else if flags.contains(&"DELETE") {
        EventKind::Remove(if is_dir {
            RemoveKind::Folder
        } else {
            RemoveKind::File
        })
    } else if flags.contains(&"MOVED_FROM") {
        EventKind::Modify(ModifyKind::Name(RenameMode::From))
    } else if flags.contains(&"MOVED_TO") {
        EventKind::Modify(ModifyKind::Name(RenameMode::To))
    } else if flags.contains(&"CLOSE_WRITE") {
        EventKind::Modify(ModifyKind::Data(DataChange::Any))
    } else {
        return None;
    };
    Some(Event::new(kind).add_path(vault.local(path)))
}

/// The events that turn `before` into `after`.
fn diff(before: &Snapshot, after: &Snapshot, vault: &Vault) -> Vec<Event> {
    let event = |kind, path: &str| Event::new(kind).add_path(vault.local(path));
    let mut events = Vec::new();
    for (path, stamp) in after {
        match before.get(path) {
            None => events.push(event(
                EventKind::Create(if stamp.is_dir {
                    CreateKind::Folder
                } else {
                    CreateKind::File
                }),
                path,
            )),
            // A directory's own time changes with its entries, which are compared one by one.
            Some(old) if old != stamp && !stamp.is_dir => events.push(event(
                EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                path,
            )),
            Some(old) if old.is_dir != stamp.is_dir => {
                events.push(event(EventKind::Modify(ModifyKind::Any), path))
            }
            _ => {}
        }
    }
    for (path, stamp) in before {
        if !after.contains_key(path) {
            events.push(event(
                EventKind::Remove(if stamp.is_dir {
                    RemoveKind::Folder
                } else {
                    RemoveKind::File
                }),
                path,
            ));
        }
    }
    events
}

fn watched(name: &str, metadata: &Metadata) -> bool {
    if name.starts_with('.') {
        return false;
    }
    if metadata.is_dir() {
        !SKIPPED_DIRS.contains(&name)
    } else {
        metadata.is_file() && name.ends_with(".md")
    }
}

/// Notes and folders of the vault with their modification time and size.
async fn snapshot(session: &SftpFs, root: &str) -> std::io::Result<Snapshot> {
    let mut found = Snapshot::new();
    let mut pending = vec![root.to_string()];
    while let Some(dir) = pending.pop() {
        let entries = match session.list(dir.clone()).await {
            Ok(entries) => entries,
            // A folder may vanish between its listing and its own; the root must exist.
            Err(error) if dir != root && error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for (name, metadata) in entries {
            if !watched(&name, &metadata) {
                continue;
            }
            let path = remote_path::join_posix(&dir, &name);
            found.insert(
                path.clone(),
                Stamp {
                    is_dir: metadata.is_dir(),
                    modified: metadata.modified().ok(),
                    size: metadata.len(),
                },
            );
            if metadata.is_dir() {
                pending.push(path);
            }
        }
    }
    Ok(found)
}

enum InotifyEnd {
    /// `inotifywait` is missing or failed: poll instead.
    Unavailable,
    /// The connection dropped: reconnect and try again.
    Disconnected,
    /// Nobody listens any more.
    Stopped,
}

async fn run_inotify(session: &SftpFs, vault: &Vault, events: &Events) -> InotifyEnd {
    let Ok((conn, mut channel)) = session.exec(&inotify_command(&vault.root)).await else {
        return InotifyEnd::Disconnected;
    };
    let mut buffer = Vec::new();
    let mut received_event = false;
    while let Some(message) = channel.wait().await {
        match message {
            russh::ChannelMsg::Data { data } => {
                buffer.extend_from_slice(&data);
                while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=newline).collect();
                    let line = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
                    if line.trim() == MISSING_MARKER {
                        return InotifyEnd::Unavailable;
                    }
                    if let Some(event) = parse_inotify_line(&line, vault) {
                        received_event = true;
                        if events.send(Ok(event)).is_err() {
                            return InotifyEnd::Stopped;
                        }
                    }
                }
            }
            // A refused exec request, or a non-zero exit such as an exhausted watch limit.
            russh::ChannelMsg::Failure => return InotifyEnd::Unavailable,
            russh::ChannelMsg::ExitStatus { exit_status } if exit_status != 0 => {
                return InotifyEnd::Unavailable
            }
            _ => {}
        }
    }
    if conn.is_closed() || received_event {
        InotifyEnd::Disconnected
    } else {
        InotifyEnd::Unavailable
    }
}

async fn send_all(events: &Events, changes: Vec<Event>) -> bool {
    changes
        .into_iter()
        .all(|event| events.send(Ok(event)).is_ok())
}

async fn watch(vault: Vault, events: Events) {
    let mut use_inotify = true;
    let mut known: Option<Snapshot> = None;
    loop {
        let Some(session) = sftp::session(&vault.authority) else {
            return;
        };
        let session: Arc<SftpFs> = session;
        // A fresh listing also catches what changed while the connection was down.
        let started = Instant::now();
        match snapshot(&session, &vault.root).await {
            Ok(current) => {
                if let Some(previous) = &known {
                    if !send_all(&events, diff(previous, &current, &vault)).await {
                        return;
                    }
                }
                known = Some(current);
            }
            Err(_) => {
                tokio::time::sleep(RETRY_DELAY).await;
                continue;
            }
        }
        if use_inotify {
            match run_inotify(&session, &vault, &events).await {
                InotifyEnd::Stopped => return,
                InotifyEnd::Disconnected => tokio::time::sleep(RETRY_DELAY).await,
                InotifyEnd::Unavailable => {
                    log::info!(
                        "inotifywait is unavailable on {}; polling instead",
                        vault.authority.host
                    );
                    use_inotify = false;
                }
            }
            continue;
        }
        let walk = started.elapsed();
        tokio::time::sleep(POLL_INTERVAL.max(walk * POLL_BACKOFF_FACTOR)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authority() -> Authority {
        Authority {
            user: "joor".into(),
            host: "workstation".into(),
            port: 22,
        }
    }

    fn vault(root: &str) -> Vault {
        Vault {
            authority: authority(),
            path: remote_path::to_virtual(&authority(), root),
            root: root.to_string(),
        }
    }

    fn virtual_path(remote: &str) -> PathBuf {
        remote_path::to_virtual(&authority(), remote)
    }

    #[test]
    fn inotify_lines_become_events_on_virtual_paths() {
        let event =
            parse_inotify_line("CLOSE_WRITE,CLOSE|/srv/vault/Note.md", &vault("/srv/vault"))
                .unwrap();
        assert_eq!(
            event.kind,
            EventKind::Modify(ModifyKind::Data(DataChange::Any))
        );
        assert_eq!(event.paths, [virtual_path("/srv/vault/Note.md")]);

        let event =
            parse_inotify_line("CREATE,ISDIR|/srv/vault/New folder", &vault("/srv/vault")).unwrap();
        assert_eq!(event.kind, EventKind::Create(CreateKind::Folder));
        assert_eq!(event.paths, [virtual_path("/srv/vault/New folder")]);

        let kinds: Vec<EventKind> = ["DELETE|/v/a.md", "MOVED_FROM|/v/a.md", "MOVED_TO|/v/b|c.md"]
            .iter()
            .map(|line| parse_inotify_line(line, &vault("/v")).unwrap().kind)
            .collect();
        assert_eq!(
            kinds,
            [
                EventKind::Remove(RemoveKind::File),
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            ]
        );
        assert_eq!(
            parse_inotify_line("MOVED_TO|/v/b|c.md", &vault("/v"))
                .unwrap()
                .paths,
            [virtual_path("/v/b|c.md")]
        );
    }

    #[test]
    fn noise_is_ignored() {
        for line in [
            "",
            "Setting up watches.",
            "OPEN|/v/a.md",
            "CREATE|relative.md",
            MISSING_MARKER,
        ] {
            assert!(parse_inotify_line(line, &vault("/v")).is_none(), "{line}");
        }
    }

    #[test]
    fn the_command_quotes_the_vault_path() {
        let command = inotify_command("/srv/it's a vault");
        assert!(command.ends_with(r"-- '/srv/it'\''s a vault'"));
        assert!(command.contains(r"--exclude '/\.'"));
        // Excluding hidden paths would exclude a vault below a hidden folder entirely.
        assert!(!inotify_command("/home/joor/.notes/vault").contains("--exclude"));
    }

    fn stamp(is_dir: bool, seconds: u64, size: u64) -> Stamp {
        Stamp {
            is_dir,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
            size,
        }
    }

    #[test]
    fn polling_reports_created_changed_and_removed_entries() {
        let before: Snapshot = [
            ("/v/keep.md".to_string(), stamp(false, 1, 10)),
            ("/v/edit.md".to_string(), stamp(false, 1, 10)),
            ("/v/gone.md".to_string(), stamp(false, 1, 10)),
            ("/v/Folder".to_string(), stamp(true, 1, 0)),
        ]
        .into();
        let after: Snapshot = [
            ("/v/keep.md".to_string(), stamp(false, 1, 10)),
            ("/v/edit.md".to_string(), stamp(false, 2, 10)),
            ("/v/new.md".to_string(), stamp(false, 3, 1)),
            // Only the folder's own time moved, because an entry inside it changed.
            ("/v/Folder".to_string(), stamp(true, 3, 0)),
        ]
        .into();
        let mut events: Vec<(String, EventKind)> = diff(&before, &after, &vault("/v"))
            .into_iter()
            .map(|event| (event.paths[0].to_string_lossy().into_owned(), event.kind))
            .collect();
        events.sort_by(|a, b| a.0.cmp(&b.0));
        let path = |remote: &str| virtual_path(remote).to_string_lossy().into_owned();
        assert_eq!(
            events,
            [
                (
                    path("/v/edit.md"),
                    EventKind::Modify(ModifyKind::Data(DataChange::Any))
                ),
                (path("/v/gone.md"), EventKind::Remove(RemoveKind::File)),
                (path("/v/new.md"), EventKind::Create(CreateKind::File)),
            ]
        );
        assert!(diff(&after, &after, &vault("/v")).is_empty());
    }
}
