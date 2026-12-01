//! SFTP over SSH, built on `russh` (pure Rust, no OpenSSL), so it behaves
//! the same on macOS and Windows.
//!
//! Host keys are checked against `~/.ssh/known_hosts`, like the `ssh`
//! command. An unknown host fails with [`Error::UnknownHost`] carrying the key
//! fingerprint; once the user confirms it, connecting again with that
//! fingerprint in `trust_fingerprint` records the key and goes ahead.
//!
//! A host whose key differs from the recorded one fails with
//! [`Error::HostKeyChanged`]. That is never accepted silently: only when the
//! user has seen the new fingerprint and passes it in `trust_fingerprint`
//! are the stale entries for that host replaced with the new key.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use russh::client::{self, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::sync::Mutex;

use super::{posix, Entry, EntryKind, FileSystem, Reader, Writer};
use crate::connections::{JumpHost, SshAuth};
use crate::error::{Error, Result};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Everything needed to (re)open the SSH session.
#[derive(Clone, Debug)]
pub struct SftpParams {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: SshAuth,
    pub secret: Option<String>,
    pub trust_fingerprint: Option<String>,
    /// Host and port of the server whose fingerprint the user confirmed. The
    /// trust applies only to that hop, so a jump host's confirmed key is not
    /// accepted for the target. `None` applies the trust to any hop.
    pub trust_host: Option<(String, u16)>,
    pub known_hosts: Option<PathBuf>,
    /// Jump hosts to pass through, first hop first (empty means direct).
    pub jumps: Vec<JumpHost>,
}

/// Whether the confirmed fingerprint may be used for `host:port`. With no
/// `trust_host` it applies to any hop; otherwise only to that exact server
/// (host compared case-insensitively, ignoring surrounding spaces).
pub fn trust_applies(trust_host: &Option<(String, u16)>, host: &str, port: u16) -> bool {
    match trust_host {
        None => true,
        Some((h, p)) => *p == port && h.trim().eq_ignore_ascii_case(host.trim()),
    }
}

impl SftpParams {
    /// Accept `user@host` in the host field, like `ssh` does. The user part
    /// fills an empty user field; the host is what follows the `@`.
    pub fn normalized(mut self) -> Self {
        let host = self.host.trim().to_string();
        match host.rsplit_once('@') {
            Some((user, rest)) if !rest.is_empty() => {
                if self.user.trim().is_empty() {
                    self.user = user.to_string();
                }
                self.host = rest.to_string();
            }
            _ => self.host = host,
        }
        self
    }
}

/// Read a private key file saved as UTF-8 or UTF-16 (as PowerShell's `>`
/// and Notepad's "Unicode" write it), with or without a BOM or CRLFs.
pub fn load_key(
    path: impl AsRef<std::path::Path>,
    passphrase: Option<&str>,
) -> std::result::Result<keys::PrivateKey, keys::Error> {
    let bytes = std::fs::read(path)?;
    keys::decode_secret_key(&key_text(&bytes), passphrase)
}

