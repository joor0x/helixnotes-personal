//! A vault on a Linux server, reached over SFTP with a pure-Rust SSH client.
//!
//! Nothing read from the server is written to the local disk: file contents and listings only
//! live in the memory of the call that asked for them.
//!
//! One [`SftpFs`] exists per `user@host:port`. It keeps a single SSH connection with keepalives.
//! Every operation goes through [`SftpFs::run`], which reconnects and repeats the operation when
//! the connection was lost (a suspended laptop, a VPN drop), so callers only see an error once
//! the server stays unreachable.

use super::remote_path::{self, Authority, SshTarget};
use super::{ssh_config, DirEntry, FileType, Metadata, ReadDir, VaultFs};
use futures::future::BoxFuture;
use russh::client;
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::agent::AgentIdentity;
use russh::keys::{
    self, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Unanswered keepalives before the connection counts as lost.
const KEEPALIVE_MAX: usize = 3;
const REQUEST_TIMEOUT_SECS: u64 = 15;
/// How long one operation waits for the connection to come back before it fails.
const RECONNECT_WINDOW: Duration = Duration::from_secs(20);
/// After a failed reconnection, operations fail at once for this long instead of each waiting.
const RECONNECT_COOLDOWN: Duration = Duration::from_secs(5);
const MONITOR_INTERVAL: Duration = Duration::from_secs(5);
/// Extra attempts of an operation whose connection dropped under it.
const OPERATION_RETRIES: usize = 2;
/// Servers close the connection after a few failed keys (`MaxAuthTries`, 6 by default).
const MAX_AGENT_KEYS: usize = 4;

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("helix-ssh")
            .enable_all()
            .build()
            .expect("failed to start the SSH runtime")
    })
}

/// Runs a future on the SSH runtime and waits for it from a blocking thread. Safe to call from
/// any thread except the SSH runtime's own workers, which never call it.
pub(crate) fn block_on<T, F>(future: F) -> io::Result<T>
where
    T: Send + 'static,
    F: Future<Output = io::Result<T>> + Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    runtime().spawn(async move {
        let _ = sender.send(future.await);
    });
    receiver
        .recv()
        .unwrap_or_else(|_| Err(io::Error::other("The SSH task stopped unexpectedly")))
}

pub(crate) fn spawn<F>(future: F) -> tokio::task::JoinHandle<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    runtime().spawn(future)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnState {
    Connected,
    Reconnecting,
    Disconnected,
}

impl ConnState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Reconnecting => "reconnecting",
            Self::Disconnected => "disconnected",
        }
    }
}

/// Sent to the interface whenever a connection changes state.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ConnectionStatus {
    /// `user@host:port`.
    pub authority: String,
    /// Every vault path of this connection starts with this.
    pub prefix: String,
    /// `connected`, `reconnecting` or `disconnected`.
    pub state: &'static str,
    pub message: Option<String>,
}

type StatusListener = Box<dyn Fn(ConnectionStatus) + Send + Sync>;
static STATUS_LISTENER: OnceLock<StatusListener> = OnceLock::new();

/// Registers the single receiver of connection state changes. Later calls are ignored.
pub fn set_status_listener(listener: impl Fn(ConnectionStatus) + Send + Sync + 'static) {
    let _ = STATUS_LISTENER.set(Box::new(listener));
}

/// Why a connection could not be opened, in a form the interface can act on.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConnectError {
    /// The server is not in `known_hosts`; the user must confirm its fingerprint.
    HostKeyUnknown {
        host: String,
        key_type: String,
        fingerprint: String,
        message: String,
    },
    /// The server's key differs from the one in `known_hosts`. Never bypassed.
    HostKeyChanged {
        host: String,
        message: String,
    },
    /// No key was accepted. `needs_secret` asks for a key passphrase or a password.
    AuthFailed {
        needs_secret: bool,
        message: String,
    },
    /// The webview stores data on disk; the app must restart in private mode first.
    PrivateModeRequired {
        message: String,
    },
    Other {
        message: String,
    },
}

impl ConnectError {
    fn other(message: impl Into<String>) -> Self {
        Self::Other {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::HostKeyUnknown { message, .. }
            | Self::HostKeyChanged { message, .. }
            | Self::AuthFailed { message, .. }
            | Self::PrivateModeRequired { message }
            | Self::Other { message } => message,
        }
    }

    /// Retrying cannot fix these; the user has to act.
    fn is_final(&self) -> bool {
        !matches!(self, Self::Other { .. })
    }
}

impl From<String> for ConnectError {
    fn from(message: String) -> Self {
        Self::other(message)
    }
}

enum HostKeyOutcome {
    Unknown {
        key_type: String,
        fingerprint: String,
    },
    Changed {
        line: usize,
    },
}

