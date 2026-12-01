//! Connection, secret and sign-in cases that do not need a server (Phase 1).

use std::sync::Arc;

use dualpal_core::connections::{
    Connection, Connections, Endpoint, JumpHost, MemorySecrets, RemoteFavorite, SecretStore,
    SshAuth,
};
use dualpal_testkit::FailingSecrets;

fn sftp(id: &str, auth: SshAuth) -> Connection {
    Connection {
        id: id.into(),
        name: format!("conn {id}"),
        endpoint: Endpoint::Sftp {
            host: "example.com".into(),
            port: 22,
            user: "me".into(),
            auth,
            jumps: Vec::new(),
        },
        initial_path: None,
        favorites: vec![],
    }
}

/// CON-002 — save, list, get, remove and reorder all persist.
#[test]
fn connections_crud_persists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("connections.json");
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::default());

    let a = sftp("a", SshAuth::Password);
    let b = sftp("b", SshAuth::Agent);
    Connections::open(&path, secrets.clone())
        .save(a.clone(), None)
        .unwrap();
    Connections::open(&path, secrets.clone())
        .save(b.clone(), None)
        .unwrap();

    let c = Connections::open(&path, secrets.clone());
    assert_eq!(c.list().len(), 2);
    assert_eq!(c.get("a").unwrap().name, "conn a");

    c.reorder(&["b".into(), "a".into()]).unwrap();
    let reopened = Connections::open(&path, secrets.clone());
    assert_eq!(reopened.list()[0].id, "b");

    reopened.remove("b").unwrap();
    assert_eq!(reopened.list().len(), 1);
    assert!(reopened.get("b").is_err());
}

/// CON-003 — removing a connection also removes its secret.
#[test]
fn removing_a_connection_removes_its_secret() {
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::default());
    let c = Connections::in_memory(secrets.clone());
    c.save(sftp("a", SshAuth::Password), Some("S3CR3T".into()))
        .unwrap();
    assert_eq!(c.secret("a").unwrap().as_deref(), Some("S3CR3T"));
    c.remove("a").unwrap();
    assert_eq!(c.secret("a").unwrap(), None, "the secret must be gone");
}

/// CON-004 — server favorites can be added and removed.
#[test]
fn server_favorites_add_and_remove() {
    let c = Connections::in_memory(Arc::new(MemorySecrets::default()));
    c.save(sftp("a", SshAuth::Agent), None).unwrap();
    c.add_favorite(
        "a",
        RemoteFavorite {
            name: "Docs".into(),
            path: "/home/me/docs".into(),
        },
    )
    .unwrap();
    assert_eq!(c.get("a").unwrap().favorites.len(), 1);

    c.remove_favorite("a", "/home/me/docs").unwrap();
    assert!(c.get("a").unwrap().favorites.is_empty());
}

/// CON-005 — the file-system id is stable and unique.
#[test]
fn fs_id_is_stable_and_unique() {
    let a = sftp("abc", SshAuth::Agent);
    let b = sftp("xyz", SshAuth::Agent);
    assert_eq!(a.fs_id(), "conn:abc");
    assert_eq!(a.fs_id(), a.fs_id());
    assert_ne!(a.fs_id(), b.fs_id());
}

/// CON-006 — which auth methods need a secret.
#[test]
fn uses_secret_per_auth_method() {
    assert!(sftp("p", SshAuth::Password).uses_secret());
    assert!(!sftp("k", SshAuth::Agent).uses_secret());
    // A key file may carry a passphrase, so the app conservatively asks for
    // a secret even though an unencrypted key needs none.
    assert!(sftp("k", SshAuth::KeyFile { path: "/k".into() }).uses_secret());
    assert!(Connection {
        id: "s3".into(),
        name: "s3".into(),
        endpoint: Endpoint::S3 {
            bucket: "b".into(),
            region: "r".into(),
            endpoint: None,
            access_key_id: "ak".into(),
            path_style: true,
        },
        initial_path: None,
        favorites: vec![],
    }
    .uses_secret());
}

