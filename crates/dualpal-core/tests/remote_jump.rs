//! SSH through a jump host (ProxyJump) against the real test server.
//!
//! The test server is reached on the host as `DUALPAL_TEST_SFTP` (the jump
//! host) and, from inside that server's container, the target is
//! `127.0.0.1:22` (the same sshd, seen from the jump's side). Needs the same
//! variables as `remote.rs` (`DUALPAL_TEST_SFTP`, `DUALPAL_TEST_SFTP_KEY`);
//! without them the test returns at once. Runs only in CI with docker.

use dualpal_core::connections::{self, ConnectOptions, Connection, Endpoint, JumpHost, SshAuth};
use dualpal_core::Error;

/// `trust` is a fingerprint the user confirmed for the server `trust_host`.
fn opts(
    known_hosts: &std::path::Path,
    trust: Option<String>,
    trust_host: Option<(String, u16)>,
) -> ConnectOptions {
    ConnectOptions {
        secret: None,
        trust_fingerprint: trust,
        trust_host,
        known_hosts: Some(known_hosts.to_path_buf()),
        known_certs: None,
    }
}

/// Whether known_hosts has a line for `entry` (a host, or `[host]:port`).
fn known_hosts_has(path: &std::path::Path, entry: &str) -> bool {
    let text = std::fs::read_to_string(path).unwrap();
    let prefix = format!("{entry} ");
    text.lines().any(|l| l.starts_with(&prefix))
}

/// DUALPAL_TEST_SFTP=user@host:port, DUALPAL_TEST_SFTP_KEY=/path/to/key.
#[tokio::test]
async fn sftp_target_through_a_jump_host() {
    let Some(target) = dualpal_testkit::remote_env("DUALPAL_TEST_SFTP") else {
        return;
    };
    let key = dualpal_testkit::remote_env("DUALPAL_TEST_SFTP_KEY").expect("DUALPAL_TEST_SFTP_KEY");
    let (user, rest) = target.split_once('@').unwrap();
    let (jump_host, jump_port) = rest.rsplit_once(':').unwrap();
    let jump_port: u16 = jump_port.parse().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let known_hosts = tmp.path().join("known_hosts");

    let conn = Connection {
        id: "jump".into(),
        name: "Target through jump".into(),
        endpoint: Endpoint::Sftp {
            host: "127.0.0.1".into(),
            port: 22,
            user: user.into(),
            auth: SshAuth::KeyFile { path: key.clone() },
            jumps: vec![JumpHost {
                host: jump_host.into(),
                port: jump_port,
                user: user.into(),
                auth: SshAuth::KeyFile { path: key },
            }],
        },
        initial_path: None,
        favorites: vec![],
    };

    // (1) Nothing is trusted yet: the first hop, the jump host, is unknown.
    let jump_fp = match connections::connect(&conn, None, opts(&known_hosts, None, None)).await {
        Err(Error::UnknownHost {
            host,
            port,
            fingerprint,
        }) => {
            assert_eq!((host.as_str(), port), (jump_host, jump_port));
            fingerprint
        }
        Err(e) => panic!("expected the jump host to be unknown, got {e}"),
        Ok(_) => panic!("expected the jump host to be unknown"),
    };
    assert!(jump_fp.starts_with("SHA256:"));

    // (2) Trusting the jump's key, for the jump only, records it. The same
    // sshd is also the target, but that confirmation does not cover it, so
    // the target is still unknown.
    let target_fp = match connections::connect(
        &conn,
        None,
        opts(
            &known_hosts,
            Some(jump_fp),
            Some((jump_host.to_string(), jump_port)),
        ),
    )
    .await
    {
        Err(Error::UnknownHost {
            host,
            port,
            fingerprint,
        }) => {
            assert_eq!((host.as_str(), port), ("127.0.0.1", 22));
            fingerprint
        }
        Err(e) => panic!("expected the target to be unknown, got {e}"),
        Ok(_) => panic!("expected the target to be unknown"),
    };
    // The jump is recorded as `[host]:port` (non-22 port), without the target.
    let jump_entry = if jump_port == 22 {
        jump_host.to_string()
    } else {
        format!("[{jump_host}]:{jump_port}")
    };
    assert!(known_hosts_has(&known_hosts, &jump_entry), "jump entry");
    assert!(!known_hosts_has(&known_hosts, "127.0.0.1"), "no target yet");

    // (3) Trusting the target's key, for the target's own host:port, lets the
    // connection through.
    let c = connections::connect(
        &conn,
        None,
        opts(
            &known_hosts,
            Some(target_fp),
            Some(("127.0.0.1".to_string(), 22)),
        ),
    )
    .await
    .expect("connect through the jump host");
    assert!(known_hosts_has(&known_hosts, "127.0.0.1"), "target entry");
    assert!(
        known_hosts_has(&known_hosts, "[127.0.0.1]:2222"),
        "jump entry"
    );

    // (4) A folder can be listed through the tunnel.
    c.fs.list(&c.start_path)
        .await
        .expect("list the home folder");

    // (5) After the test server drops its SSH sessions, listing reconnects.
    if let Some(drop_cmd) = dualpal_testkit::remote_env("DUALPAL_TEST_SFTP_DROP") {
        let out = std::process::Command::new("sh")
            .args(["-c", &drop_cmd])
            .output()
            .unwrap();
        assert!(out.status.success(), "{drop_cmd}: {out:?}");
        let mut last = None;
        for _ in 0..20 {
            match c.fs.list(&c.start_path).await {
                Ok(_) => {
                    last = None;
                    break;
                }
                Err(e) => {
                    last = Some(e);
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
        }
        assert!(last.is_none(), "reconnect after a drop failed: {last:?}");
    }
}