/// Fingerprints the user accepted in this run, by `host:port`. Lets a reconnection succeed even
/// if `known_hosts` could not be written.
static TRUSTED_KEYS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct Client {
    host: String,
    port: u16,
    outcome: Arc<Mutex<Option<HostKeyOutcome>>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(certificate) => {
                PublicKey::from(certificate.public_key().clone())
            }
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let known = match keys::check_known_hosts(&self.host, self.port, &key) {
            Ok(known) => known,
            Err(keys::Error::KeyChanged { line }) => {
                *self.outcome.lock().unwrap() = Some(HostKeyOutcome::Changed { line });
                return Ok(false);
            }
            // An unreadable known_hosts file is treated as an unknown host.
            Err(_) => false,
        };
        if known {
            return Ok(true);
        }
        let host_key = format!("{}:{}", self.host, self.port);
        if TRUSTED_KEYS.lock().unwrap().get(&host_key) == Some(&fingerprint) {
            if let Err(error) = keys::known_hosts::learn_known_hosts(&self.host, self.port, &key) {
                log::warn!("Could not record the SSH host key: {error}");
            }
            return Ok(true);
        }
        *self.outcome.lock().unwrap() = Some(HostKeyOutcome::Unknown {
            key_type: key.algorithm().to_string(),
            fingerprint,
        });
        Ok(false)
    }
}

/// Everything needed to (re)open the connection.
struct Endpoint {
    /// The address to dial, after `~/.ssh/config`.
    host_name: String,
    identity_files: Vec<PathBuf>,
    identity_agent: Option<String>,
}

/// Held in memory only, so a reconnection does not ask again. Cleared on drop.
#[derive(Default)]
struct Secrets {
    /// A key passphrase, also tried as the account password.
    password: Option<String>,
    /// The key that authenticated, already decrypted.
    key: Option<Arc<PrivateKey>>,
}

impl Drop for Secrets {
    fn drop(&mut self) {
        if let Some(password) = self.password.take() {
            let mut bytes = password.into_bytes();
            bytes.fill(0);
        }
    }
}

pub(crate) struct Conn {
    id: u64,
    handle: client::Handle<Client>,
    sftp: SftpSession,
}

pub struct SftpFs {
    me: Weak<SftpFs>,
    authority: Authority,
    endpoint: Endpoint,
    secrets: Mutex<Secrets>,
    conn: tokio::sync::Mutex<Option<Arc<Conn>>>,
    state: Mutex<ConnState>,
    last_failure: Mutex<Option<Instant>>,
    closed: AtomicBool,
}

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);
static SESSIONS: LazyLock<RwLock<HashMap<String, Arc<SftpFs>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// The open session for a connection, if any.
pub fn session(authority: &Authority) -> Option<Arc<SftpFs>> {
    SESSIONS.read().unwrap().get(&authority.key()).cloned()
}

/// Closes every session whose connection `keep` rejects.
pub fn retain_sessions(keep: impl Fn(&Authority) -> bool) {
    let dropped: Vec<Arc<SftpFs>> = {
        let mut sessions = SESSIONS.write().unwrap();
        let keys: Vec<String> = sessions
            .iter()
            .filter(|(_, session)| !keep(&session.authority))
            .map(|(key, _)| key.clone())
            .collect();
        keys.into_iter()
            .filter_map(|key| sessions.remove(&key))
            .collect()
    };
    for session in dropped {
        session.close();
    }
}

/// State of every open session, for an interface that starts listening late.
pub fn statuses() -> Vec<ConnectionStatus> {
    SESSIONS
        .read()
        .unwrap()
        .values()
        .map(|session| session.status(None))
        .collect()
}

pub struct ConnectRequest {
    pub target: SshTarget,
    /// A key passphrase or account password, kept in memory for reconnections.
    pub password: Option<String>,
    /// A fingerprint the user confirmed for a host that is not in `known_hosts`.
    pub trust_fingerprint: Option<String>,
}

fn local_user() -> Option<String> {
    ["USER", "USERNAME", "LOGNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .filter(|user| !user.trim().is_empty())
}

/// Connects (or reuses a live connection) and returns the virtual path of the vault folder.
pub fn connect(request: ConnectRequest) -> Result<PathBuf, ConnectError> {
    let ConnectRequest {
        target,
        password,
        trust_fingerprint,
    } = request;
    let config = ssh_config::load(&target.host);
    let user = target
        .user
        .clone()
        .or(config.user.clone())
        .or_else(local_user)
        .ok_or_else(|| ConnectError::other("Enter the SSH user name"))?;
    let authority = Authority {
        user,
        host: target.host.clone(),
        port: target
            .port
            .or(config.port)
            .unwrap_or(remote_path::DEFAULT_PORT),
    };
    let host_name = config.host_name.clone().unwrap_or(target.host.clone());
    if let Some(fingerprint) = trust_fingerprint {
        TRUSTED_KEYS
            .lock()
            .unwrap()
            .insert(format!("{host_name}:{}", authority.port), fingerprint);
    }

    let existing = session(&authority);
    let session = match existing {
        Some(session) => {
            if password.is_some() {
                session.secrets.lock().unwrap().password = password;
            }
            session
        }
        None => Arc::new_cyclic(|me| SftpFs {
            me: me.clone(),
            authority: authority.clone(),
            endpoint: Endpoint {
                host_name,
                identity_files: config.identity_files,
                identity_agent: config.identity_agent,
            },
            secrets: Mutex::new(Secrets {
                password,
                key: None,
            }),
            conn: tokio::sync::Mutex::new(None),
            state: Mutex::new(ConnState::Disconnected),
            last_failure: Mutex::new(None),
            closed: AtomicBool::new(false),
        }),
    };

    let opening = session.clone();
    let path = target.path.clone();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    runtime().spawn(async move {
        let _ = sender.send(opening.open(&path).await);
    });
    let remote = receiver
        .recv()
        .unwrap_or_else(|_| Err(ConnectError::other("The SSH task stopped unexpectedly")))?;

    let registered = {
        let mut sessions = SESSIONS.write().unwrap();
        sessions
            .entry(authority.key())
            .or_insert_with(|| {
                session.start_monitor();
                session.clone()
            })
            .clone()
    };
    if !Arc::ptr_eq(&registered, &session) {
        // Another connect won the race; keep that session.
        session.close();
    }
    Ok(remote_path::to_virtual(&authority, &remote))
}

fn is_connection_error(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::TimedOut
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::NotConnected
            | io::ErrorKind::UnexpectedEof
    )
}

