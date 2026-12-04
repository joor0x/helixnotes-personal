//! Pure path logic for SSH vaults: no I/O, so it behaves the same on Windows and Unix.
//!
//! A remote vault is addressed inside the app by a *virtual* path:
//!
//! ```text
//! /__helix_ssh__/<user>@<host>:<port>/<absolute path on the server>
//! ```
//!
//! The rest of the app treats it like any other absolute path (it joins names onto it, strips
//! the vault root, compares prefixes). Only the `vfs` layer turns it back into a connection and
//! a POSIX path. On Windows, `Path::join` adds `\` separators, so every path is normalized to
//! `/` here before it is sent to the server.
//!
//! The virtual root can never be created on the local disk by mistake: `/__helix_ssh__` is not
//! writable for a regular user on Unix, and the authority always holds a `:`, which Windows
//! refuses in a file name.

use std::path::{Path, PathBuf};

/// First component of every virtual path.
pub const MOUNT: &str = "__helix_ssh__";
pub const DEFAULT_PORT: u16 = 22;

/// The server and login a virtual path belongs to. `host` is what the user typed, which may be
/// an alias from `~/.ssh/config`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Authority {
    pub user: String,
    pub host: String,
    pub port: u16,
}

impl Authority {
    /// `user@host:port`, with an IPv6 host in brackets. This is the second path component.
    pub fn key(&self) -> String {
        if self.host.contains(':') {
            format!("{}@[{}]:{}", self.user, self.host, self.port)
        } else {
            format!("{}@{}:{}", self.user, self.host, self.port)
        }
    }

    pub fn parse_key(key: &str) -> Option<Self> {
        let (user, rest) = key.rsplit_once('@')?;
        let (host, port) = split_host_port(rest).ok()?;
        let authority = Self {
            user: user.to_string(),
            host,
            port: port?,
        };
        (valid_user(&authority.user) && valid_host(&authority.host)).then_some(authority)
    }
}

/// What the user asked to open, before `~/.ssh/config` and the server fill in the gaps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTarget {
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    /// `/absolute`, `~`, `~/relative` or empty (the login directory).
    pub path: String,
}

fn valid_user(user: &str) -> bool {
    !user.is_empty()
        && !user
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '@' | ':'))
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

/// Splits `host`, `host:port`, `[v6]` and `[v6]:port`.
fn split_host_port(value: &str) -> Result<(String, Option<u16>), String> {
    let parse_port = |port: &str| {
        port.parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| format!("Invalid SSH port: {port}"))
    };
    if let Some(rest) = value.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or("Unclosed '[' in the SSH host")?;
        return match after.strip_prefix(':') {
            Some(port) => Ok((host.to_string(), Some(parse_port(port)?))),
            None if after.is_empty() => Ok((host.to_string(), None)),
            None => Err("Unexpected text after the SSH host".to_string()),
        };
    }
    match value.rsplit_once(':') {
        // More than one colon without brackets is a bare IPv6 address.
        Some((host, _)) if host.contains(':') => Ok((value.to_string(), None)),
        Some((host, port)) => Ok((host.to_string(), Some(parse_port(port)?))),
        None => Ok((value.to_string(), None)),
    }
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Accepts `ssh://[user@]host[:port][/path]` and the scp form `[user@]host:path`.
pub fn parse_ssh_uri(input: &str) -> Result<SshTarget, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter an SSH address, for example ssh://user@host/home/user/notes".into());
    }
    let (login, path) = if let Some(rest) = input.strip_prefix("ssh://") {
        match rest.find('/') {
            Some(slash) => (&rest[..slash], percent_decode(&rest[slash..])),
            None => (rest, String::new()),
        }
    } else if input.contains("://") {
        return Err("Only ssh:// addresses are supported".into());
    } else {
        // scp form. A bracketed IPv6 host keeps its colons; otherwise the first colon ends it.
        let split_at = match input.find(']') {
            Some(bracket) => input[bracket..].find(':').map(|colon| bracket + colon),
            None => input.find(':'),
        };
        match split_at {
            Some(colon) => (&input[..colon], input[colon + 1..].to_string()),
            None => (input, String::new()),
        }
    };
    let (user, host_port) = match login.rsplit_once('@') {
        Some((user, host)) => (Some(percent_decode(user)), host),
        None => (None, login),
    };
    let (host, port) = if input.starts_with("ssh://") {
        split_host_port(host_port)?
    } else {
        // The scp form has no port: everything after the colon is the path.
        (
            host_port
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_string(),
            None,
        )
    };
    if let Some(user) = &user {
        if !valid_user(user) {
            return Err("Invalid SSH user name".into());
        }
    }
    if !valid_host(&host) {
        return Err("Invalid SSH host name".into());
    }
    // `ssh://host/~/notes` and `host:notes` are relative to the login directory.
    let path = if path.is_empty() {
        path
    } else if path.starts_with("/~") {
        path[1..].to_string()
    } else if path.starts_with('/') || path.starts_with('~') {
        path
    } else {
        format!("~/{path}")
    };
    Ok(SshTarget {
        user,
        host,
        port,
        path,
    })
}

