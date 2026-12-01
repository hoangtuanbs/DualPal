//! SSH through a jump host (ProxyJump) against the real test server.
//!
//! The test server is reached on the host as `DUALPAL_TEST_SFTP` (the jump
//! host) and, from inside that server's container, the target is
//! `127.0.0.1:22` (the same sshd, seen from the jump's side). Needs the same
//! variables as `remote.rs` (`DUALPAL_TEST_SFTP`, `DUALPAL_TEST_SFTP_KEY`);
//! without them the test returns at once. Runs only in CI with docker.

use dualpal_core::connections::{self, ConnectOptions, Connection, Endpoint, JumpHost, SshAuth};
use dualpal_core::Error;

fn opts(known_hosts: &std::path::Path, trust: Option<String>) -> ConnectOptions {
    ConnectOptions {
        secret: None,
        trust_fingerprint: trust,
        known_hosts: Some(known_hosts.to_path_buf()),
        known_certs: None,
    }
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
    let jump_fp = match connections::connect(&conn, None, opts(&known_hosts, None)).await {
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

    // (2) Trusting the jump's key records it; the target is then unknown.
    let target_fp = match connections::connect(&conn, None, opts(&known_hosts, Some(jump_fp))).await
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
    assert!(std::fs::read_to_string(&known_hosts)
        .unwrap()
        .contains(jump_host));

    // (3) Trusting the target's key lets the connection through.
    let c = connections::connect(&conn, None, opts(&known_hosts, Some(target_fp)))
        .await
        .expect("connect through the jump host");
    assert!(std::fs::read_to_string(&known_hosts)
        .unwrap()
        .contains("127.0.0.1"));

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