fn map_error(error: SftpError) -> io::Error {
    match error {
        SftpError::Status(status) => {
            let kind = match status.status_code {
                StatusCode::NoSuchFile => io::ErrorKind::NotFound,
                StatusCode::PermissionDenied => io::ErrorKind::PermissionDenied,
                StatusCode::OpUnsupported => io::ErrorKind::Unsupported,
                StatusCode::NoConnection | StatusCode::ConnectionLost => {
                    io::ErrorKind::ConnectionAborted
                }
                StatusCode::Eof => io::ErrorKind::UnexpectedEof,
                _ => io::ErrorKind::Other,
            };
            let message = if status.error_message.is_empty() {
                status.status_code.to_string()
            } else {
                status.error_message
            };
            io::Error::new(kind, message)
        }
        SftpError::Timeout => {
            io::Error::new(io::ErrorKind::TimedOut, "The SSH server did not answer")
        }
        SftpError::IO(message) => io::Error::new(io::ErrorKind::BrokenPipe, message),
        // A closed channel surfaces as a failed send or receive.
        SftpError::UnexpectedBehavior(message)
            if message.contains("SendError") || message.contains("RecvError") =>
        {
            io::Error::new(io::ErrorKind::ConnectionAborted, message)
        }
        other => io::Error::other(other.to_string()),
    }
}

fn convert_metadata(attributes: &FileAttributes) -> Metadata {
    let file_type = if attributes.is_symlink() {
        FileType::SYMLINK
    } else if attributes.is_dir() {
        FileType::DIR
    } else if attributes.is_regular() {
        FileType::FILE
    } else {
        FileType::OTHER
    };
    Metadata {
        file_type,
        len: attributes.size.unwrap_or(0),
        modified: attributes
            .mtime
            .map(|seconds| UNIX_EPOCH + Duration::from_secs(u64::from(seconds))),
        created: None,
    }
}

fn posix_parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(index) => &path[..index],
    }
}

fn temporary_sibling(path: &str, prefix: &str) -> String {
    format!(
        "{}/{prefix}{}",
        posix_parent(path).trim_end_matches('/'),
        uuid::Uuid::new_v4()
    )
}

async fn exists(sftp: &SftpSession, path: &str) -> bool {
    sftp.symlink_metadata(path.to_string()).await.is_ok()
}

async fn write_file(
    sftp: &SftpSession,
    path: &str,
    flags: OpenFlags,
    data: &[u8],
) -> io::Result<()> {
    let mut file = sftp
        .open_with_flags(path.to_string(), flags)
        .await
        .map_err(map_error)?;
    let written = async {
        file.write_all(data).await?;
        file.flush().await?;
        file.sync_all().await.map_err(map_error)
    }
    .await;
    let closed = file.shutdown().await;
    written.and(closed)
}

async fn replace(sftp: &SftpSession, from: &str, to: &str) -> io::Result<()> {
    match sftp.posix_rename(from.to_string(), to.to_string()).await {
        Ok(true) => Ok(()),
        // Without the OpenSSH extension a rename refuses an existing target.
        Ok(false) => {
            let _ = sftp.remove_file(to.to_string()).await;
            sftp.rename(from.to_string(), to.to_string())
                .await
                .map_err(map_error)
        }
        Err(error) => Err(map_error(error)),
    }
}

async fn rename_new(sftp: &SftpSession, from: &str, to: &str) -> io::Result<()> {
    // OpenSSH implements the plain rename as link + unlink, which never replaces `to`.
    match sftp.rename(from.to_string(), to.to_string()).await {
        Ok(()) => Ok(()),
        Err(error) => {
            let error = map_error(error);
            if !is_connection_error(error.kind()) && exists(sftp, to).await {
                Err(io::ErrorKind::AlreadyExists.into())
            } else {
                Err(error)
            }
        }
    }
}

