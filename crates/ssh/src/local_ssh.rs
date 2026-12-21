//! Read-only helpers for inspecting local OpenSSH configuration and known_hosts.
//! Never writes to system SSH files and never executes ProxyCommand or Match exec.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use russh::keys::{HashAlg, PublicKey};

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_INCLUDE_FILES: usize = 32;
const MAX_INCLUDE_DEPTH: usize = 3;

#[derive(Debug, Clone)]
pub struct SshConfigEntry {
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub user: String,
    pub identity_files: Vec<String>,
    pub proxy_jump: Option<String>,
    pub has_proxy_command: bool,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct KnownHostEntry {
    pub host_pattern: String,
    pub key_type: String,
    pub fingerprint: String,
    pub hashed: bool,
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn ssh_dir() -> Option<PathBuf> {
    home_dir().map(|h| h.join(".ssh"))
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    } else if raw == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    }
    PathBuf::from(raw)
}

pub fn read_system_config() -> Result<Vec<SshConfigEntry>> {
    let Some(dir) = ssh_dir() else {
        return Ok(vec![]);
    };
    let path = dir.join("config");
    if !path.is_file() {
        return Ok(vec![]);
    }
    read_config_file(&path, &dir)
}

pub fn read_config_file(path: &Path, base_dir: &Path) -> Result<Vec<SshConfigEntry>> {
    let mut visited = 0usize;
    let mut blocks = Vec::new();
    let mut defaults = BlockDefaults::default();
    load_config_inner(path, base_dir, 0, &mut visited, &mut defaults, &mut blocks)?;
    Ok(blocks)
}

pub fn parse_openssh_config(content: &str, base_dir: Option<&Path>) -> Result<Vec<SshConfigEntry>> {
    let mut visited = 1usize;
    let mut blocks = Vec::new();
    let mut defaults = BlockDefaults::default();
    parse_config_lines(
        content,
        "text",
        base_dir,
        0,
        &mut visited,
        &mut defaults,
        &mut blocks,
    )?;
    Ok(blocks)
}

#[derive(Default, Clone)]
struct BlockDefaults {
    port: Option<u16>,
    user: Option<String>,
    identity_files: Vec<String>,
    proxy_jump: Option<String>,
    has_proxy_command: bool,
}

#[derive(Default)]
struct RawBlock {
    alias: String,
    hostname: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    identity_files: Vec<String>,
    proxy_jump: Option<String>,
    has_proxy_command: bool,
    wildcard: bool,
    all_wildcard: bool,
    source: String,
}

fn load_config_inner(
    path: &Path,
    base_dir: &Path,
    depth: usize,
    visited: &mut usize,
    defaults: &mut BlockDefaults,
    out: &mut Vec<SshConfigEntry>,
) -> Result<()> {
    if depth > MAX_INCLUDE_DEPTH || *visited >= MAX_INCLUDE_FILES {
        return Ok(());
    }
    let meta = match fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() <= MAX_CONFIG_BYTES => m,
        _ => return Ok(()),
    };
    let _ = meta;
    let Ok(content) = fs::read_to_string(path) else {
        return Ok(());
    };
    *visited += 1;
    let source = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    parse_config_lines(
        &content,
        &source,
        Some(base_dir),
        depth,
        visited,
        defaults,
        out,
    )
}

fn finish_block(block: RawBlock, defaults: &mut BlockDefaults, out: &mut Vec<SshConfigEntry>) {
    if block.all_wildcard {
        if let Some(port) = block.port {
            defaults.port = defaults.port.or(Some(port));
        }
        if let Some(user) = block.user {
            defaults.user = defaults.user.clone().or(Some(user));
        }
        for file in block.identity_files {
            if !defaults.identity_files.contains(&file) {
                defaults.identity_files.push(file);
            }
        }
        if block.proxy_jump.is_some() {
            defaults.proxy_jump = defaults.proxy_jump.clone().or(block.proxy_jump);
        }
        if block.has_proxy_command {
            defaults.has_proxy_command = true;
        }
        return;
    }
    if block.wildcard {
        return;
    }
    for alias in block.alias.split_whitespace() {
        if alias.contains('*') || alias.contains('?') || alias.starts_with('!') {
            continue;
        }
        let hostname = block.hostname.clone().unwrap_or_else(|| alias.to_owned());
        if hostname.is_empty()
            || hostname.len() > 253
            || !hostname
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-.:%_".contains(&c))
        {
            continue;
        }
        let mut identity_files = block.identity_files.clone();
        for f in &defaults.identity_files {
            if !identity_files.contains(f) {
                identity_files.push(f.clone());
            }
        }
        let proxy_jump = block
            .proxy_jump
            .clone()
            .or_else(|| defaults.proxy_jump.clone())
            .filter(|s| !s.eq_ignore_ascii_case("none"));
        out.push(SshConfigEntry {
            alias: alias.to_owned(),
            hostname,
            port: block.port.or(defaults.port).unwrap_or(22),
            user: block
                .user
                .clone()
                .or_else(|| defaults.user.clone())
                .unwrap_or_default(),
            identity_files,
            proxy_jump,
            has_proxy_command: block.has_proxy_command,
            source: block.source.clone(),
        });
    }
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    if let Some((k, v)) = trimmed.split_once('=') {
        let key = k.trim();
        let val = v.trim();
        if !key.is_empty() && !key.contains(char::is_whitespace) {
            return Some((key, val));
        }
    }
    let idx = trimmed.find(char::is_whitespace)?;
    let key = &trimmed[..idx];
    let val = trimmed[idx..].trim();
    Some((key, val))
}

