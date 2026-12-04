//! The small part of `~/.ssh/config` needed to reach a host: `HostName`, `User`, `Port`,
//! `IdentityFile` and `IdentityAgent`, matched by `Host` patterns. `Match` blocks and `Include`
//! are not evaluated.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostConfig {
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_files: Vec<PathBuf>,
    pub identity_agent: Option<String>,
}

/// `*` and `?` wildcards, as in `Host` patterns.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let (pattern, text): (Vec<char>, Vec<char>) =
        (pattern.chars().collect(), text.chars().collect());
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p].eq_ignore_ascii_case(&text[t])) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, t));
            p += 1;
        } else if let Some((star_p, star_t)) = star {
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// A `Host` line matches when any pattern matches and no negated (`!`) pattern does.
fn host_line_matches(patterns: &[String], host: &str) -> bool {
    let mut matched = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if wildcard_match(negated, host) {
                return false;
            }
        } else if wildcard_match(pattern, host) {
            matched = true;
        }
    }
    matched
}

/// Splits a config line into words, honouring double quotes.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(current);
    }
    words
}

fn expand_path(value: &str, home: &Path, host: &str) -> PathBuf {
    let value = value
        .replace("%d", &home.to_string_lossy())
        .replace("%h", host)
        .replace("%%", "%");
    match value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        Some(rest) => home.join(rest),
        None if value == "~" => home.to_path_buf(),
        None => PathBuf::from(value),
    }
}

/// The settings that apply to `host`. As in OpenSSH, the first value found for a key wins, and
/// every matching `IdentityFile` is kept in order.
pub fn parse(text: &str, host: &str, home: &Path) -> HostConfig {
    let mut config = HostConfig::default();
    // Settings before the first `Host` line apply to every host.
    let mut active = true;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((key, value)) => (
                key,
                value.trim_start_matches(|c: char| c.is_whitespace() || c == '='),
            ),
            None => continue,
        };
        let values = words(value);
        let Some(first) = values.first() else {
            continue;
        };
        match key.to_ascii_lowercase().as_str() {
            "host" => active = host_line_matches(&values, host),
            "match" => active = false,
            _ if !active => {}
            "hostname" if config.host_name.is_none() => {
                config.host_name = Some(first.replace("%h", host));
            }
            "user" if config.user.is_none() => config.user = Some(first.clone()),
            "port" if config.port.is_none() => config.port = first.parse().ok().filter(|p| *p != 0),
            "identityfile" => {
                let path = expand_path(first, home, host);
                if !config.identity_files.contains(&path) {
                    config.identity_files.push(path);
                }
            }
            "identityagent" if config.identity_agent.is_none() => {
                config.identity_agent = Some(
                    expand_path(first, home, host)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            _ => {}
        }
    }
    config
}

/// Reads `~/.ssh/config`. A missing or unreadable file simply yields no settings.
pub fn load(host: &str) -> HostConfig {
    let Some(home) = dirs::home_dir() else {
        return HostConfig::default();
    };
    match std::fs::read_to_string(home.join(".ssh").join("config")) {
        Ok(text) => parse(&text, host, &home),
        Err(_) => HostConfig::default(),
    }
}

/// Private keys to try when the config names none.
pub fn default_identity_files() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|name| home.join(".ssh").join(name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
# Work machines
Host workstation ws
    HostName 10.8.0.12
    User joor
    Port 2222
    IdentityFile ~/.ssh/id_work
    IdentityFile "~/.ssh/second key"

Host *.corp.example !bastion.corp.example
    User=corp
    IdentityAgent ~/.1password/agent.sock

Match host something
    User ignored

Host *
    User fallback
    Port 22
"#;

    fn home() -> PathBuf {
        PathBuf::from("/home/joor")
    }

    #[test]
    fn an_alias_resolves_host_user_port_and_keys() {
        let config = parse(CONFIG, "workstation", &home());
        assert_eq!(config.host_name.as_deref(), Some("10.8.0.12"));
        assert_eq!(config.user.as_deref(), Some("joor"));
        assert_eq!(config.port, Some(2222));
        assert_eq!(
            config.identity_files,
            [
                PathBuf::from("/home/joor/.ssh/id_work"),
                PathBuf::from("/home/joor/.ssh/second key")
            ]
        );
        assert_eq!(parse(CONFIG, "ws", &home()).port, Some(2222));
    }

    #[test]
    fn the_first_matching_value_wins_and_wildcards_apply() {
        let config = parse(CONFIG, "db.corp.example", &home());
        assert_eq!(config.user.as_deref(), Some("corp"));
        assert_eq!(config.port, Some(22));
        assert_eq!(config.host_name, None);
        assert_eq!(
            config.identity_agent.as_deref(),
            Some("/home/joor/.1password/agent.sock")
        );
    }

    #[test]
    fn negated_patterns_exclude_a_host() {
        let config = parse(CONFIG, "bastion.corp.example", &home());
        assert_eq!(config.user.as_deref(), Some("fallback"));
        assert_eq!(config.identity_agent, None);
    }

    #[test]
    fn unknown_hosts_only_get_the_catch_all() {
        let config = parse(CONFIG, "elsewhere", &home());
        assert_eq!(config.user.as_deref(), Some("fallback"));
        assert!(config.identity_files.is_empty());
        assert_eq!(parse("", "elsewhere", &home()), HostConfig::default());
    }

    #[test]
    fn wildcards_match_like_openssh() {
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("10.8.0.?", "10.8.0.5"));
        assert!(!wildcard_match("10.8.0.?", "10.8.0.55"));
        assert!(wildcard_match("*.example", "a.b.example"));
        assert!(wildcard_match("WORK*", "workstation"));
        assert!(!wildcard_match("work", "workstation"));
    }
}