async fn remove_tree(sftp: &SftpSession, root: &str) -> io::Result<()> {
    let metadata = sftp
        .symlink_metadata(root.to_string())
        .await
        .map_err(map_error)?;
    if !metadata.is_dir() {
        return sftp.remove_file(root.to_string()).await.map_err(map_error);
    }
    let mut stack = vec![(root.to_string(), false)];
    while let Some((dir, listed)) = stack.pop() {
        if listed {
            sftp.remove_dir(dir).await.map_err(map_error)?;
            continue;
        }
        stack.push((dir.clone(), true));
        for entry in sftp.read_dir(dir.clone()).await.map_err(map_error)? {
            let child = remote_path::join_posix(&dir, &entry.file_name());
            if entry.metadata().is_dir() {
                stack.push((child, false));
            } else {
                sftp.remove_file(child).await.map_err(map_error)?;
            }
        }
    }
    Ok(())
}

async fn make_dirs(sftp: &SftpSession, path: &str) -> io::Result<()> {
    let is_dir = |path: String| async move {
        match sftp.metadata(path).await {
            Ok(metadata) if metadata.is_dir() => Ok(true),
            Ok(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists)),
            Err(error) => {
                let error = map_error(error);
                if error.kind() == io::ErrorKind::NotFound {
                    Ok(false)
                } else {
                    Err(error)
                }
            }
        }
    };
    let mut missing = Vec::new();
    let mut current = path.to_string();
    while current != "/" && !is_dir(current.clone()).await? {
        let parent = posix_parent(&current).to_string();
        missing.push(current);
        current = parent;
    }
    for dir in missing.into_iter().rev() {
        if let Err(error) = sftp.create_dir(dir.clone()).await {
            // Someone else may have created it meanwhile.
            if !is_dir(dir).await.unwrap_or(false) {
                return Err(map_error(error));
            }
        }
    }
    Ok(())
}

type AgentBox = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

async fn connect_agent(identity_agent: Option<&str>) -> Option<AgentBox> {
    if identity_agent.is_some_and(|agent| agent.eq_ignore_ascii_case("none")) {
        return None;
    }
    #[cfg(unix)]
    {
        let agent = match identity_agent.filter(|agent| *agent != "SSH_AUTH_SOCK") {
            Some(path) => AgentClient::connect_uds(path).await,
            None => AgentClient::connect_env().await,
        };
        agent.ok().map(AgentClient::dynamic)
    }
    #[cfg(windows)]
    {
        // The OpenSSH agent service of Windows listens on a named pipe; Pageant is the fallback.
        let pipe = identity_agent.unwrap_or(r"\\.\pipe\openssh-ssh-agent");
        if let Ok(agent) = AgentClient::connect_named_pipe(pipe).await {
            return Some(agent.dynamic());
        }
        AgentClient::connect_pageant()
            .await
            .ok()
            .map(AgentClient::dynamic)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = identity_agent;
        None
    }
}

impl SftpFs {
    fn status(&self, message: Option<String>) -> ConnectionStatus {
        let key = self.authority.key();
        ConnectionStatus {
            prefix: format!("/{}/{key}", remote_path::MOUNT),
            authority: key,
            state: self.state.lock().unwrap().as_str(),
            message,
        }
    }