/// CON-007 — each endpoint serialises to the JSON shape the UI expects.
#[test]
fn endpoint_json_shape() {
    let ftp = Connection {
        id: "f".into(),
        name: "f".into(),
        endpoint: Endpoint::Ftp {
            host: "h".into(),
            port: 21,
            user: "u".into(),
            security: dualpal_core::vfs::FtpSecurity::Implicit,
        },
        initial_path: None,
        favorites: vec![],
    };
    insta::assert_json_snapshot!(ftp.endpoint, @r###"
    {
      "type": "ftp",
      "host": "h",
      "port": 21,
      "user": "u",
      "security": "implicit"
    }
    "###);

    let s3 = Endpoint::S3 {
        bucket: "b".into(),
        region: "us-east-1".into(),
        endpoint: Some("http://127.0.0.1:9000".into()),
        access_key_id: "ak".into(),
        path_style: true,
    };
    insta::assert_json_snapshot!(s3, @r###"
    {
      "type": "s3",
      "bucket": "b",
      "region": "us-east-1",
      "endpoint": "http://127.0.0.1:9000",
      "accessKeyId": "ak",
      "pathStyle": true
    }
    "###);
}

/// CON-008 — a failing secret store surfaces the error, never plaintext.
#[test]
fn secret_store_failure_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("connections.json");
    let c = Connections::open(&path, Arc::new(FailingSecrets));
    let err = c
        .save(
            sftp("a", SshAuth::Password),
            Some("plaintext-secret".into()),
        )
        .unwrap_err();
    assert_eq!(err.kind(), "invalid");
    // Nothing was written to disk with the secret in it.
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(!on_disk.contains("plaintext-secret"));
}

fn sftp_with_jumps(jumps: Vec<JumpHost>) -> Connection {
    let mut c = sftp("jump", SshAuth::Agent);
    if let Endpoint::Sftp { jumps: j, .. } = &mut c.endpoint {
        *j = jumps;
    }
    c
}

fn jump(host: &str, auth: SshAuth) -> JumpHost {
    JumpHost {
        host: host.into(),
        port: 22,
        user: "hop".into(),
        auth,
    }
}

/// CON-JUMP-1 — a jump host with a password is refused; an empty jump host
/// name or a zero port is refused too; agent and key file jumps are fine.
#[test]
fn jump_hosts_are_validated() {
    let c = Connections::in_memory(Arc::new(MemorySecrets::default()));
    let with_password = sftp_with_jumps(vec![jump("bastion", SshAuth::Password)]);
    assert!(c.save(with_password, None).is_err());
    let empty_host = sftp_with_jumps(vec![jump("  ", SshAuth::Agent)]);
    assert!(c.save(empty_host, None).is_err());
    let zero_port = sftp_with_jumps(vec![JumpHost {
        port: 0,
        ..jump("bastion", SshAuth::Agent)
    }]);
    assert!(c.save(zero_port, None).is_err());
    let good = sftp_with_jumps(vec![
        jump("bastion", SshAuth::Agent),
        jump(
            "inner",
            SshAuth::KeyFile {
                path: "~/.ssh/id_ed25519".into(),
            },
        ),
    ]);
    assert!(c.save(good, None).is_ok());
}

/// CON-JUMP-2 — an endpoint saved before jump hosts existed loads with none,
/// and an endpoint without jumps does not write the field.
#[test]
fn jumps_are_backward_compatible_in_json() {
    let old =
        r#"{"type":"sftp","host":"example.com","port":22,"user":"me","auth":{"method":"agent"}}"#;
    let endpoint: Endpoint = serde_json::from_str(old).unwrap();
    match &endpoint {
        Endpoint::Sftp { jumps, .. } => assert!(jumps.is_empty()),
        other => panic!("unexpected endpoint {other:?}"),
    }
    let json = serde_json::to_string(&endpoint).unwrap();
    assert!(
        !json.contains("jumps"),
        "empty jumps must not be written: {json}"
    );

    let with = sftp_with_jumps(vec![jump("bastion", SshAuth::Agent)]).endpoint;
    let json = serde_json::to_string(&with).unwrap();
    assert!(json.contains("\"jumps\""), "{json}");
    let back: Endpoint = serde_json::from_str(&json).unwrap();
    assert_eq!(back, with);
}

/// CON-JUMP-5 — a jump host that cannot be reached is named in the error,
/// and nothing is tried on the target. Needs no network: port 1 refuses.
#[tokio::test]
async fn unreachable_jump_host_is_named_in_the_error() {
    let mut c = sftp_with_jumps(vec![jump("127.0.0.1", SshAuth::Agent)]);
    if let Endpoint::Sftp { jumps, port, .. } = &mut c.endpoint {
        jumps[0].port = 1;
        *port = 2;
    }
    let err = dualpal_core::connections::connect(&c, None, Default::default())
        .await
        .err()
        .expect("connecting must fail");
    let text = err.to_string();
    assert!(text.contains("127.0.0.1:1"), "{text}");
    assert!(!text.contains("127.0.0.1:2"), "{text}");
}