fn key_text(bytes: &[u8]) -> String {
    let utf16 = |be: bool, b: &[u8]| {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| {
                if be {
                    u16::from_be_bytes(c)
                } else {
                    u16::from_le_bytes(c)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    let text = match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(false, rest),
        [0xFE, 0xFF, rest @ ..] => utf16(true, rest),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // UTF-16 without a BOM: every other byte of "-----BEGIN" is zero.
        [b'-', 0, b'-', 0, ..] => utf16(false, bytes),
        [0, b'-', 0, b'-', ..] => utf16(true, bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    text.replace("\r\n", "\n")
}

/// Outcome of the host key check, read after the handshake.
#[derive(Clone, Debug)]
enum HostCheck {
    Unknown(String),
    /// The new fingerprint, and the recorded one when it could be read.
    Changed(String, Option<String>),
}

struct Client {
    host: String,
    port: u16,
    /// The confirmed fingerprint, already limited to this hop by `connect_hop`.
    trust: Option<String>,
    known_hosts: Option<PathBuf>,
    outcome: Arc<StdMutex<Option<HostCheck>>>,
}

fn host_key(k: &PublicKeyOrCertificate) -> PublicKey {
    match k {
        PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
        PublicKeyOrCertificate::Certificate(c) => PublicKey::new(c.public_key().clone(), ""),
    }
}

pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let key = host_key(server_key);
        let fp = fingerprint(&key);
        let known = match &self.known_hosts {
            Some(p) => keys::check_known_hosts_path(&self.host, self.port, &key, p),
            None => keys::check_known_hosts(&self.host, self.port, &key),
        };
        match known {
            Ok(true) => Ok(true),
            Err(keys::Error::KeyChanged { .. }) => {
                let path = match &self.known_hosts {
                    Some(p) => p.clone(),
                    None => crate::places::home_dir()
                        .unwrap_or_default()
                        .join(".ssh")
                        .join("known_hosts"),
                };
                // The user saw this exact fingerprint and chose to replace
                // the recorded key. Anything else stays a refusal.
                if self.trust.as_deref() == Some(fp.as_str())
                    && replace_known_host(&path, &self.host, self.port, &key).is_ok()
                {
                    return Ok(true);
                }
                let previous = recorded_fingerprint(&path, &self.host, self.port, &key);
                *self.outcome.lock().unwrap() = Some(HostCheck::Changed(fp, previous));
                Ok(false)
            }
            // Not recorded yet (or no known_hosts file at all).
            _ => {
                if self.trust.as_deref() == Some(fp.as_str()) {
                    let learned = match &self.known_hosts {
                        Some(p) => keys::known_hosts::learn_known_hosts_path(
                            &self.host, self.port, &key, p,
                        ),
                        None => keys::known_hosts::learn_known_hosts(&self.host, self.port, &key),
                    };
                    // Failing to write known_hosts must not block a key the user accepted.
                    let _ = learned;
                    Ok(true)
                } else {
                    *self.outcome.lock().unwrap() = Some(HostCheck::Unknown(fp));
                    Ok(false)
                }
            }
        }
    }
}

/// Entries for `host:port` in a known_hosts file that conflict with `key`:
/// same algorithm, different key. These are what make the check report a
/// changed key. Returned as indexes into the file's lines.
fn stale_lines(path: &Path, host: &str, port: u16, key: &PublicKey) -> Vec<usize> {
    let Ok(recorded) = keys::known_hosts::known_host_keys_path(host, port, path) else {
        return Vec::new();
    };
    let stale: Vec<usize> = recorded
        .into_iter()
        .filter(|(_, k)| k.algorithm() == key.algorithm() && k != key)
        .map(|(n, _)| n)
        .collect();
    if stale.is_empty() {
        return Vec::new();
    }
    // russh numbers entries from 1 and does not count comment lines; map its
    // numbers back to real line indexes.
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut n = 0;
    let mut out = Vec::new();
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if line.starts_with('#') {
            continue;
        }
        n += 1;
        if stale.contains(&n) {
            out.push(i);
        }
    }
    out
}

/// Fingerprint of the key recorded for `host:port` that `key` conflicts with.
fn recorded_fingerprint(path: &Path, host: &str, port: u16, key: &PublicKey) -> Option<String> {
    keys::known_hosts::known_host_keys_path(host, port, path)
        .ok()?
        .into_iter()
        .find(|(_, k)| k.algorithm() == key.algorithm() && k != key)
        .map(|(_, k)| fingerprint(&k))
}

/// Replace the conflicting entries for `host:port` with `key`, keeping every
/// other line (comments, other hosts, other key types) as it was. The new
/// file is written under a temporary name and then moved into place.
fn replace_known_host(path: &Path, host: &str, port: u16, key: &PublicKey) -> std::io::Result<()> {
    let stale = stale_lines(path, host, port, key);
    if stale.is_empty() {
        return Err(std::io::Error::other("no conflicting entry found"));
    }
    let text = std::fs::read_to_string(path)?;
    let kept: String = text
        .split_inclusive('\n')
        .enumerate()
        .filter(|(i, _)| !stale.contains(i))
        .map(|(_, l)| l)
        .collect();
    let tmp = path.with_file_name(format!(
        ".{}.dualpal-tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("known_hosts")
    ));
    std::fs::write(&tmp, kept)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    keys::known_hosts::learn_known_hosts_path(host, port, key, &tmp)
        .map_err(|e| std::io::Error::other(e.to_string()))
        .and_then(|_| std::fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

struct Live {
    /// The target server's session.
    handle: Handle<Client>,
    /// Sessions of the jump hosts, kept alive because the target's tunnel
    /// runs through them.
    hops: Vec<Handle<Client>>,
    sftp: SftpSession,
}

pub struct SftpFs {
    id: String,
    name: String,
    params: SftpParams,
    home: String,
    live: Mutex<Arc<Live>>,
}

fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        Some(rest) => crate::places::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(p),
    }
}

async fn open_live(p: &SftpParams) -> Result<Live> {
    // Follow `DUALPAL_HOME` for the default known_hosts file too, so a test
    // or smoke run never learns keys into the real profile (PREP-02).
    let known_hosts = p
        .known_hosts
        .clone()
        .or_else(|| crate::places::home_dir().map(|h| h.join(".ssh").join("known_hosts")));
    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(30)),
        ..Default::default()
    });

    // Jump hosts come first, each reached through the previous one. They
    // sign in with the agent or a key file only: the connection's secret is
    // the target's password or key passphrase, never a jump host's.
    let mut hops: Vec<Handle<Client>> = Vec::new();
    for jump in &p.jumps {
        if matches!(jump.auth, SshAuth::Password) {
            return Err(Error::AuthFailed(format!(
                "{}: a jump host cannot sign in with a password",
                jump.host
            )));
        }
        let user = fill_jump_user(&jump.user, &jump.host, |k| std::env::var(k).ok())?;
        let mut hop = connect_hop(
            &config,
            hops.last(),
            &jump.host,
            jump.port,
            p.trust_fingerprint.clone(),
            &p.trust_host,
            known_hosts.clone(),
        )
        .await?;
        authenticate_hop(&mut hop, &jump.host, &user, &jump.auth).await?;
        hops.push(hop);
    }

    let mut handle = connect_hop(
        &config,
        hops.last(),
        &p.host,
        p.port,
        p.trust_fingerprint.clone(),
        &p.trust_host,
        known_hosts,
    )
    .await?;
    authenticate(&mut handle, &p.host, &p.user, &p.auth, p.secret.as_deref()).await?;

    let channel = handle
        .channel_open_session()
        .await
        .map_err(|e| Error::Connection(format!("could not open a channel: {e}")))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| Error::Connection(format!("the server has no SFTP: {e}")))?;
    // More requests in flight than the default 16 keep a link with a long
    // round trip busy; a longer timeout suits a slow, busy server.
    let sftp_config = russh_sftp::client::Config {
        max_concurrent_reads: 64,
        max_concurrent_writes: 64,
        request_timeout_secs: 30,
        ..Default::default()
    };
    let sftp = SftpSession::new_with_config(channel.into_stream(), sftp_config)
        .await
        .map_err(|e| Error::Connection(format!("SFTP did not start: {e}")))?;
    Ok(Live { handle, hops, sftp })
}

/// Open the SSH session to `host:port`: directly when `via` is `None`, or
/// through a direct-tcpip tunnel opened on the previous hop's session.
/// Host-key problems name this hop's host.
async fn connect_hop(
    config: &Arc<client::Config>,
    via: Option<&Handle<Client>>,
    host: &str,
    port: u16,
    trust: Option<String>,
    trust_host: &Option<(String, u16)>,
    known_hosts: Option<PathBuf>,
) -> Result<Handle<Client>> {
    let outcome = Arc::new(StdMutex::new(None));
    let handler = Client {
        host: host.to_string(),
        port,
        trust: trust.filter(|_| trust_applies(trust_host, host, port)),
        known_hosts,
        outcome: outcome.clone(),
    };
    let config = config.clone();
    let connecting = async {
        match via {
            None => client::connect(config, (host, port), handler).await,
            Some(hop) => {
                let channel = hop
                    .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
                    .await?;
                client::connect_stream(config, channel.into_stream(), handler).await
            }
        }
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
        Err(_) => Err(Error::Connection(format!("{host}:{port} did not answer"))),
        Ok(Err(e)) => Err(match outcome.lock().unwrap().take() {
            Some(HostCheck::Unknown(fingerprint)) => Error::UnknownHost {
                host: host.to_string(),
                port,
                fingerprint,
            },
            Some(HostCheck::Changed(fingerprint, previous)) => Error::HostKeyChanged {
                host: host.to_string(),
                port,
                fingerprint,
                previous,
            },
            None => Error::Connection(format!("{host}:{port}: {e}")),
        }),
        Ok(Ok(h)) => Ok(h),
    }
}