    fn set_state(&self, state: ConnState, message: Option<String>) {
        {
            let mut current = self.state.lock().unwrap();
            if *current == state {
                return;
            }
            *current = state;
        }
        if let Some(listener) = STATUS_LISTENER.get() {
            listener(self.status(message));
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        *self.secrets.lock().unwrap() = Secrets::default();
        if let Some(this) = self.me.upgrade() {
            runtime().spawn(async move {
                if let Some(conn) = this.conn.lock().await.take() {
                    let _ = conn
                        .handle
                        .disconnect(russh::Disconnect::ByApplication, "", "en")
                        .await;
                }
                this.set_state(ConnState::Disconnected, None);
            });
        }
    }

    /// Notices a dead connection while the app is idle, and keeps trying to restore it.
    fn start_monitor(&self) {
        let weak = self.me.clone();
        runtime().spawn(async move {
            loop {
                tokio::time::sleep(MONITOR_INTERVAL).await;
                let Some(this) = weak.upgrade() else {
                    return;
                };
                if this.closed.load(Ordering::SeqCst) {
                    return;
                }
                let _ = this.connection().await;
            }
        });
    }

    /// First connection: resolves the requested folder to an absolute path on the server.
    async fn open(self: Arc<Self>, path: &str) -> Result<String, ConnectError> {
        let conn = {
            let mut slot = self.conn.lock().await;
            match slot.as_ref().filter(|conn| !conn.handle.is_closed()) {
                Some(conn) => conn.clone(),
                None => {
                    let conn = Arc::new(self.establish().await?);
                    *slot = Some(conn.clone());
                    conn
                }
            }
        };
        *self.last_failure.lock().unwrap() = None;
        self.set_state(ConnState::Connected, None);

        let home = || async {
            conn.sftp
                .canonicalize(".")
                .await
                .map_err(|error| ConnectError::other(map_error(error).to_string()))
        };
        let requested = match path {
            "" | "~" => home().await?,
            path if path.starts_with("~/") => remote_path::join_posix(&home().await?, &path[2..]),
            path if path.starts_with('~') => {
                return Err(ConnectError::other(
                    "Other users' home folders (~user) are not supported",
                ))
            }
            path => remote_path::normalize_posix(path),
        };
        let resolved = conn
            .sftp
            .canonicalize(requested.clone())
            .await
            .map_err(map_error);
        let metadata = match &resolved {
            Ok(path) => conn.sftp.metadata(path.clone()).await.map_err(map_error),
            Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
        };
        match (resolved, metadata) {
            (Ok(path), Ok(metadata)) if metadata.is_dir() => Ok(path),
            (Ok(_), Ok(_)) => Err(ConnectError::other(format!(
                "{requested} is not a folder on the server"
            ))),
            (_, Err(error)) | (Err(error), _) if error.kind() == io::ErrorKind::NotFound => {
                Err(ConnectError::other(format!(
                    "The folder {requested} does not exist on the server"
                )))
            }
            (_, Err(error)) | (Err(error), _) => Err(ConnectError::other(error.to_string())),
        }
    }

    /// Opens the TCP connection, verifies the host key, authenticates and starts SFTP.
    async fn establish(&self) -> Result<Conn, ConnectError> {
        let host = self.endpoint.host_name.clone();
        let port = self.authority.port;
        let config = Arc::new(client::Config {
            keepalive_interval: Some(KEEPALIVE_INTERVAL),
            keepalive_max: KEEPALIVE_MAX,
            inactivity_timeout: None,
            nodelay: true,
            ..Default::default()
        });
        let outcome = Arc::new(Mutex::new(None));
        let handler = Client {
            host: host.clone(),
            port,
            outcome: outcome.clone(),
        };
        let connecting = client::connect(config, (host.as_str(), port), handler);
        let mut handle = match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
            Ok(Ok(handle)) => handle,
            Ok(Err(error)) => {
                return Err(match outcome.lock().unwrap().take() {
                    Some(HostKeyOutcome::Unknown {
                        key_type,
                        fingerprint,
                    }) => ConnectError::HostKeyUnknown {
                        message: format!(
                            "The authenticity of {host} cannot be established. Its {key_type} key fingerprint is {fingerprint}."
                        ),
                        host,
                        key_type,
                        fingerprint,
                    },
                    Some(HostKeyOutcome::Changed { line }) => ConnectError::HostKeyChanged {
                        message: format!(
                            "The host key of {host} does not match line {line} of known_hosts. Someone may be intercepting the connection; it was refused."
                        ),
                        host,
                    },
                    None => ConnectError::other(format!("Could not connect to {host}:{port}: {error}")),
                })
            }
            Err(_) => {
                return Err(ConnectError::other(format!(
                    "Timed out connecting to {host}:{port}"
                )))
            }
        };

        match tokio::time::timeout(AUTH_TIMEOUT, self.authenticate(&mut handle)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err(ConnectError::other("Timed out during SSH authentication")),
        }

        let channel = handle.channel_open_session().await.map_err(|error| {
            ConnectError::other(format!("Could not open an SSH channel: {error}"))
        })?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|error| ConnectError::other(format!("The server refused SFTP: {error}")))?;
        let sftp = SftpSession::new_with_config(
            channel.into_stream(),
            russh_sftp::client::Config {
                request_timeout_secs: REQUEST_TIMEOUT_SECS,
                ..Default::default()
            },
        )
        .await
        .map_err(|error| ConnectError::other(format!("Could not start SFTP: {error}")))?;
        Ok(Conn {
            id: NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed),
            handle,
            sftp,
        })
    }

    /// Tries, in order: the key that worked before, the agent's keys, key files, the password.
    async fn authenticate(&self, handle: &mut client::Handle<Client>) -> Result<(), ConnectError> {
        let user = self.authority.user.clone();
        let (password, cached_key) = {
            let secrets = self.secrets.lock().unwrap();
            (secrets.password.clone(), secrets.key.clone())
        };
        let lost =
            |error: String| ConnectError::other(format!("SSH authentication failed: {error}"));
        let rsa_hash = handle
            .best_supported_rsa_hash()
            .await
            .map_err(|error| lost(error.to_string()))?
            .flatten();

        if let Some(key) = cached_key {
            let key = PrivateKeyWithHashAlg::new(key, rsa_hash);
            if handle
                .authenticate_publickey(user.clone(), key)
                .await
                .map_err(|error| lost(error.to_string()))?
                .success()
            {
                return Ok(());
            }
        }

        if let Some(mut agent) = connect_agent(self.endpoint.identity_agent.as_deref()).await {
            let identities = agent.request_identities().await.unwrap_or_default();
            for identity in identities.into_iter().take(MAX_AGENT_KEYS) {
                let result = match identity {
                    AgentIdentity::PublicKey { key, .. } => {
                        let hash = key.algorithm().is_rsa().then_some(rsa_hash).flatten();
                        handle
                            .authenticate_publickey_with(user.clone(), key, hash, &mut agent)
                            .await
                    }
                    AgentIdentity::Certificate { certificate, .. } => {
                        let hash = certificate
                            .algorithm()
                            .is_rsa()
                            .then_some(rsa_hash)
                            .flatten();
                        handle
                            .authenticate_certificate_with(
                                user.clone(),
                                certificate,
                                hash,
                                &mut agent,
                            )
                            .await
                    }
                };
                match result {
                    Ok(result) if result.success() => return Ok(()),
                    Ok(_) => {}
                    Err(error) => {
                        if handle.is_closed() {
                            return Err(lost(error.to_string()));
                        }
                    }
                }
            }
        }

        let mut needs_passphrase = false;
        let files = if self.endpoint.identity_files.is_empty() {
            ssh_config::default_identity_files()
        } else {
            self.endpoint.identity_files.clone()
        };
        for file in files {
            if !file.is_file() {
                continue;
            }
            let key = match keys::load_secret_key(&file, None) {
                Ok(key) => key,
                Err(_) => match password.as_deref() {
                    Some(passphrase) => match keys::load_secret_key(&file, Some(passphrase)) {
                        Ok(key) => key,
                        Err(_) => {
                            needs_passphrase = true;
                            continue;
                        }
                    },
                    None => {
                        needs_passphrase = true;
                        continue;
                    }
                },
            };
            let key = Arc::new(key);
            let result = handle
                .authenticate_publickey(
                    user.clone(),
                    PrivateKeyWithHashAlg::new(key.clone(), rsa_hash),
                )
                .await
                .map_err(|error| lost(error.to_string()))?;
            if result.success() {
                self.secrets.lock().unwrap().key = Some(key);
                return Ok(());
            }
        }

        if let Some(password) = password {
            let result = handle
                .authenticate_password(user.clone(), password)
                .await
                .map_err(|error| lost(error.to_string()))?;
            if result.success() {
                return Ok(());
            }
            return Err(ConnectError::AuthFailed {
                needs_secret: true,
                message: format!(
                    "The server rejected the keys and the password for {user}. Check the passphrase or password."
                ),
            });
        }
        Err(ConnectError::AuthFailed {
            needs_secret: true,
            message: if needs_passphrase {
                format!("A private key for {user} needs its passphrase.")
            } else {
                format!(
                    "No SSH key was accepted for {user}. Add a key to the SSH agent, or enter a password."
                )
            },
        })
    }

    /// The live connection, reconnecting first if it was lost.
    pub(crate) async fn connection(&self) -> io::Result<Arc<Conn>> {
        let mut slot = self.conn.lock().await;
        if let Some(conn) = slot.as_ref().filter(|conn| !conn.handle.is_closed()) {
            return Ok(conn.clone());
        }
        let unavailable = |message: &str| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                format!("Not connected to {}: {message}", self.authority.key()),
            )
        };
        if self.closed.load(Ordering::SeqCst) {
            return Err(unavailable("the connection was closed"));
        }
        if self
            .last_failure
            .lock()
            .unwrap()
            .is_some_and(|at| at.elapsed() < RECONNECT_COOLDOWN)
        {
            return Err(unavailable("the server is unreachable, retrying"));
        }
        *slot = None;
        // Later background attempts keep the "disconnected" state until one succeeds.
        if *self.state.lock().unwrap() == ConnState::Connected {
            self.set_state(ConnState::Reconnecting, None);
        }
        let started = Instant::now();
        let mut delay = Duration::from_millis(500);
        let failure = loop {
            match self.establish().await {
                Ok(conn) => {
                    let conn = Arc::new(conn);
                    *slot = Some(conn.clone());
                    *self.last_failure.lock().unwrap() = None;
                    self.set_state(ConnState::Connected, None);
                    return Ok(conn);
                }
                Err(error) if error.is_final() || started.elapsed() >= RECONNECT_WINDOW => {
                    break error.message().to_string();
                }
                Err(_) => {}
            }
            if self.closed.load(Ordering::SeqCst) {
                break "the connection was closed".to_string();
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(4));
        };
        *self.last_failure.lock().unwrap() = Some(Instant::now());
        self.set_state(ConnState::Disconnected, Some(failure.clone()));
        Err(unavailable(&failure))
    }

    async fn invalidate(&self, id: u64) {
        let mut slot = self.conn.lock().await;
        if slot.as_ref().is_some_and(|conn| conn.id == id) {
            if let Some(conn) = slot.take() {
                runtime().spawn(async move {
                    let _ = conn
                        .handle
                        .disconnect(russh::Disconnect::ByApplication, "", "en")
                        .await;
                });
            }
        }
    }

    /// Runs one operation, and repeats it on a fresh connection if the connection dropped.
    pub(crate) async fn run<T, F>(&self, operation: F) -> io::Result<T>
    where
        F: Fn(Arc<Conn>) -> BoxFuture<'static, io::Result<T>>,
    {
        let mut retries = 0;
        loop {
            let conn = self.connection().await?;
            match operation(conn.clone()).await {
                Ok(value) => return Ok(value),
                Err(error)
                    if retries < OPERATION_RETRIES
                        && (conn.handle.is_closed() || is_connection_error(error.kind())) =>
                {
                    retries += 1;
                    self.invalidate(conn.id).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Blocking entry point for [`VaultFs`].
    fn call<T, F>(&self, operation: F) -> io::Result<T>
    where
        T: Send + 'static,
        F: Fn(Arc<Conn>) -> BoxFuture<'static, io::Result<T>> + Send + Sync + 'static,
    {
        let this = self
            .me
            .upgrade()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;
        block_on(async move { this.run(operation).await })
    }

    /// The POSIX path on this server for one of the app's virtual paths.
    fn remote(&self, path: &Path) -> io::Result<String> {
        match remote_path::split(path) {
            Some((authority, remote)) if authority == self.authority => Ok(remote),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path does not belong to this SSH connection",
            )),
        }
    }

    fn to_virtual(&self, remote: &str) -> PathBuf {
        remote_path::to_virtual(&self.authority, remote)
    }

    /// Starts a command on the server and returns its channel, for the change watcher.
    pub(crate) async fn exec(
        &self,
        command: &str,
    ) -> io::Result<(Arc<Conn>, russh::Channel<client::Msg>)> {
        let conn = self.connection().await?;
        let channel =
            conn.handle.channel_open_session().await.map_err(|error| {
                io::Error::new(io::ErrorKind::ConnectionAborted, error.to_string())
            })?;
        channel
            .exec(true, command)
            .await
            .map_err(|error| io::Error::new(io::ErrorKind::ConnectionAborted, error.to_string()))?;
        Ok((conn, channel))
    }

    /// One directory listing as `(name, metadata)`, for the polling watcher.
    pub(crate) async fn list(&self, remote: String) -> io::Result<Vec<(String, Metadata)>> {
        self.run(move |conn| {
            let remote = remote.clone();
            Box::pin(async move {
                Ok(conn
                    .sftp
                    .read_dir(remote)
                    .await
                    .map_err(map_error)?
                    .map(|entry| (entry.file_name(), convert_metadata(&entry.metadata())))
                    .collect())
            })
        })
        .await
    }
}

impl Conn {
    pub(crate) fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }
}