fn strip_quotes(raw: &str) -> &str {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        &raw[1..raw.len() - 1]
    } else {
        raw
    }
}

fn expand_include_paths(pattern: &str, base_dir: &Path) -> Vec<PathBuf> {
    let raw = strip_quotes(pattern.trim());
    let path = if raw.starts_with('~') {
        expand_tilde(raw)
    } else {
        let p = PathBuf::from(raw);
        if p.is_absolute() { p } else { base_dir.join(p) }
    };
    let text = path.to_string_lossy();
    if !text.contains('*') && !text.contains('?') {
        return vec![path];
    }
    let Some(parent) = path.parent() else {
        return vec![];
    };
    let Some(name_pat) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
        return vec![];
    };
    let Ok(dir) = fs::read_dir(parent) else {
        return vec![];
    };
    let mut matched = Vec::new();
    for entry in dir.flatten() {
        let file = entry.path();
        if !file.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if simple_glob_match(&name_pat, &name) {
            matched.push(file);
        }
    }
    matched.sort();
    matched
}

fn simple_glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut match_idx) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn parse_config_lines(
    content: &str,
    source: &str,
    base_dir: Option<&Path>,
    depth: usize,
    visited: &mut usize,
    defaults: &mut BlockDefaults,
    out: &mut Vec<SshConfigEntry>,
) -> Result<()> {
    let mut open: Option<RawBlock> = None;
    let mut skip_match = false;
    for raw in content.lines() {
        let Some((keyword, args)) = split_directive(raw) else {
            continue;
        };
        let lower = keyword.to_ascii_lowercase();
        match lower.as_str() {
            "host" => {
                if let Some(block) = open.take() {
                    finish_block(block, defaults, out);
                }
                skip_match = false;
                if args.is_empty() {
                    bail!("IMPORT_PARSE_FAILED Host 缺少别名");
                }
                let wildcard = args.contains('*') || args.contains('?') || args.contains('!');
                let all_wildcard = args.trim() == "*";
                open = Some(RawBlock {
                    alias: args.to_owned(),
                    wildcard,
                    all_wildcard,
                    source: source.to_owned(),
                    ..Default::default()
                });
            }
            "match" => {
                if let Some(block) = open.take() {
                    finish_block(block, defaults, out);
                }
                // Match blocks (including Match exec) are never executed or imported.
                skip_match = true;
            }
            "include" => {
                if let Some(dir) = base_dir {
                    for pat in args.split_whitespace() {
                        for inc in expand_include_paths(pat, dir) {
                            let _ = load_config_inner(&inc, dir, depth + 1, visited, defaults, out);
                        }
                    }
                }
            }
            _ if skip_match => {}
            "hostname" => {
                if let Some(block) = open.as_mut() {
                    block.hostname = Some(strip_quotes(args).to_owned());
                }
            }
            "port" => {
                if let Some(block) = open.as_mut() {
                    if let Ok(port) = strip_quotes(args).parse::<u16>() {
                        if port >= 1 {
                            block.port = Some(port);
                        }
                    }
                }
            }
            "user" => {
                if let Some(block) = open.as_mut() {
                    let user = strip_quotes(args);
                    if user.len() <= 128 {
                        block.user = Some(user.to_owned());
                    }
                }
            }
            "identityfile" => {
                if let Some(block) = open.as_mut() {
                    let val = strip_quotes(args);
                    if !val.is_empty() && val.len() <= 512 {
                        let expanded = expand_tilde(val).to_string_lossy().into_owned();
                        if !block.identity_files.contains(&expanded) {
                            block.identity_files.push(expanded);
                        }
                    }
                }
            }
            "proxyjump" => {
                if let Some(block) = open.as_mut() {
                    let val = strip_quotes(args);
                    if !val.is_empty() && val.len() <= 512 {
                        block.proxy_jump = Some(val.to_owned());
                    }
                }
            }
            "proxycommand" => {
                if let Some(block) = open.as_mut() {
                    if !args.eq_ignore_ascii_case("none") {
                        block.has_proxy_command = true;
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(block) = open.take() {
        finish_block(block, defaults, out);
    }
    Ok(())
}

pub fn read_known_hosts() -> Result<Vec<KnownHostEntry>> {
    let Some(dir) = ssh_dir() else {
        return Ok(vec![]);
    };
    let path = dir.join("known_hosts");
    if !path.is_file() {
        return Ok(vec![]);
    }
    let meta = fs::metadata(&path)?;
    if meta.len() > 8 * 1024 * 1024 {
        return Ok(vec![]);
    }
    let content = fs::read_to_string(path)?;
    Ok(parse_known_hosts(&content))
}

pub fn parse_known_hosts(content: &str) -> Vec<KnownHostEntry> {
    let mut entries = Vec::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('@') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(hosts), Some(key_type), Some(key_b64)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let openssh = format!("{key_type} {key_b64}");
        let Ok(pubkey) = PublicKey::from_openssh(&openssh) else {
            continue;
        };
        let fingerprint = pubkey.fingerprint(HashAlg::Sha256).to_string();
        let hashed = hosts.starts_with("|1|");
        for pat in hosts.split(',') {
            let pat = pat.trim();
            if pat.is_empty() {
                continue;
            }
            entries.push(KnownHostEntry {
                host_pattern: pat.to_owned(),
                key_type: key_type.to_owned(),
                fingerprint: fingerprint.clone(),
                hashed,
            });
        }
    }
    entries
}

pub fn lookup_known_host_fingerprints(host: &str, port: u16) -> Vec<String> {
    let Ok(entries) = read_known_hosts() else {
        return vec![];
    };
    match_known_host_fingerprints(&entries, host, port)
}

pub fn match_known_host_fingerprints(
    entries: &[KnownHostEntry],
    host: &str,
    port: u16,
) -> Vec<String> {
    let host_lc = host.to_ascii_lowercase();
    let bracketed = format!("[{host_lc}]:{port}");
    let mut out = Vec::new();
    for entry in entries {
        if entry.hashed {
            continue;
        }
        let pat = entry.host_pattern.to_ascii_lowercase();
        let matched = if port == 22 {
            pat == host_lc || pat == bracketed
        } else {
            pat == bracketed
        };
        if matched && !out.contains(&entry.fingerprint) {
            out.push(entry.fingerprint.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_with_defaults_identity_proxyjump_and_ignores_proxycommand() {
        let cfg = r#"
Host *
    User defaultuser
    IdentityFile ~/.ssh/id_ed25519

Host bastion
    HostName 10.0.0.1
    Port 2222

Host app web
    HostName app.internal
    ProxyJump bastion
    ProxyCommand evil-cmd %h %p
"#;
        let entries = parse_openssh_config(cfg, None).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].alias, "bastion");
        assert_eq!(entries[0].hostname, "10.0.0.1");
        assert_eq!(entries[0].port, 2222);
        assert_eq!(entries[0].user, "defaultuser");
        assert!(!entries[0].identity_files.is_empty());
        assert_eq!(entries[1].alias, "app");
        assert_eq!(entries[1].proxy_jump.as_deref(), Some("bastion"));
        assert!(entries[1].has_proxy_command);
        assert_eq!(entries[2].alias, "web");
    }

    #[test]
    fn parses_and_matches_known_hosts_plain_entries() {
        let sample = "example.test,[example.test]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n";
        let parsed = parse_known_hosts(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            match_known_host_fingerprints(&parsed, "example.test", 22).len(),
            1
        );
        assert_eq!(
            match_known_host_fingerprints(&parsed, "example.test", 2222).len(),
            1
        );
        assert_eq!(
            match_known_host_fingerprints(&parsed, "example.test", 2200).len(),
            0
        );
    }
}