/// Sign in to one hop. `secret` is the password (Password auth) or the key
/// passphrase; jump hosts get none.
async fn authenticate(
    h: &mut Handle<Client>,
    host: &str,
    user: &str,
    auth: &SshAuth,
    secret: Option<&str>,
) -> Result<()> {
    let ok = match auth {
        SshAuth::Password => {
            let pw = secret.ok_or_else(|| Error::AuthFailed("a password is needed".into()))?;
            password(h, user, pw).await?
        }
        SshAuth::KeyFile { path } => {
            let key = load_key(expand_home(path), secret).map_err(|e| match e {
                keys::Error::KeyIsEncrypted => {
                    Error::AuthFailed(format!("{host}: the key file needs its passphrase"))
                }
                e => Error::AuthFailed(format!("could not read the key file {path}: {e}")),
            })?;
            with_key(h, user, key).await?
        }
        SshAuth::Agent => agent(h, user).await? || default_keys(h, user, secret).await?,
    };
    if ok {
        Ok(())
    } else {
        Err(Error::AuthFailed(rejected_message(host, user, None)))
    }
}

/// One way a jump hop can sign in, in the order it is tried.
#[derive(Debug, PartialEq, Eq)]
enum HopStep<'a> {
    Agent,
    KeyFile(&'a str),
    DefaultKeys,
}

/// The order a jump host tries its sign-in methods: the agent first, then its
/// own key file when one is configured (an `IdentityFile` narrows nothing), then
/// the default key files in `~/.ssh`.
fn hop_auth_order(auth: &SshAuth) -> Vec<HopStep<'_>> {
    let mut steps = vec![HopStep::Agent];
    if let SshAuth::KeyFile { path } = auth {
        steps.push(HopStep::KeyFile(path));
    }
    steps.push(HopStep::DefaultKeys);
    steps
}

/// Sign in to a jump hop with no passphrase (jump hosts never get one). Each
/// method is tried in [`hop_auth_order`]; an encrypted key file is skipped and
/// only reported when nothing else signs in.
async fn authenticate_hop(
    h: &mut Handle<Client>,
    host: &str,
    user: &str,
    auth: &SshAuth,
) -> Result<()> {
    let mut key_problem: Option<String> = None;
    for step in hop_auth_order(auth) {
        let ok = match step {
            HopStep::Agent => agent(h, user).await?,
            HopStep::KeyFile(path) => match load_key(expand_home(path), None) {
                Ok(key) => with_key(h, user, key).await?,
                Err(keys::Error::KeyIsEncrypted) => {
                    key_problem = Some(format!(
                        "the key file {path} needs a passphrase, which a jump host cannot take"
                    ));
                    false
                }
                Err(e) => {
                    key_problem = Some(format!("could not read the key file {path}: {e}"));
                    false
                }
            },
            HopStep::DefaultKeys => default_keys(h, user, None).await?,
        };
        if ok {
            return Ok(());
        }
    }
    Err(Error::AuthFailed(rejected_message(
        host,
        user,
        key_problem.as_deref(),
    )))
}

