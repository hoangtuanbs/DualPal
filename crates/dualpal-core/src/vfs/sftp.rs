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

use super::{posix, Entry, EntryKind, FileSystem, Owner, Reader, Writer};
use crate::connections::SshAuth;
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
    pub known_hosts: Option<PathBuf>,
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
    handle: Handle<Client>,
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
    let outcome = Arc::new(StdMutex::new(None));
    // Follow `DUALPAL_HOME` for the default known_hosts file too, so a test
    // or smoke run never learns keys into the real profile (PREP-02).
    let known_hosts = p
        .known_hosts
        .clone()
        .or_else(|| crate::places::home_dir().map(|h| h.join(".ssh").join("known_hosts")));
    let handler = Client {
        host: p.host.clone(),
        port: p.port,
        trust: p.trust_fingerprint.clone(),
        known_hosts,
        outcome: outcome.clone(),
    };
    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(30)),
        ..Default::default()
    });
    let connecting = client::connect(config, (p.host.as_str(), p.port), handler);
    let mut handle = match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
        Err(_) => {
            return Err(Error::Connection(format!(
                "{}:{} did not answer",
                p.host, p.port
            )))
        }
        Ok(Err(e)) => {
            return Err(match outcome.lock().unwrap().take() {
                Some(HostCheck::Unknown(fingerprint)) => Error::UnknownHost {
                    host: p.host.clone(),
                    fingerprint,
                },
                Some(HostCheck::Changed(fingerprint, previous)) => Error::HostKeyChanged {
                    host: p.host.clone(),
                    fingerprint,
                    previous,
                },
                None => Error::Connection(format!("{}:{}: {e}", p.host, p.port)),
            })
        }
        Ok(Ok(h)) => h,
    };

    authenticate(&mut handle, p).await?;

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
    Ok(Live { handle, sftp })
}

async fn authenticate(h: &mut Handle<Client>, p: &SftpParams) -> Result<()> {
    let user = p.user.as_str();
    let ok = match &p.auth {
        SshAuth::Password => {
            let pw = p
                .secret
                .clone()
                .ok_or_else(|| Error::AuthFailed("a password is needed".into()))?;
            password(h, user, &pw).await?
        }
        SshAuth::KeyFile { path } => {
            let key = load_key(expand_home(path), p.secret.as_deref()).map_err(|e| match e {
                keys::Error::KeyIsEncrypted => {
                    Error::AuthFailed("the key file needs its passphrase".into())
                }
                e => Error::AuthFailed(format!("could not read the key file {path}: {e}")),
            })?;
            with_key(h, user, key).await?
        }
        SshAuth::Agent => {
            agent(h, user).await? || default_keys(h, user, p.secret.as_deref()).await?
        }
    };
    if ok {
        Ok(())
    } else {
        Err(Error::AuthFailed(format!(
            "the server did not accept the sign-in for {user}"
        )))
    }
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

    async fn owner(&self, path: &str) -> Result<Option<Owner>> {
        let live = self.sftp().await?;
        let meta = live
            .sftp
            .symlink_metadata(path)
            .await
            .map_err(|e| map_err(path, e))?;
        Ok(match (meta.uid, meta.gid) {
            (Some(uid), Some(gid)) => Some(Owner { uid, gid }),
            _ => None,
        })
    }

    async fn set_owner(&self, path: &str, uid: Option<u32>, gid: Option<u32>) -> Result<()> {
        let live = self.sftp().await?;
        // The client sends both ids whenever either is set, and a missing one
        // goes out as 0 (root). Fill the unchanged one in from the item first.
        let (uid, gid) = match (uid, gid) {
            (Some(u), Some(g)) => (Some(u), Some(g)),
            (u, g) => {
                let now = live
                    .sftp
                    .symlink_metadata(path)
                    .await
                    .map_err(|e| map_err(path, e))?;
                (u.or(now.uid), g.or(now.gid))
            }
        };
        let attrs = FileAttributes {
            uid,
            gid,
            ..FileAttributes::empty()
        };
        live.sftp
            .set_metadata(path, attrs)
            .await
            .map_err(|e| map_err(path, e))
    }

    async fn create_symlink(&self, target: &str, link: &str) -> Result<()> {
        let live = self.sftp().await?;
        // OpenSSH's sftp-server reads SYMLINK as (target, link), the reverse of
        // the draft spec, and every client follows it. russh-sftp writes its
        // first argument first on the wire, so the target goes first here.
        live.sftp
            .symlink(target, link)
            .await
            .map_err(|e| map_err(link, e))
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
/// "add connection" dialog. Wildcard patterns are skipped.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConfigHost {
    pub alias: String,
    pub host_name: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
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

pub fn parse_ssh_config(text: &str) -> Vec<SshConfigHost> {
    let mut out: Vec<SshConfigHost> = Vec::new();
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
            _ => {}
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
                known_hosts: None,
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
}