/// Builds the closure [`SftpFs::call`] expects: clones the captured values for each attempt.
macro_rules! sftp {
    ($self:ident, [$($capture:ident),*], |$sftp:ident| $body:expr) => {
        $self.call(move |conn: Arc<Conn>| {
            $(let $capture = $capture.clone();)*
            Box::pin(async move {
                let $sftp = &conn.sftp;
                $body
            })
        })
    };
}

impl VaultFs for SftpFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| sftp
            .read(remote)
            .await
            .map_err(map_error))
    }

    fn read_head(&self, path: &Path, max: usize) -> io::Result<Vec<u8>> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| {
            let mut file = sftp.open(remote).await.map_err(map_error)?;
            let mut head = Vec::new();
            let read = (&mut file).take(max as u64).read_to_end(&mut head).await;
            let _ = file.shutdown().await;
            read.map(|_| head)
        })
    }

    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let remote = self.remote(path)?;
        let data: Arc<[u8]> = data.into();
        sftp!(self, [remote, data], |sftp| {
            let flags = OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE;
            write_file(sftp, &remote, flags, &data).await
        })
    }

    fn write_new(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let remote = self.remote(path)?;
        let data: Arc<[u8]> = data.into();
        sftp!(self, [remote, data], |sftp| {
            // Upload under a hidden name first, so the final name never holds a partial file.
            let temporary = temporary_sibling(&remote, ".helixnotes-new-");
            let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
            let result = match write_file(sftp, &temporary, flags, &data).await {
                Ok(()) => rename_new(sftp, &temporary, &remote).await,
                Err(error) => Err(error),
            };
            if result.is_err() {
                let _ = sftp.remove_file(temporary).await;
            }
            result
        })
    }

    fn write_atomic(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let remote = self.remote(path)?;
        let data: Arc<[u8]> = data.into();
        sftp!(self, [remote, data], |sftp| {
            let existing = match sftp.metadata(remote.clone()).await {
                Ok(metadata) => Some(metadata),
                Err(error) => {
                    let error = map_error(error);
                    if error.kind() != io::ErrorKind::NotFound {
                        return Err(error);
                    }
                    None
                }
            };
            let mode = existing.as_ref().and_then(|metadata| metadata.permissions);
            if mode.is_some_and(|mode| mode & 0o222 == 0) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "File is read-only",
                ));
            }
            let temporary = temporary_sibling(&remote, ".helixnotes-save-");
            let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
            let result = async {
                write_file(sftp, &temporary, flags, &data).await?;
                if let Some(mode) = mode {
                    // Keep the permissions of the file being replaced.
                    let attributes = FileAttributes {
                        permissions: Some(mode & 0o7777),
                        ..FileAttributes::empty()
                    };
                    let _ = sftp.set_metadata(temporary.clone(), attributes).await;
                }
                replace(sftp, &temporary, &remote).await
            }
            .await;
            if result.is_err() {
                let _ = sftp.remove_file(temporary).await;
            }
            result
        })
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| sftp
            .metadata(remote)
            .await
            .map(|attributes| convert_metadata(&attributes))
            .map_err(map_error))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| sftp
            .symlink_metadata(remote)
            .await
            .map(|attributes| convert_metadata(&attributes))
            .map_err(map_error))
    }

    fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
        let remote = self.remote(path)?;
        // Children are joined onto the given path, like `std::fs::read_dir`, so they use the
        // same separators as every other path the app builds.
        let parent = path.to_path_buf();
        let entries = sftp!(self, [remote, parent], |sftp| {
            let listing = sftp.read_dir(remote.clone()).await.map_err(map_error)?;
            Ok(listing
                .map(|entry| {
                    DirEntry::remote(
                        parent.join(entry.file_name()),
                        convert_metadata(&entry.metadata()),
                    )
                })
                .collect::<Vec<_>>())
        })?;
        Ok(ReadDir::remote(entries))
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| {
            match sftp.create_dir(remote.clone()).await {
                Ok(()) => Ok(()),
                Err(error) => {
                    let error = map_error(error);
                    if !is_connection_error(error.kind()) && exists(sftp, &remote).await {
                        Err(io::ErrorKind::AlreadyExists.into())
                    } else {
                        Err(error)
                    }
                }
            }
        })
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| make_dirs(sftp, &remote).await)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| sftp
            .remove_file(remote)
            .await
            .map_err(map_error))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| sftp
            .remove_dir(remote)
            .await
            .map_err(map_error))
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        let remote = self.remote(path)?;
        sftp!(self, [remote], |sftp| remove_tree(sftp, &remote).await)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (self.remote(from)?, self.remote(to)?);
        sftp!(self, [from, to], |sftp| replace(sftp, &from, &to).await)
    }

    fn rename_noreplace(&self, from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (self.remote(from)?, self.remote(to)?);
        sftp!(self, [from, to], |sftp| rename_new(sftp, &from, &to).await)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let remote = self.remote(path)?;
        let resolved = sftp!(self, [remote], |sftp| {
            let resolved = sftp.canonicalize(remote).await.map_err(map_error)?;
            // The server resolves a path whose last part is missing; `std` does not.
            sftp.metadata(resolved.clone()).await.map_err(map_error)?;
            Ok(resolved)
        })?;
        Ok(self.to_virtual(&resolved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sftp_statuses_map_to_the_io_kinds_callers_match_on() {
        let status = |code| {
            map_error(SftpError::Status(russh_sftp::protocol::Status {
                id: 0,
                status_code: code,
                error_message: String::new(),
                language_tag: String::new(),
            }))
            .kind()
        };
        assert_eq!(status(StatusCode::NoSuchFile), io::ErrorKind::NotFound);
        assert_eq!(
            status(StatusCode::PermissionDenied),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(status(StatusCode::Failure), io::ErrorKind::Other);
        assert!(is_connection_error(status(StatusCode::ConnectionLost)));
        assert!(is_connection_error(map_error(SftpError::Timeout).kind()));
        assert!(is_connection_error(
            map_error(SftpError::IO("broken".into())).kind()
        ));
        assert!(!is_connection_error(status(StatusCode::NoSuchFile)));
    }

    #[test]
    fn remote_attributes_become_metadata() {
        let mut attributes = FileAttributes {
            size: Some(42),
            mtime: Some(1_700_000_000),
            permissions: Some(0o100644),
            ..FileAttributes::empty()
        };
        let metadata = convert_metadata(&attributes);
        assert!(metadata.is_file() && !metadata.is_dir());
        assert_eq!(metadata.len(), 42);
        assert_eq!(
            metadata.modified().unwrap(),
            UNIX_EPOCH + Duration::from_secs(1_700_000_000)
        );
        assert!(metadata.created().is_err());

        attributes.permissions = Some(0o040555);
        let metadata = convert_metadata(&attributes);
        assert!(metadata.is_dir());
        attributes.permissions = Some(0o120777);
        assert!(convert_metadata(&attributes).file_type().is_symlink());
    }

    #[test]
    fn temporary_files_stay_hidden_next_to_their_target() {
        let temporary = temporary_sibling("/srv/vault/Work/plan.md", ".helixnotes-save-");
        assert!(temporary.starts_with("/srv/vault/Work/.helixnotes-save-"));
        assert!(temporary_sibling("/plan.md", ".x-").starts_with("/.x-"));
        assert_eq!(posix_parent("/srv/vault"), "/srv");
        assert_eq!(posix_parent("/srv"), "/");
    }

    #[test]
    fn a_session_only_serves_its_own_paths() {
        let authority = Authority {
            user: "joor".into(),
            host: "workstation".into(),
            port: 22,
        };
        let session = Arc::new_cyclic(|me| SftpFs {
            me: me.clone(),
            authority: authority.clone(),
            endpoint: Endpoint {
                host_name: "workstation".into(),
                identity_files: Vec::new(),
                identity_agent: None,
            },
            secrets: Mutex::new(Secrets::default()),
            conn: tokio::sync::Mutex::new(None),
            state: Mutex::new(ConnState::Disconnected),
            last_failure: Mutex::new(None),
            closed: AtomicBool::new(false),
        });
        assert_eq!(
            session
                .remote(Path::new(
                    r"/__helix_ssh__/joor@workstation:22/home/joor/notes\Work\plan.md"
                ))
                .unwrap(),
            "/home/joor/notes/Work/plan.md"
        );
        assert!(session
            .remote(Path::new("/__helix_ssh__/joor@other:22/home/joor/notes"))
            .is_err());
        assert!(session.remote(Path::new("/home/joor/notes")).is_err());
        assert_eq!(
            session.to_virtual("/home/joor/notes"),
            PathBuf::from("/__helix_ssh__/joor@workstation:22/home/joor/notes")
        );
    }
}