/// The user name for a jump hop: the entry's own, else the local user name
/// (`USER`, then `USERNAME` on Windows, then `LOGNAME`), as OpenSSH does.
/// `env` is the environment lookup, so tests can pass their own.
pub(crate) fn fill_jump_user(
    user: &str,
    host: &str,
    env: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    let user = user.trim();
    if !user.is_empty() {
        return Ok(user.to_string());
    }
    ["USER", "USERNAME", "LOGNAME"]
        .into_iter()
        .find_map(|var| {
            env(var)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
        .ok_or_else(|| {
            Error::AuthFailed(format!("no user name for jump host {host}: use user@host"))
        })
}

/// The sign-in refusal, naming the user only when there is one.
fn rejected_message(host: &str, user: &str, extra: Option<&str>) -> String {
    let who = if user.trim().is_empty() {
        String::new()
    } else {
        format!(" for {user}")
    };
    let mut msg = format!("{host}: the server did not accept the sign-in{who}");
    if let Some(extra) = extra {
        msg.push_str("; ");
        msg.push_str(extra);
    }
    msg
}

fn conn_err(e: russh::Error) -> Error {
    Error::Connection(e.to_string())
}

async fn password(h: &mut Handle<Client>, user: &str, pw: &str) -> Result<bool> {
    if h.authenticate_password(user, pw)
        .await
        .map_err(conn_err)?
        .success()
    {
        return Ok(true);
    }
    // Many servers only offer keyboard-interactive; answer its prompts with the password.
    let mut reply = h
        .authenticate_keyboard_interactive_start(user, None)
        .await
        .map_err(conn_err)?;
    for _ in 0..4 {
        match reply {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers = prompts.iter().map(|_| pw.to_string()).collect();
                reply = h
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                    .map_err(conn_err)?;
            }
        }
    }
    Ok(false)
}

async fn with_key(h: &mut Handle<Client>, user: &str, key: keys::PrivateKey) -> Result<bool> {
    let hash = h
        .best_supported_rsa_hash()
        .await
        .map_err(conn_err)?
        .flatten();
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
    Ok(h.authenticate_publickey(user, key)
        .await
        .map_err(conn_err)?
        .success())
}

async fn default_keys(
    h: &mut Handle<Client>,
    user: &str,
    passphrase: Option<&str>,
) -> Result<bool> {
    let Some(ssh) = crate::places::home_dir().map(|d| d.join(".ssh")) else {
        return Ok(false);
    };
    for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let path = ssh.join(name);
        if !path.exists() {
            continue;
        }
        if let Ok(key) = load_key(&path, passphrase) {
            if with_key(h, user, key).await? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn agent(h: &mut Handle<Client>, user: &str) -> Result<bool> {
    #[cfg(unix)]
    let client = keys::agent::client::AgentClient::connect_env()
        .await
        .map(|c| c.dynamic());
    #[cfg(windows)]
    let client =
        match keys::agent::client::AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent")
            .await
        {
            Ok(c) => Ok(c.dynamic()),
            Err(_) => keys::agent::client::AgentClient::connect_pageant()
                .await
                .map(|c| c.dynamic()),
        };
    let Ok(mut client) = client else {
        return Ok(false);
    };
    let Ok(ids) = client.request_identities().await else {
        return Ok(false);
    };
    let hash = h
        .best_supported_rsa_hash()
        .await
        .map_err(conn_err)?
        .flatten();
    for id in ids {
        let keys::agent::AgentIdentity::PublicKey { key, .. } = id else {
            continue;
        };
        if let Ok(r) = h
            .authenticate_publickey_with(user, key, hash, &mut client)
            .await
        {
            if r.success() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn map_err(path: &str, e: SftpError) -> Error {
    match &e {
        SftpError::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => Error::NotFound(path.to_string()),
            StatusCode::PermissionDenied => Error::PermissionDenied(path.to_string()),
            _ => Error::Io {
                path: path.to_string(),
                source: std::io::Error::other(s.error_message.clone()),
            },
        },
        _ => Error::Io {
            path: path.to_string(),
            source: std::io::Error::other(e.to_string()),
        },
    }
}

fn ms(secs: Option<u32>) -> Option<i64> {
    secs.map(|s| s as i64 * 1000)
}

fn kind_of(a: &FileAttributes) -> EntryKind {
    if a.is_dir() {
        EntryKind::Dir
    } else if a.is_regular() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

fn to_entry(
    path: String,
    name: String,
    a: &FileAttributes,
    target: Option<&FileAttributes>,
) -> Entry {
    let symlink = a.is_symlink();
    let eff = target.unwrap_or(a);
    let mode = eff.permissions.map(|m| m & 0o7777);
    Entry {
        hidden: name.starts_with('.'),
        name,
        path,
        kind: if symlink && target.is_none() {
            EntryKind::Other
        } else {
            kind_of(eff)
        },
        symlink,
        size: eff.size.unwrap_or(0),
        modified_ms: ms(eff.mtime),
        created_ms: None,
        readonly: mode.is_some_and(|m| m & 0o222 == 0),
        mode,
    }
}

impl SftpFs {
    pub async fn connect(id: String, name: String, params: SftpParams) -> Result<Self> {
        let params = params.normalized();
        let live = open_live(&params).await?;
        let home = live
            .sftp
            .canonicalize(".")
            .await
            .map(|h| posix::normalize(&h))
            .unwrap_or_else(|_| "/".to_string());
        Ok(Self {
            id,
            name,
            // The fingerprint is in known_hosts now; reconnects check it there.
            params: SftpParams {
                trust_fingerprint: None,
                ..params
            },
            home,
            live: Mutex::new(Arc::new(live)),
        })
    }

    /// The user's home folder on the server.
    pub fn home(&self) -> &str {
        &self.home
    }

    /// The SFTP session, reconnecting first if the connection dropped.
    async fn sftp(&self) -> Result<Arc<Live>> {
        let mut live = self.live.lock().await;
        if live.handle.is_closed() {
            *live = Arc::new(open_live(&self.params).await?);
        }
        Ok(live.clone())
    }

    pub async fn disconnect(&self) {
        let live = self.live.lock().await;
        let _ = live.sftp.close().await;
        let _ = live
            .handle
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        // Innermost hop first: the target's tunnel runs through the last one.
        for hop in live.hops.iter().rev() {
            let _ = hop
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        }
    }
}

#[async_trait]
impl FileSystem for SftpFs {
    fn id(&self) -> &str {
        &self.id
    }

    fn display_name(&self) -> String {
        self.name.clone()
    }

    fn join(&self, dir: &str, name: &str) -> String {
        posix::join(dir, name)
    }

    fn parent(&self, path: &str) -> Option<String> {
        posix::parent(path)
    }

    fn file_name(&self, path: &str) -> Option<String> {
        posix::file_name(path)
    }

    fn is_within(&self, path: &str, ancestor: &str) -> bool {
        posix::is_within(path, ancestor)
    }

    async fn list(&self, dir: &str) -> Result<Vec<Entry>> {
        let live = self.sftp().await?;
        let rd = live.sftp.read_dir(dir).await.map_err(|e| map_err(dir, e))?;
        let mut out = Vec::new();
        for item in rd {
            let name = item.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let path = posix::join(dir, &name);
            let attrs = item.metadata();
            let target = if attrs.is_symlink() {
                live.sftp.metadata(path.clone()).await.ok()
            } else {
                None
            };
            out.push(to_entry(path, name, &attrs, target.as_ref()));
        }
        Ok(out)
    }

    async fn stat(&self, path: &str) -> Result<Entry> {
        let live = self.sftp().await?;
        let attrs = live
            .sftp
            .symlink_metadata(path)
            .await
            .map_err(|e| map_err(path, e))?;
        let target = if attrs.is_symlink() {
            live.sftp.metadata(path).await.ok()
        } else {
            None
        };
        let name = posix::file_name(path).unwrap_or_else(|| "/".to_string());
        Ok(to_entry(path.to_string(), name, &attrs, target.as_ref()))
    }

    async fn create_dir(&self, path: &str) -> Result<()> {
        let live = self.sftp().await?;
        if let Err(e) = live.sftp.create_dir(path).await {
            // SFTP v3 reports "already exists" as a generic failure.
            if live.sftp.symlink_metadata(path).await.is_ok() {
                return Err(Error::AlreadyExists(path.to_string()));
            }
            return Err(map_err(path, e));
        }
        Ok(())
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        let live = self.sftp().await?;
        live.sftp
            .remove_file(path)
            .await
            .map_err(|e| map_err(path, e))
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        let live = self.sftp().await?;
        live.sftp
            .remove_dir(path)
            .await
            .map_err(|e| map_err(path, e))
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        // Like a local rename, replace an existing file but never a folder.
        // SFTP v3 refuses to rename onto an existing name, so the existing
        // file is first moved aside, and put back if the rename fails: the
        // original is never lost, even if the connection drops midway.
        let live = self.sftp().await?;
        let Ok(existing) = live.sftp.symlink_metadata(to).await else {
            return live
                .sftp
                .rename(from, to)
                .await
                .map_err(|e| map_err(from, e));
        };
        if existing.is_dir() {
            return Err(Error::AlreadyExists(to.to_string()));
        }
        let parent = posix::parent(to).unwrap_or_else(|| "/".into());
        // Not built from the name, which may already be close to the
        // server's limit on a name's length.
        let backup = posix::join(
            &parent,
            &format!(".dualpal-old-{}", uuid::Uuid::new_v4().simple()),
        );
        live.sftp
            .rename(to, backup.as_str())
            .await
            .map_err(|e| map_err(to, e))?;
        match live.sftp.rename(from, to).await {
            Ok(()) => {
                let _ = live.sftp.remove_file(backup).await;
                Ok(())
            }
            Err(e) => {
                let _ = live.sftp.rename(backup, to).await;
                Err(map_err(from, e))
            }
        }
    }

    async fn open_read(&self, path: &str) -> Result<Reader> {
        let live = self.sftp().await?;
        let f = live.sftp.open(path).await.map_err(|e| map_err(path, e))?;
        Ok(Box::new(f))
    }

    async fn open_read_at(&self, path: &str, offset: u64) -> Result<Reader> {
        use tokio::io::AsyncSeekExt;
        let live = self.sftp().await?;
        let mut f = live.sftp.open(path).await.map_err(|e| map_err(path, e))?;
        // Reading past the end is an invalid request, as on the local disk
        // (VFS-CON-020).
        let len = f
            .metadata()
            .await
            .map_err(|e| map_err(path, e))?
            .size
            .unwrap_or(0);
        if offset > len {
            return Err(Error::Invalid(format!(
                "reading {path} from byte {offset}, but it is {len} bytes"
            )));
        }
        f.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|e| Error::io(path, e))?;
        Ok(Box::new(f))
    }

    fn seekable_reads(&self) -> bool {
        true
    }

    fn resumable_writes(&self) -> bool {
        true
    }

    async fn open_write_at(&self, path: &str, offset: u64) -> Result<Writer> {
        use tokio::io::AsyncSeekExt;
        let live = self.sftp().await?;
        let mut f = live
            .sftp
            .open_with_flags(path, OpenFlags::WRITE)
            .await
            .map_err(|e| map_err(path, e))?;
        f.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|e| Error::io(path, e))?;
        Ok(Box::new(f))
    }

    fn parallel_transfers(&self) -> usize {
        4
    }

    fn copies_modes(&self) -> bool {
        true
    }

    async fn open_write(&self, path: &str) -> Result<Writer> {
        let live = self.sftp().await?;
        let f = live
            .sftp
            .open_with_flags(
                path,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            )
            .await
            .map_err(|e| map_err(path, e))?;
        Ok(Box::new(f))
    }

    async fn open_write_new(&self, path: &str) -> Result<Writer> {
        let live = self.sftp().await?;
        let opened = live
            .sftp
            .open_with_flags(
                path,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            )
            .await;
        match opened {
            Ok(f) => Ok(Box::new(f)),
            // SFTP v3 reports an existing file as a plain failure.
            Err(e) => match self.exists(path).await {
                Ok(true) => Err(Error::AlreadyExists(path.to_string())),
                _ => Err(map_err(path, e)),
            },
        }
    }

    async fn set_mode(&self, path: &str, mode: u32) -> Result<()> {
        let live = self.sftp().await?;
        let attrs = FileAttributes {
            permissions: Some(mode & 0o7777),
            ..FileAttributes::empty()
        };
        live.sftp
            .set_metadata(path, attrs)
            .await
            .map_err(|e| map_err(path, e))
    }

    async fn set_modified(&self, path: &str, modified_ms: i64) -> Result<()> {
        let live = self.sftp().await?;
        let secs = (modified_ms / 1000).clamp(0, u32::MAX as i64) as u32;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(secs);
        let attrs = FileAttributes {
            mtime: Some(secs),
            atime: Some(now),
            ..FileAttributes::empty()
        };
        live.sftp
            .set_metadata(path, attrs)
            .await
            .map_err(|e| map_err(path, e))
    }
}

/// Hosts from an OpenSSH client config file (`~/.ssh/config`), for the
/// "add connection" dialog. Wildcard patterns are skipped. `jumps` holds the
/// `ProxyJump` hops. `ProxyCommand` is not supported.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConfigHost {
    pub alias: String,
    pub host_name: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub jumps: Vec<JumpHost>,
    /// Set when the host's `ProxyJump` is malformed; `jumps` is then empty
    /// (no partial chain is ever used). Holds the offending text.
    pub jumps_error: Option<String>,
}

pub fn ssh_config_hosts(path: Option<&Path>) -> Vec<SshConfigHost> {
    let path = match path {
        Some(p) => p.to_path_buf(),
        None => match crate::places::home_dir() {
            Some(h) => h.join(".ssh").join("config"),
            None => return Vec::new(),
        },
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_ssh_config(&text)
}

/// One entry of a `ProxyJump` value, before the defaults are filled in.
#[derive(Debug, PartialEq, Eq)]
struct JumpRef {
    user: Option<String>,
    host: String,
    port: Option<u16>,
}

/// `[user@]host[:port]` or `ssh://[user@]host[:port]` (OpenSSH accepts both),
/// with IPv6 in brackets (`[::1]:22`). Bare IPv6 (`fe80::1`) is also taken as a
/// host with the default port, since with more than one colon there is no
/// port to split off; a port needs brackets.
fn parse_jump_ref(entry: &str) -> Option<JumpRef> {
    let entry = entry.trim();
    let entry = entry
        .strip_prefix("ssh://")
        .or_else(|| entry.strip_prefix("SSH://"))
        .unwrap_or(entry);
    let (user, rest) = match entry.rsplit_once('@') {
        Some((user, rest)) => {
            let user = user.trim();
            if user.is_empty() {
                return None;
            }
            (Some(user.to_string()), rest)
        }
        None => (None, entry),
    };
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (host, after) = inner.split_once(']')?;
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':')?.parse::<u16>().ok()?),
        };
        (host, port)
    } else if rest.matches(':').count() == 1 {
        let (host, port) = rest.split_once(':')?;
        (host, Some(port.parse::<u16>().ok()?))
    } else {
        (rest, None)
    };
    let host = host.trim();
    if host.is_empty() || port == Some(0) || host.contains(char::is_whitespace) {
        return None;
    }
    Some(JumpRef {
        user,
        host: host.to_string(),
        port,
    })
}