/// Converts any mix of `\` and `/` separators to an absolute POSIX path, resolving `.` and `..`
/// without ever climbing above the root. Empty input is the root.
pub fn normalize_posix(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Joins a vault-relative path produced on any OS onto a POSIX directory.
pub fn join_posix(base: &str, relative: &str) -> String {
    normalize_posix(&format!("{base}/{relative}"))
}

fn lossy(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// True for a path below the SSH mount, whatever separators it uses.
pub fn is_remote(path: &Path) -> bool {
    lossy(path)
        .strip_prefix('/')
        .and_then(|rest| rest.strip_prefix(MOUNT))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Splits a virtual path into its connection and the absolute POSIX path on the server.
pub fn split(path: &Path) -> Option<(Authority, String)> {
    let text = lossy(path);
    let rest = text
        .strip_prefix('/')?
        .strip_prefix(MOUNT)?
        .strip_prefix('/')?;
    let (key, remote) = match rest.find('/') {
        Some(slash) => (&rest[..slash], &rest[slash..]),
        None => (rest, ""),
    };
    Some((Authority::parse_key(key)?, normalize_posix(remote)))
}

/// The virtual path of an absolute POSIX path on a server. Always uses `/`, on every OS.
pub fn to_virtual(authority: &Authority, remote_path: &str) -> PathBuf {
    let remote = normalize_posix(remote_path);
    let suffix = if remote == "/" { "" } else { remote.as_str() };
    PathBuf::from(format!("/{MOUNT}/{}{suffix}", authority.key()))
}

/// The virtual path of `remote`, built the way the app builds paths: joined onto the vault root
/// with the separator of the current OS. A path outside the vault falls back to [`to_virtual`].
pub fn to_virtual_in(vault_root: &Path, vault_remote: &str, remote: &str) -> PathBuf {
    let remote = normalize_posix(remote);
    let inside = if vault_remote == "/" {
        Some(&remote[1..])
    } else {
        remote
            .strip_prefix(vault_remote)
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))
            .map(|rest| rest.trim_start_matches('/'))
    };
    match (inside, split(vault_root)) {
        (Some(relative), _) => relative
            .split('/')
            .filter(|part| !part.is_empty())
            .fold(vault_root.to_path_buf(), |path, part| path.join(part)),
        (None, Some((authority, _))) => to_virtual(&authority, &remote),
        (None, None) => PathBuf::from(remote),
    }
}

/// `ssh://user@host:port/path`, for display.
pub fn display_uri(path: &Path) -> Option<String> {
    let (authority, remote) = split(path)?;
    Some(format!("ssh://{}{remote}", authority.key()))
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

    #[test]
    fn windows_separators_become_posix() {
        assert_eq!(normalize_posix(r"home\joor\Notes"), "/home/joor/Notes");
        assert_eq!(
            normalize_posix(r"/home/joor/vault\Work\2026\plan.md"),
            "/home/joor/vault/Work/2026/plan.md"
        );
        assert_eq!(
            join_posix("/srv/vault", r"Daily\2026-12-04.md"),
            "/srv/vault/Daily/2026-12-04.md"
        );
        assert_eq!(
            join_posix("/srv/vault/", r".helixnotes\attachments\a b.png"),
            "/srv/vault/.helixnotes/attachments/a b.png"
        );
    }

    #[test]
    fn dot_segments_never_escape_the_root() {
        assert_eq!(normalize_posix(""), "/");
        assert_eq!(normalize_posix("//a/./b//c/"), "/a/b/c");
        assert_eq!(normalize_posix("/a/b/../c"), "/a/c");
        assert_eq!(normalize_posix(r"..\..\etc\passwd"), "/etc/passwd");
        assert_eq!(normalize_posix("/a/../../.."), "/");
    }

    #[test]
    fn unicode_and_spaces_survive_normalization() {
        assert_eq!(
            normalize_posix(r"/home/joor/Notas\Año nuevo\día 1.md"),
            "/home/joor/Notas/Año nuevo/día 1.md"
        );
    }

    #[test]
    fn virtual_paths_round_trip() {
        let root = to_virtual(&authority(), "/home/joor/notes");
        assert_eq!(
            root.to_string_lossy(),
            "/__helix_ssh__/joor@workstation:22/home/joor/notes"
        );
        assert!(is_remote(&root));
        assert_eq!(
            split(&root),
            Some((authority(), "/home/joor/notes".to_string()))
        );
        // What `Path::join` yields on the current OS.
        let note = root.join("Work").join("plan.md");
        assert_eq!(
            split(&note),
            Some((authority(), "/home/joor/notes/Work/plan.md".to_string()))
        );
    }

    #[test]
    fn paths_joined_on_windows_resolve_to_posix() {
        // `PathBuf::join` on Windows appends with a backslash.
        let joined = r"/__helix_ssh__/joor@workstation:22/home/joor/notes\Work\plan.md";
        assert_eq!(
            split(Path::new(joined)),
            Some((authority(), "/home/joor/notes/Work/plan.md".to_string()))
        );
        let all_backslashes = r"\__helix_ssh__\joor@workstation:22\home\joor\notes\.helixnotes";
        assert!(is_remote(Path::new(all_backslashes)));
        assert_eq!(
            split(Path::new(all_backslashes)),
            Some((authority(), "/home/joor/notes/.helixnotes".to_string()))
        );
    }

    #[test]
    fn the_server_root_is_addressable() {
        let root = to_virtual(&authority(), "/");
        assert_eq!(root.to_string_lossy(), "/__helix_ssh__/joor@workstation:22");
        assert_eq!(split(&root), Some((authority(), "/".to_string())));
    }

    #[test]
    fn local_paths_are_not_remote() {
        for local in [
            "/home/joor/notes",
            r"C:\Users\joor\Notes",
            "/__helix_ssh__x/joor@h:22/a",
            "__helix_ssh__/joor@h:22/a",
            "/home/__helix_ssh__/joor@h:22/a",
        ] {
            assert!(!is_remote(Path::new(local)), "{local}");
            assert_eq!(split(Path::new(local)), None, "{local}");
        }
        // Inside the mount but without a usable connection.
        assert!(is_remote(Path::new("/__helix_ssh__")));
        assert_eq!(split(Path::new("/__helix_ssh__")), None);
        assert_eq!(split(Path::new("/__helix_ssh__/nouser:22/a")), None);
        assert_eq!(split(Path::new("/__helix_ssh__/joor@host/a")), None);
    }

    #[test]
    fn ipv6_authorities_round_trip() {
        let authority = Authority {
            user: "joor".into(),
            host: "fd00::12".into(),
            port: 2222,
        };
        let path = to_virtual(&authority, "/srv/notes");
        assert_eq!(
            path.to_string_lossy(),
            "/__helix_ssh__/joor@[fd00::12]:2222/srv/notes"
        );
        assert_eq!(split(&path), Some((authority, "/srv/notes".to_string())));
    }

    #[test]
    fn ssh_uris_are_parsed() {
        assert_eq!(
            parse_ssh_uri("ssh://joor@workstation:2222/home/joor/notes").unwrap(),
            SshTarget {
                user: Some("joor".into()),
                host: "workstation".into(),
                port: Some(2222),
                path: "/home/joor/notes".into(),
            }
        );
        assert_eq!(
            parse_ssh_uri("ssh://workstation").unwrap(),
            SshTarget {
                user: None,
                host: "workstation".into(),
                port: None,
                path: String::new(),
            }
        );
        assert_eq!(
            parse_ssh_uri("ssh://joor@10.8.0.2/~/Mis%20notas")
                .unwrap()
                .path,
            "~/Mis notas"
        );
        assert_eq!(
            parse_ssh_uri("ssh://joor@[fd00::12]:2200/srv/notes").unwrap(),
            SshTarget {
                user: Some("joor".into()),
                host: "fd00::12".into(),
                port: Some(2200),
                path: "/srv/notes".into(),
            }
        );
    }

    #[test]
    fn scp_style_addresses_are_parsed() {
        assert_eq!(
            parse_ssh_uri("joor@workstation:/home/joor/notes").unwrap(),
            SshTarget {
                user: Some("joor".into()),
                host: "workstation".into(),
                port: None,
                path: "/home/joor/notes".into(),
            }
        );
        assert_eq!(
            parse_ssh_uri("workstation:notes/work").unwrap().path,
            "~/notes/work"
        );
        assert_eq!(parse_ssh_uri("workstation").unwrap().path, "");
    }

    #[test]
    fn unsafe_addresses_are_rejected() {
        for bad in [
            "",
            "https://example.com/notes",
            "ssh://-oProxyCommand=evil/notes",
            "ssh://jo or@host/notes",
            "ssh://joor@host:0/notes",
            "ssh://joor@host:port/notes",
            "ssh://joor@ho st/notes",
            "ssh://joor@/notes",
        ] {
            assert!(parse_ssh_uri(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn server_paths_map_back_below_the_vault_root() {
        let root = to_virtual(&authority(), "/home/joor/notes");
        assert_eq!(
            to_virtual_in(&root, "/home/joor/notes", "/home/joor/notes/Work/plan.md"),
            root.join("Work").join("plan.md")
        );
        assert_eq!(
            to_virtual_in(&root, "/home/joor/notes", "/home/joor/notes"),
            root
        );
        // A sibling that only shares a name prefix is not inside the vault.
        assert_eq!(
            to_virtual_in(&root, "/home/joor/notes", "/home/joor/notes-old/a.md"),
            to_virtual(&authority(), "/home/joor/notes-old/a.md")
        );
        let server_root = to_virtual(&authority(), "/");
        assert_eq!(
            to_virtual_in(&server_root, "/", "/srv/a.md"),
            server_root.join("srv").join("a.md")
        );
    }

    #[test]
    fn display_uri_shows_the_connection() {
        let path = to_virtual(&authority(), "/home/joor/notes");
        assert_eq!(
            display_uri(&path).as_deref(),
            Some("ssh://joor@workstation:22/home/joor/notes")
        );
        assert_eq!(display_uri(Path::new("/home/joor/notes")), None);
    }
}