/// Parse the comma-separated entries of a `ProxyJump` value. `none` gives an
/// empty list. If ANY entry is malformed the whole value is invalid: the error
/// is the offending entry's text, and no partial chain is returned.
fn parse_jump_refs(spec: &str) -> std::result::Result<Vec<JumpRef>, String> {
    if spec.trim().eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    spec.split(',')
        .map(|entry| parse_jump_ref(entry).ok_or_else(|| entry.trim().to_string()))
        .collect()
}

/// Parse an OpenSSH `ProxyJump` value: comma-separated `[user@]host[:port]`
/// (or `ssh://` URLs) entries, first hop first. Default port 22, empty user,
/// agent sign-in. `none` means no jump hosts. If any entry is malformed the
/// result is `Err` with that entry's text.
pub fn parse_jump_spec(spec: &str) -> std::result::Result<Vec<JumpHost>, String> {
    Ok(parse_jump_refs(spec)?
        .into_iter()
        .map(|r| JumpHost {
            host: r.host,
            port: r.port.unwrap_or(22),
            user: r.user.unwrap_or_default(),
            auth: SshAuth::Agent,
        })
        .collect())
}

/// Resolve a `ProxyJump` value against the Host blocks of the same file. An
/// entry naming a block (matched case-insensitively, as OpenSSH does) takes
/// that block's HostName, User, Port and IdentityFile; values written in the
/// entry itself win. An IdentityFile is only a key to try: the hop still tries
/// the agent first and the default keys after it.
fn resolve_jumps(
    spec: &str,
    hosts: &[SshConfigHost],
) -> std::result::Result<Vec<JumpHost>, String> {
    Ok(parse_jump_refs(spec)?
        .into_iter()
        .map(
            |r| match hosts.iter().find(|h| h.alias.eq_ignore_ascii_case(&r.host)) {
                Some(block) => JumpHost {
                    host: block.host_name.clone(),
                    port: r.port.or(block.port).unwrap_or(22),
                    user: r.user.or_else(|| block.user.clone()).unwrap_or_default(),
                    auth: match &block.identity_file {
                        Some(path) => SshAuth::KeyFile { path: path.clone() },
                        None => SshAuth::Agent,
                    },
                },
                None => JumpHost {
                    host: r.host,
                    port: r.port.unwrap_or(22),
                    user: r.user.unwrap_or_default(),
                    auth: SshAuth::Agent,
                },
            },
        )
        .collect())
}

pub fn parse_ssh_config(text: &str) -> Vec<SshConfigHost> {
    let mut out: Vec<SshConfigHost> = Vec::new();
    // The raw `ProxyJump` value of each entry in `out`, resolved after the loop.
    let mut proxy: Vec<Option<String>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (
                k.to_ascii_lowercase(),
                v.trim_start_matches(['=', ' ', '\t'])
                    .trim()
                    .trim_matches('"'),
            ),
            None => continue,
        };
        match key.as_str() {
            "host" => {
                current.clear();
                for alias in value.split_whitespace() {
                    if alias.contains(['*', '?', '!']) {
                        continue;
                    }
                    current.push(out.len());
                    out.push(SshConfigHost {
                        alias: alias.to_string(),
                        host_name: alias.to_string(),
                        ..Default::default()
                    });
                    proxy.push(None);
                }
            }
            "match" => current.clear(),
            "hostname" => current
                .iter()
                .for_each(|&i| out[i].host_name = value.to_string()),
            "user" => current
                .iter()
                .for_each(|&i| out[i].user = Some(value.to_string())),
            "port" => current
                .iter()
                .for_each(|&i| out[i].port = value.parse().ok()),
            "identityfile" => current.iter().for_each(|&i| {
                if out[i].identity_file.is_none() {
                    out[i].identity_file = Some(value.to_string());
                }
            }),
            "proxyjump" => current.iter().for_each(|&i| {
                if proxy[i].is_none() {
                    proxy[i] = Some(value.to_string());
                }
            }),
            _ => {}
        }
    }
    // Second pass: a ProxyJump alias can name a Host block later in the file.
    // A malformed value leaves the host with no jumps at all and says why.
    let resolved: Vec<std::result::Result<Vec<JumpHost>, String>> = proxy
        .iter()
        .map(|spec| match spec {
            Some(spec) => resolve_jumps(spec, &out),
            None => Ok(Vec::new()),
        })
        .collect();
    for (host, jumps) in out.iter_mut().zip(resolved) {
        match jumps {
            Ok(jumps) => host.jumps = jumps,
            Err(bad) => host.jumps_error = Some(bad),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// CON-016
    fn parses_ssh_config() {
        let hosts = parse_ssh_config(
            "Host *\n  ServerAliveInterval 30\n\nHost web prod\n  HostName example.com\n  User deploy\n  Port 2222\n  IdentityFile ~/.ssh/id_web\n\nHost=box\nHostName=10.0.0.2\n",
        );
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].alias, "web");
        assert_eq!(hosts[1].alias, "prod");
        assert_eq!(hosts[1].host_name, "example.com");
        assert_eq!(hosts[1].port, Some(2222));
        assert_eq!(hosts[0].identity_file.as_deref(), Some("~/.ssh/id_web"));
        assert_eq!(hosts[2].host_name, "10.0.0.2");
        assert_eq!(hosts[2].user, None);
    }

    #[test]
    fn trust_for_one_host_does_not_apply_to_another() {
        let jump = Some(("jump.example.com".to_string(), 2222));
        // The confirmed jump does not cover the target, even on the same sshd.
        assert!(!trust_applies(&jump, "127.0.0.1", 22));
        assert!(!trust_applies(&jump, "jump.example.com", 22));
        assert!(!trust_applies(&jump, "other.example.com", 2222));
        // Same host and port, ignoring case and surrounding spaces.
        assert!(trust_applies(&jump, "jump.example.com", 2222));
        assert!(trust_applies(&jump, "  JUMP.Example.COM ", 2222));
        // No trust host: the old behaviour, applies to every hop.
        assert!(trust_applies(&None, "127.0.0.1", 22));
        assert!(trust_applies(&None, "jump.example.com", 2222));
    }

    #[test]
    /// CON-016
    fn host_field_accepts_user_at_host() {
        let p = |host: &str, user: &str| {
            SftpParams {
                host: host.into(),
                port: 22,
                user: user.into(),
                auth: SshAuth::Agent,
                secret: None,
                trust_fingerprint: None,
                trust_host: None,
                known_hosts: None,
                jumps: Vec::new(),
            }
            .normalized()
        };
        let a = p("root@10.73.141.187", "root");
        assert_eq!(
            (a.host.as_str(), a.user.as_str()),
            ("10.73.141.187", "root")
        );
        let b = p(" admin@nas.local ", "");
        assert_eq!((b.host.as_str(), b.user.as_str()), ("nas.local", "admin"));
        let c = p("example.com", "me");
        assert_eq!((c.host.as_str(), c.user.as_str()), ("example.com", "me"));
    }

    #[test]
    /// CON-014
    fn key_files_in_utf16_or_with_bom_are_read() {
        let pem =
            "-----BEGIN OPENSSH PRIVATE KEY-----\r\nabc\r\n-----END OPENSSH PRIVATE KEY-----\r\n";
        let want = "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n";
        let le: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(pem.encode_utf16().flat_map(|u| u.to_le_bytes()))
            .collect();
        assert_eq!(key_text(&le), want);
        let be: Vec<u8> = pem.encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
        assert_eq!(key_text(&be), want);
        let bom: Vec<u8> = [0xEF, 0xBB, 0xBF].into_iter().chain(pem.bytes()).collect();
        assert_eq!(key_text(&bom), want);
        assert_eq!(key_text(pem.as_bytes()), want);
    }

    #[test]
    /// A changed host key is replaced only for that host, leaving comments,
    /// other hosts and the file's other lines alone.
    fn changed_host_key_is_replaced_in_place() {
        let old = "AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";
        let new = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
        let other = "pijul.org ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X\n";
        let comment = "# example.com ssh-ed25519 kept as written\n";
        // The hashed entry is example.com, port 22.
        let hashed = format!(
            "|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= ssh-ed25519 {old}\n"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("{comment}{other}{comment}{hashed}{other}")).unwrap();
        let old_key = keys::parse_public_key_base64(old).unwrap();
        let new_key = keys::parse_public_key_base64(new).unwrap();

        assert!(matches!(
            keys::check_known_hosts_path("example.com", 22, &new_key, &path),
            Err(keys::Error::KeyChanged { .. })
        ));
        assert_eq!(
            recorded_fingerprint(&path, "example.com", 22, &new_key),
            Some(fingerprint(&old_key))
        );
        // Another host with no conflict is left alone and reports an error.
        assert!(replace_known_host(&path, "nowhere.test", 22, &new_key).is_err());

        replace_known_host(&path, "example.com", 22, &new_key).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            format!("{comment}{other}{comment}{other}example.com ssh-ed25519 {new}\n")
        );
        assert!(keys::check_known_hosts_path("example.com", 22, &new_key, &path).unwrap());
        assert!(!dir.path().join(".known_hosts.dualpal-tmp").exists());
    }

    #[test]
    /// CON-JUMP-3
    fn parses_jump_specs() {
        let one = parse_jump_spec("bastion").unwrap();
        assert_eq!(
            one,
            vec![JumpHost {
                host: "bastion".into(),
                port: 22,
                user: String::new(),
                auth: SshAuth::Agent,
            }]
        );

        let full = parse_jump_spec("deploy@gw.example.com:2222").unwrap();
        assert_eq!(full.len(), 1);
        assert_eq!(full[0].host, "gw.example.com");
        assert_eq!(full[0].port, 2222);
        assert_eq!(full[0].user, "deploy");

        let chain = parse_jump_spec("a@one, two:2200 ,[::1]:2022,three").unwrap();
        let hosts: Vec<(&str, u16, &str)> = chain
            .iter()
            .map(|j| (j.host.as_str(), j.port, j.user.as_str()))
            .collect();
        assert_eq!(
            hosts,
            vec![
                ("one", 22, "a"),
                ("two", 2200, ""),
                ("::1", 2022, ""),
                ("three", 22, ""),
            ]
        );
    }

    #[test]
    /// CON-JUMP-3
    fn jump_spec_none_and_malformed_entries() {
        assert!(parse_jump_spec("none").unwrap().is_empty());
        assert!(parse_jump_spec(" NONE ").unwrap().is_empty());
        // One malformed entry makes the whole value invalid: no shortened chain.
        for bad in [
            "good,@nouser",
            "good,host:notaport",
            "host:0,ok",
            "good,,ok",
            "user@,ok:22",
            "ok,a b",
        ] {
            assert!(parse_jump_spec(bad).is_err(), "{bad} should be invalid");
        }
        assert_eq!(
            parse_jump_spec("good,host:notaport").unwrap_err(),
            "host:notaport"
        );
        // Bare IPv6 is a host with the default port; a port needs brackets.
        let bare = parse_jump_spec("fe80::1").unwrap();
        assert_eq!((bare[0].host.as_str(), bare[0].port), ("fe80::1", 22));
    }

    #[test]
    fn jump_spec_accepts_ssh_urls() {
        let urls = parse_jump_spec("ssh://deploy@gw.example.com:2222, ssh://edge").unwrap();
        let got: Vec<(&str, u16, &str)> = urls
            .iter()
            .map(|j| (j.host.as_str(), j.port, j.user.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![("gw.example.com", 2222, "deploy"), ("edge", 22, "")]
        );
        assert!(parse_jump_spec("ssh://").is_err());
    }

    #[test]
    fn malformed_proxy_jump_gives_no_chain_and_an_error() {
        let hosts = parse_ssh_config(
            "Host gw\n  HostName gateway.example.com\n\n\
             Host bad\n  HostName 10.0.0.9\n  ProxyJump gw,host:notaport\n\n\
             Host good\n  HostName 10.0.0.8\n  ProxyJump gw\n",
        );
        let by = |alias: &str| hosts.iter().find(|h| h.alias == alias).unwrap();
        assert!(by("bad").jumps.is_empty(), "no partial chain");
        assert_eq!(by("bad").jumps_error.as_deref(), Some("host:notaport"));
        assert_eq!(by("good").jumps.len(), 1);
        assert_eq!(by("good").jumps_error, None);
    }

    #[test]
    fn proxy_jump_alias_match_ignores_case() {
        let hosts = parse_ssh_config(
            "Host GW\n  HostName gateway.example.com\n  User jumper\n\n\
             Host inner\n  HostName 10.0.0.5\n  ProxyJump gw\n",
        );
        let inner = hosts.iter().find(|h| h.alias == "inner").unwrap();
        assert_eq!(inner.jumps[0].host, "gateway.example.com");
        assert_eq!(inner.jumps[0].user, "jumper");
    }

    #[test]
    fn jump_user_is_filled_from_the_environment() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        // The entry's own user always wins.
        assert_eq!(
            fill_jump_user("ann", "gw", env(&[("USER", "bob")])).unwrap(),
            "ann"
        );
        // USER first, then USERNAME (Windows), then LOGNAME.
        assert_eq!(
            fill_jump_user("", "gw", env(&[("USER", "bob")])).unwrap(),
            "bob"
        );
        assert_eq!(
            fill_jump_user("", "gw", env(&[("USERNAME", "carol"), ("LOGNAME", "x")])).unwrap(),
            "carol"
        );
        assert_eq!(
            fill_jump_user("", "gw", env(&[("LOGNAME", "dan")])).unwrap(),
            "dan"
        );
        // Blank values do not count.
        assert_eq!(
            fill_jump_user("", "gw", env(&[("USER", "  "), ("LOGNAME", "eve")])).unwrap(),
            "eve"
        );
        // Nothing to fill from: a clear error, never a blank user name.
        let err = fill_jump_user("", "gw.example.com", env(&[])).unwrap_err();
        assert_eq!(
            err.to_string(),
            "sign-in failed: no user name for jump host gw.example.com: use user@host"
        );
    }

    #[test]
    fn rejection_names_the_user_only_when_there_is_one() {
        assert_eq!(
            rejected_message("gw", "ann", None),
            "gw: the server did not accept the sign-in for ann"
        );
        assert_eq!(
            rejected_message("gw", "  ", None),
            "gw: the server did not accept the sign-in"
        );
        assert_eq!(
            rejected_message("gw", "", Some("the key file k needs a passphrase")),
            "gw: the server did not accept the sign-in; the key file k needs a passphrase"
        );
    }

    #[test]
    fn jump_hop_tries_agent_then_key_file_then_default_keys() {
        let key = SshAuth::KeyFile {
            path: "~/.ssh/id_gw".into(),
        };
        assert_eq!(
            hop_auth_order(&key),
            vec![
                HopStep::Agent,
                HopStep::KeyFile("~/.ssh/id_gw"),
                HopStep::DefaultKeys
            ]
        );
        assert_eq!(
            hop_auth_order(&SshAuth::Agent),
            vec![HopStep::Agent, HopStep::DefaultKeys]
        );
    }

    #[test]
    /// CON-JUMP-4
    fn parses_proxy_jump_and_resolves_aliases() {
        let hosts = parse_ssh_config(
            "Host gw\n  HostName gateway.example.com\n  User jumper\n  Port 2200\n  IdentityFile ~/.ssh/id_gw\n\n\
             Host inner\n  HostName 10.0.0.5\n  ProxyJump gw\n\n\
             Host direct\n  HostName 10.0.0.6\n  ProxyJump edge.example.com\n\n\
             Host none\n  ProxyJump none\n\n\
             Host *\n  ProxyJump gw\n",
        );
        let by = |alias: &str| hosts.iter().find(|h| h.alias == alias).unwrap();
        assert_eq!(hosts.len(), 4, "the wildcard block is not a host");
        assert!(by("gw").jumps.is_empty());
        assert_eq!(
            by("inner").jumps,
            vec![JumpHost {
                host: "gateway.example.com".into(),
                port: 2200,
                user: "jumper".into(),
                auth: SshAuth::KeyFile {
                    path: "~/.ssh/id_gw".into()
                },
            }]
        );
        assert_eq!(
            by("direct").jumps,
            vec![JumpHost {
                host: "edge.example.com".into(),
                port: 22,
                user: String::new(),
                auth: SshAuth::Agent,
            }]
        );
        assert!(by("none").jumps.is_empty());
    }

    #[test]
    /// CON-JUMP-4
    fn wildcard_only_proxy_jump_is_not_emitted() {
        let hosts = parse_ssh_config("Host *.internal\n  ProxyJump gw\n");
        assert!(hosts.is_empty());
    }
}
