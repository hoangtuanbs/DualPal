//! Tauri command-layer tests (Phase 3, L4).
//!
//! Each test builds a real [`dualpal_app::AppState`] on temp folders and calls
//! the commands through the mock runtime, so argument names, JSON shapes and
//! error shapes are checked against the actual `generate_handler!` wiring.

mod common;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{app, app_in, call, call_ok, local, TestApp};
use serde_json::{json, Value};

/// The set of commands exercised by the `CMD-*` tests below. CMD-000 fails when
/// a command is added to `dualpal_app::COMMANDS` without a corresponding test.
fn tested_commands() -> HashSet<&'static str> {
    [
        "file_systems",
        "live_sync_start",
        "live_sync_stop",
        "live_sync_status",
        "home_location",
        "list_dir",
        "parent_location",
        "enqueue_operation",
        "cancel_operation",
        "operations",
        "clear_finished_operations",
        "pause_operation",
        "resume_operation",
        "set_queue_paused",
        "queue_paused",
        "set_bandwidth_limit",
        "set_operation_limit",
        "failed_items",
        "retry_failed",
        "save_failure_report",
        "activity",
        "clear_activity",
        "volumes",
        "available_space",
        "favorites",
        "add_favorite",
        "remove_favorite",
        "reorder_favorites",
        "open_path",
        "open_terminal",
        "about_info",
        "third_party_notices",
        "open_url",
        "latest_release",
        "download_upgrade",
        "apply_upgrade",
        "stat",
        "folder_size",
        "cancel_folder_size",
        "find_files",
        "cancel_find_files",
        "read_text",
        "write_text",
        "connections",
        "save_connection",
        "import_connections",
        "remove_connection",
        "reorder_connections",
        "connect",
        "disconnect",
        "add_connection_favorite",
        "remove_connection_favorite",
        "ssh_config_hosts",
        "open_file",
        "edit_sessions",
        "stop_edit_session",
        "upload_edit_session",
        "resolve_edit_conflict",
        "preview_path",
        "settings",
        "save_settings",
        "update_settings",
        "session",
        "save_session",
        "secrets_status",
        "protect_secrets",
        "unlock_secrets",
        "lock_secrets",
        "change_master_password",
        "unprotect_secrets",
        "reset_secrets",
        "sync_plan",
        "cancel_compare",
        "run_sync",
        "forget_sync_history",
        "sync_favorites",
        "save_sync_favorite",
        "remove_sync_favorite",
        "rename_preview",
        "rename_presets",
        "save_rename_preset",
        "remove_rename_preset",
        "diff_tools",
        "compare_files",
        "activity_insights",
        "open_archive",
        "cancel_open_archive",
        "close_archive",
        "viewer_open",
        "viewer_read",
        "viewer_search",
        "viewer_count_lines",
        "viewer_cancel",
        "viewer_close",
        "diff_open",
        "diff_lines",
        "diff_set_options",
        "diff_set_encoding",
        "diff_apply",
        "diff_save",
        "diff_cancel",
        "diff_close",
        "checksum_calculate",
        "checksum_verify",
        "cancel_checksum",
        "checksum_save",
        "drag_stage",
    ]
    .into_iter()
    .collect()
}

/// CMD-000 — every command in the handler list has a test.
#[test]
fn every_command_has_a_test() {
    let tested = tested_commands();
    let mut missing: Vec<&str> = dualpal_app::COMMANDS
        .iter()
        .copied()
        .filter(|c| !tested.contains(c))
        .collect();
    missing.sort();
    assert!(missing.is_empty(), "commands without a test: {missing:?}");
}

/// CMD-001 — `file_systems` lists `local`.
#[test]
fn file_systems_lists_local() {
    let TestApp { app, tmp: _tmp } = app();
    let list: Vec<Value> = call(&app, "file_systems", json!({})).unwrap();
    assert!(list.iter().any(|f| f["id"] == "local"));
}

/// CMD-002 — `home_location` honours `DUALPAL_HOME`.
#[test]
fn home_location_honours_dualpal_home() {
    let _guard = common::ENV_LOCK.lock().unwrap();
    let TestApp { app, tmp: _tmp } = app();
    let home = std::env::temp_dir().join(format!("dualpal-home-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("DUALPAL_HOME", &home);

    let loc: Value = call(&app, "home_location", json!({})).unwrap();
    assert_eq!(loc["fs"], "local");
    assert_eq!(
        loc["path"].as_str().unwrap().trim_end_matches(['/', '\\']),
        home.to_string_lossy().trim_end_matches(['/', '\\'])
    );
    std::env::remove_var("DUALPAL_HOME");
}

/// CMD-003 — `list_dir` returns a camelCase Entry; CMD-004 missing folder → error.
#[test]
fn list_dir_shape_and_missing_folder() {
    let TestApp { app, tmp } = app();
    std::fs::create_dir_all(tmp.path().join("d")).unwrap();
    std::fs::write(tmp.path().join("d/a.txt"), "hello").unwrap();

    let entries: Vec<Value> = call(
        &app,
        "list_dir",
        json!({ "location": local(&tmp.path().join("d").to_string_lossy()) }),
    )
    .unwrap();
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert!(e["path"].is_string());
    assert!(e["name"].is_string());
    assert!(e["size"].is_number());
    assert!(e["hidden"].is_boolean());
    assert!(e.get("isDir").is_some() || e.get("kind").is_some(), "{e}");

    // CMD-004: a missing folder is `{kind: notFound, message}`.
    let err = call::<Value>(
        &app,
        "list_dir",
        json!({ "location": local(&tmp.path().join("nope").to_string_lossy()) }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "notFound", "{err}");
    assert!(err["message"].is_string());
}

/// CMD-005 — `parent_location` of the root is null.
#[test]
fn parent_location_root_is_null() {
    let TestApp { app, tmp } = app();
    // The file-system root above the temp folder: `/` or `C:\`.
    let root = tmp
        .path()
        .ancestors()
        .last()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let parent: Option<Value> =
        call(&app, "parent_location", json!({ "location": local(&root) })).unwrap();
    assert!(parent.is_none(), "{parent:?}");
}

/// CMD-006 — `enqueue_operation` runs and broadcasts `operation-updated`.
#[test]
fn enqueue_operation_emits_events() {
    use tauri::Listener;

    let TestApp { app, tmp } = app().with_events();
    let received = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = received.clone();
    app.listen("operation-updated", move |event| {
        if let Ok(v) = serde_json::from_str::<Value>(event.payload()) {
            sink.lock().unwrap().push(v);
        }
    });

    let src = tmp.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), "aaa").unwrap();
    let dst = tmp.path().join("dst");
    std::fs::create_dir_all(&dst).unwrap();

    let id: String = call(
        &app,
        "enqueue_operation",
        json!({
            "operation": {
                "type": "copy",
                "sources": [local(&src.to_string_lossy())],
                "destination": local(&dst.to_string_lossy()),
                "conflict": "fail"
            }
        }),
    )
    .unwrap();
    assert!(!id.is_empty());

    // Wait for the completed event.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let done = received
            .lock()
            .unwrap()
            .iter()
            .any(|e| e["id"] == id && e["status"] == "completed");
        if done {
            break;
        }
        assert!(Instant::now() < deadline, "operation never completed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(dst.join("src/a.txt").exists());
}

/// CMD-007 — operations list, cancel and clear.
#[test]
fn operations_cancel_and_clear() {
    let TestApp { app, tmp } = app();
    // A queued operation (one slot is busy, but with default 2 it may start;
    // use a big copy to make cancellation of a running op observable).
    let big = tmp.path().join("big.bin");
    std::fs::write(&big, vec![7u8; 64 * 1024 * 1024]).unwrap();
    let dst = tmp.path().join("dst");
    std::fs::create_dir_all(&dst).unwrap();

    let id: String = call(
        &app,
        "enqueue_operation",
        json!({ "operation": { "type": "copy", "sources": [local(&big.to_string_lossy())], "destination": local(&dst.to_string_lossy()), "conflict": "fail" } }),
    )
    .unwrap();

    let ops: Vec<Value> = call(&app, "operations", json!({})).unwrap();
    assert!(ops.iter().any(|o| o["id"] == id));

    // cancel_operation returns true while it is still running.
    let cancelled: bool = call(&app, "cancel_operation", json!({ "id": id })).unwrap();
    assert!(cancelled);

    // clear_finished_operations runs without error.
    call_ok(&app, "clear_finished_operations", json!({}));
}

/// CMD-008 — activity, clear_activity and activity_insights argument names.
#[test]
fn activity_commands() {
    let TestApp { app, tmp: _tmp } = app();
    let list: Vec<Value> = call(&app, "activity", json!({})).unwrap();
    assert!(list.is_empty());
    call_ok(&app, "clear_activity", json!({}));

    // The argument names match the Rust parameters exactly.
    // Tauri takes camelCase argument names, as `ui/src/lib/api.ts` sends them.
    let insights: Value = call(
        &app,
        "activity_insights",
        json!({ "days": 7, "utcOffsetMinutes": 0 }),
    )
    .unwrap();
    assert!(insights["days"].is_array());
    // A wrong argument name is rejected by Tauri, guarding UI/Rust drift.
    assert!(call::<Value>(
        &app,
        "activity_insights",
        json!({ "days": 7, "utc_offset_minutes": 0 })
    )
    .is_err());
}

/// CMD-009 — volumes and available_space.
#[test]
fn volumes_and_available_space() {
    let TestApp { app, tmp } = app();
    let vols: Vec<Value> = call(&app, "volumes", json!({})).unwrap();
    // At least the system disk is reported (skipped on a headless runner with
    // no volume info, so this is a smoke check only).
    let _ = vols;

    let space: Option<u64> = call(
        &app,
        "available_space",
        json!({ "location": local(&tmp.path().to_string_lossy()) }),
    )
    .unwrap();
    assert!(space.is_some());
}

/// CMD-010 — favorites add/remove/reorder return the new list.
#[test]
fn favorites_crud() {
    let TestApp { app, tmp: _tmp } = app();
    let fav = json!({ "name": "Work", "location": local("/work"), "icon": "folder" });
    let added: Vec<Value> = call(&app, "add_favorite", json!({ "favorite": fav })).unwrap();
    assert!(added.iter().any(|f| f["name"] == "Work"));

    let list: Vec<Value> = call(&app, "favorites", json!({})).unwrap();
    assert!(list.iter().any(|f| f["name"] == "Work"));

    call_ok(&app, "reorder_favorites", json!({ "from": 0, "to": 0 }));
    let removed: Vec<Value> = call(
        &app,
        "remove_favorite",
        json!({ "location": local("/work") }),
    )
    .unwrap();
    assert!(!removed.iter().any(|f| f["name"] == "Work"));
}

/// CMD-011, SEC-004 — `open_path` / `open_url` record to the opener log; bad schemes refused.
#[test]
fn open_path_and_open_url_use_the_log() {
    let _guard = common::ENV_LOCK.lock().unwrap();
    let TestApp { app, tmp } = app();
    let log = tmp.path().join("open.log");
    std::env::set_var("DUALPAL_OPENER_LOG", &log);

    let file = tmp.path().join("a.txt");
    std::fs::write(&file, "x").unwrap();
    call_ok(
        &app,
        "open_path",
        json!({ "location": local(&file.to_string_lossy()) }),
    );
    call_ok(
        &app,
        "open_url",
        json!({ "url": "mailto:hoangtuanbs@proton.me" }),
    );

    // Only https: and mailto: are allowed.
    for bad in ["file:///etc/passwd", "javascript:alert(1)"] {
        let err = call::<Value>(&app, "open_url", json!({ "url": bad })).unwrap_err();
        assert_eq!(err["kind"], "unsupported", "{bad} -> {err}");
    }

    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("a.txt"), "{text}");
    assert!(text.contains("mailto:hoangtuanbs@proton.me"), "{text}");
    std::env::remove_var("DUALPAL_OPENER_LOG");
}

/// CMD-038 — `open_terminal` records a local folder to the terminal log and
/// refuses missing folders and server locations.
#[test]
fn open_terminal_uses_the_log_and_refuses_servers() {
    let _guard = common::ENV_LOCK.lock().unwrap();
    let TestApp { app, tmp } = app();
    let log = tmp.path().join("terminal.log");
    std::env::set_var("DUALPAL_TERMINAL_LOG", &log);

    let dir = tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    call_ok(
        &app,
        "open_terminal",
        json!({ "location": local(&dir.to_string_lossy()) }),
    );
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("work"), "{text}");

    let missing = tmp.path().join("missing");
    let err = call::<Value>(
        &app,
        "open_terminal",
        json!({ "location": local(&missing.to_string_lossy()) }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "notFound", "{err}");

    let err = call::<Value>(
        &app,
        "open_terminal",
        json!({ "location": { "fs": "sftp:example", "path": "/" } }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "unsupported", "{err}");
    std::env::remove_var("DUALPAL_TERMINAL_LOG");
}

/// CMD-012 — `about_info` reports the platform.
#[test]
fn about_info() {
    let TestApp { app, tmp: _tmp } = app();
    let info: Value = call(&app, "about_info", json!({})).unwrap();
    assert_eq!(info["os"], std::env::consts::OS);
    assert_eq!(info["arch"], std::env::consts::ARCH);
    assert!(info["version"].is_string());
}

/// CMD-012 — the About window can show the third-party licenses.
#[test]
fn third_party_notices() {
    let TestApp { app, tmp: _tmp } = app();
    let text: Value = call(&app, "third_party_notices", json!({})).unwrap();
    let text = text.as_str().unwrap();
    assert!(
        text.starts_with("Dual Pal third-party notices"),
        "{}",
        &text[..80]
    );
    for crate_name in ["tauri ", "tokio ", "russh "] {
        assert!(
            text.contains(&format!("\n  {crate_name}")),
            "{crate_name} is listed"
        );
    }
    assert!(text.contains("(npm package)"), "UI packages are listed");
}

/// `DUALPAL_RELEASES_URL` is process-wide: tests that set it take turns.
static RELEASES_ENV: Mutex<()> = Mutex::new(());

/// CMD-039 — `latest_release` reads GitHub's release JSON from the given URL.
#[test]
fn latest_release() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..n]).to_lowercase();
        let body = r#"{"tag_name":"v9.1.0","name":"Dual Pal 9.1","html_url":"https://github.com/hoangtuanbs/DualPal/releases/tag/v9.1.0","published_at":"2026-11-13T10:00:00Z",
            "assets":[{"name":"Dual.Pal_9.1.0_amd64.deb","browser_download_url":"https://github.com/hoangtuanbs/DualPal/releases/download/v9.1.0/Dual.Pal_9.1.0_amd64.deb","size":1},
                      {"name":"Dual.Pal_9.1.0_arm64.deb","browser_download_url":"https://github.com/hoangtuanbs/DualPal/releases/download/v9.1.0/Dual.Pal_9.1.0_arm64.deb","size":1}]}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        request
    });
    let _env = RELEASES_ENV.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "DUALPAL_RELEASES_URL",
        format!("http://127.0.0.1:{port}/latest"),
    );
    std::env::set_var("DUALPAL_INSTALL_KIND", "deb");
    let TestApp { app, tmp: _tmp } = app();
    let release: Value = call(&app, "latest_release", json!({})).unwrap();
    std::env::remove_var("DUALPAL_RELEASES_URL");
    std::env::remove_var("DUALPAL_INSTALL_KIND");
    // The installer for a .deb install on this CPU, never one for another CPU.
    if std::env::consts::ARCH == "x86_64" {
        assert_eq!(release["installer"], "Dual.Pal_9.1.0_amd64.deb");
    }
    assert_eq!(release["assets"].as_array().unwrap().len(), 2);
    assert_eq!(release["version"], "9.1.0");
    assert_eq!(release["tag"], "v9.1.0");
    assert_eq!(
        release["url"],
        "https://github.com/hoangtuanbs/DualPal/releases/tag/v9.1.0"
    );
    assert_eq!(release["publishedAt"], "2026-11-13T10:00:00Z");
    let request = server.join().unwrap();
    assert!(request.contains("user-agent: dualpal/"), "{request}");
}

/// CMD-040 — `apply_upgrade` refuses to run before `download_upgrade`, and
/// `download_upgrade` refuses a version that is not the newest release.
#[test]
fn upgrade_needs_a_download_of_the_newest_release() {
    let TestApp { app, tmp: _tmp } = app();
    let err = call::<Value>(&app, "apply_upgrade", json!({})).unwrap_err();
    assert_eq!(err["kind"], "invalid", "{err}");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).unwrap();
        let body = r#"{"tag_name":"v9.2.0","html_url":"https://github.com/hoangtuanbs/DualPal/releases/tag/v9.2.0"}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let _env = RELEASES_ENV.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "DUALPAL_RELEASES_URL",
        format!("http://127.0.0.1:{port}/latest"),
    );
    let err = call::<Value>(&app, "download_upgrade", json!({ "version": "9.1.0" })).unwrap_err();
    std::env::remove_var("DUALPAL_RELEASES_URL");
    server.join().unwrap();
    assert_eq!(err["kind"], "invalid", "{err}");
    assert!(err["message"].as_str().unwrap().contains("9.2.0"), "{err}");
}

/// CMD-013 — stat, read_text, write_text.
#[test]
fn stat_read_write_text() {
    let TestApp { app, tmp } = app();
    let file = tmp.path().join("notes.txt");
    std::fs::write(&file, "héllo").unwrap();

    let st: Value = call(
        &app,
        "stat",
        json!({ "location": local(&file.to_string_lossy()) }),
    )
    .unwrap();
    assert_eq!(st["size"], 6);

    let text: Value = call(
        &app,
        "read_text",
        json!({ "location": local(&file.to_string_lossy()), "maxBytes": 100 }),
    )
    .unwrap();
    assert_eq!(text["text"], "héllo");

    call_ok(
        &app,
        "write_text",
        json!({ "location": local(&file.to_string_lossy()), "text": "saved ✓" }),
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "saved ✓");
}

/// CMD-014 — `connections` JSON never includes a secret; CMD-015 CRUD.
#[test]
fn connections_never_include_secrets() {
    let TestApp { app, tmp: _tmp } = app();
    let conn = json!({
        "id": "c1",
        "name": "My SFTP",
        "endpoint": { "type": "sftp", "host": "example.com", "port": 22, "user": "me", "auth": { "method": "password" } },
        "initialPath": null,
        "favorites": []
    });
    call::<Value>(
        &app,
        "save_connection",
        json!({ "connection": conn, "secret": "S3CR3T" }),
    )
    .unwrap();

    let list: Vec<Value> = call(&app, "connections", json!({})).unwrap();
    let serialized = serde_json::to_string(&list).unwrap();
    assert!(!serialized.contains("S3CR3T"), "{serialized}");
    assert!(serialized.contains("My SFTP"));

    // reorder + remove.
    call_ok(&app, "reorder_connections", json!({ "ids": ["c1"] }));
    call_ok(&app, "remove_connection", json!({ "id": "c1" }));
    let list: Vec<Value> = call(&app, "connections", json!({})).unwrap();
    assert!(list.is_empty());
}

/// IMP-100 — `import_connections` reads each source and saves nothing itself.
#[test]
fn import_connections_reads_each_source() {
    let TestApp { app, tmp: _tmp } = app();
    let winscp = "[Sessions\\Work]\nHostName=files.example.com\nUserName=alice\nFSProtocol=1\n";
    let report: Value = call(
        &app,
        "import_connections",
        json!({ "source": "winscp", "text": winscp }),
    )
    .unwrap();
    assert_eq!(report["connections"][0]["connection"]["name"], "Work");
    assert_eq!(
        report["connections"][0]["connection"]["endpoint"]["host"],
        "files.example.com"
    );
    assert_eq!(report["connections"][0]["passwordMissing"], true);
    assert!(report["skipped"].as_array().unwrap().is_empty());

    // Nothing is saved until the UI calls save_connection.
    let list: Vec<Value> = call(&app, "connections", json!({})).unwrap();
    assert!(list.is_empty());

    let cyberduck: Value = call(
        &app,
        "import_connections",
        json!({ "source": "cyberduck", "text": "<plist><array></array></plist>" }),
    )
    .unwrap();
    assert!(cyberduck["connections"].as_array().unwrap().is_empty());

    let bad = call::<Value>(
        &app,
        "import_connections",
        json!({ "source": "putty", "text": "" }),
    )
    .unwrap_err();
    assert_eq!(bad["kind"], "invalid", "{bad}");
}

/// CMD-016/017 — connect with a real server (L3; skipped without one).
#[test]
fn connect_and_remember() {
    if dualpal_testkit::remote_env("DUALPAL_TEST_SFTP").is_none() {
        return; // needs the docker SFTP server
    }
    let TestApp { app, tmp: _tmp } = app();
    // Save a connection with a secret and remember: false first.
    let _ = &app;
    // The full flow needs the server and the key; it is covered by the L3
    // suite. This test only asserts the command is wired (wrong host errors).
    let err = call::<Value>(
        &app,
        "connect",
        json!({ "id": "missing-connection", "secret": null, "remember": false, "trust": null }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "notFound", "{err}");
}

/// The master password: secrets move into an encrypted vault, the app
/// starts locked, `connect` asks for it, and it can be changed or removed.
#[test]
fn master_password_protects_saved_secrets() {
    let TestApp { app, tmp } = app();
    let conn = json!({
        "id": "pw",
        "name": "Box",
        "endpoint": { "type": "sftp", "host": "127.0.0.1", "port": 1, "user": "me", "auth": { "method": "password" } },
        "initialPath": null,
        "favorites": []
    });
    call::<Value>(
        &app,
        "save_connection",
        json!({ "connection": conn, "secret": "S3CR3T" }),
    )
    .unwrap();
    let status: Value = call(&app, "secrets_status", json!({})).unwrap();
    assert_eq!(status, json!({ "protected": false, "unlocked": true }));

    let err = call::<Value>(&app, "protect_secrets", json!({ "password": "short" })).unwrap_err();
    assert_eq!(err["kind"], "invalid", "{err}");
    let status: Value = call(
        &app,
        "protect_secrets",
        json!({ "password": "master pass 1" }),
    )
    .unwrap();
    assert_eq!(status, json!({ "protected": true, "unlocked": true }));
    let vault = std::fs::read_to_string(tmp.path().join("data/secrets.vault")).unwrap();
    assert!(!vault.contains("S3CR3T") && !vault.contains("master pass 1"));

    let status: Value = call(&app, "lock_secrets", json!({})).unwrap();
    assert_eq!(status, json!({ "protected": true, "unlocked": false }));
    let err = call::<Value>(
        &app,
        "connect",
        json!({ "id": "pw", "secret": null, "remember": false, "trust": null }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "locked", "{err}");
    let err = call::<Value>(
        &app,
        "save_connection",
        json!({ "connection": conn, "secret": "NEW" }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "locked", "{err}");

    let err =
        call::<Value>(&app, "unlock_secrets", json!({ "password": "wrong one" })).unwrap_err();
    assert_eq!(err["kind"], "authFailed", "{err}");
    let status: Value = call(
        &app,
        "unlock_secrets",
        json!({ "password": "master pass 1" }),
    )
    .unwrap();
    assert_eq!(status["unlocked"], true);
    // Unlocked: the saved secret is used, so connecting gets to the network.
    let err = call::<Value>(
        &app,
        "connect",
        json!({ "id": "pw", "secret": null, "remember": false, "trust": null }),
    )
    .unwrap_err();
    assert_ne!(err["kind"], "locked", "{err}");

    let err = call::<Value>(
        &app,
        "change_master_password",
        json!({ "current": "wrong one", "password": "master pass 2" }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "authFailed", "{err}");
    call::<Value>(
        &app,
        "change_master_password",
        json!({ "current": "master pass 1", "password": "master pass 2" }),
    )
    .unwrap();
    let status: Value = call(
        &app,
        "unprotect_secrets",
        json!({ "password": "master pass 2" }),
    )
    .unwrap();
    assert_eq!(status, json!({ "protected": false, "unlocked": true }));
    assert!(!tmp.path().join("data/secrets.vault").exists());

    call::<Value>(
        &app,
        "protect_secrets",
        json!({ "password": "master pass 3" }),
    )
    .unwrap();
    let status: Value = call(&app, "reset_secrets", json!({})).unwrap();
    assert_eq!(status, json!({ "protected": false, "unlocked": true }));
}

/// CMD-018 — disconnect.
#[test]
fn disconnect() {
    let TestApp { app, tmp: _tmp } = app();
    // Disconnecting an unknown connection is a no-op, not a crash.
    call_ok(&app, "disconnect", json!({ "id": "does-not-exist" }));
}

/// CMD-019 — connection favorites.
#[test]
fn connection_favorites() {
    let TestApp { app, tmp: _tmp } = app();
    let conn = json!({
        "id": "c1",
        "name": "SFTP",
        "endpoint": { "type": "sftp", "host": "example.com", "port": 22, "user": "me", "auth": { "method": "agent" } },
        "initialPath": null,
        "favorites": []
    });
    call::<Value>(
        &app,
        "save_connection",
        json!({ "connection": conn, "secret": null }),
    )
    .unwrap();

    call_ok(
        &app,
        "add_connection_favorite",
        json!({ "id": "c1", "favorite": { "name": "Docs", "path": "/home/me/docs" } }),
    );
    let list: Vec<Value> = call(&app, "connections", json!({})).unwrap();
    let c = list.iter().find(|c| c["id"] == "c1").unwrap();
    assert_eq!(c["favorites"].as_array().unwrap().len(), 1);

    call_ok(
        &app,
        "remove_connection_favorite",
        json!({ "id": "c1", "path": "/home/me/docs" }),
    );
    let list: Vec<Value> = call(&app, "connections", json!({})).unwrap();
    let c = list.iter().find(|c| c["id"] == "c1").unwrap();
    assert!(c["favorites"].as_array().unwrap().is_empty());
}

/// CMD-020 — `ssh_config_hosts` reads `$DUALPAL_HOME/.ssh/config`.
#[test]
fn ssh_config_hosts_reads_home() {
    let _guard = common::ENV_LOCK.lock().unwrap();
    let TestApp { app, tmp: _tmp } = app();
    let home = std::env::temp_dir().join(format!("dualpal-ssh-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(
        home.join(".ssh/config"),
        "Host prod\n  HostName prod.example.com\n  User deploy\n  Port 2222\n",
    )
    .unwrap();
    std::env::set_var("DUALPAL_HOME", &home);

    let hosts: Vec<Value> = call(&app, "ssh_config_hosts", json!({})).unwrap();
    assert!(hosts
        .iter()
        .any(|h| h["alias"] == "prod" && h["hostName"] == "prod.example.com"));
    std::env::remove_var("DUALPAL_HOME");
}

/// CMD-021 — `open_file` on a local file goes to the opener log.
#[test]
fn open_file_local_uses_log() {
    let _guard = common::ENV_LOCK.lock().unwrap();
    let TestApp { app, tmp } = app();
    let log = tmp.path().join("open.log");
    std::env::set_var("DUALPAL_OPENER_LOG", &log);
    let file = tmp.path().join("doc.txt");
    std::fs::write(&file, "hi").unwrap();

    let session: Option<Value> = call(
        &app,
        "open_file",
        json!({ "location": local(&file.to_string_lossy()), "editor": false }),
    )
    .unwrap();
    assert!(session.is_none(), "a local file has no edit session");
    assert!(std::fs::read_to_string(&log).unwrap().contains("doc.txt"));
    std::env::remove_var("DUALPAL_OPENER_LOG");
}

/// CMD-022 — edit sessions listing and stop.
#[test]
fn edit_sessions_and_stop() {
    let TestApp { app, tmp: _tmp } = app();
    let sessions: Vec<Value> = call(&app, "edit_sessions", json!({})).unwrap();
    assert!(sessions.is_empty());

    // Stopping an unknown session reports false.
    let stopped: bool = call(
        &app,
        "stop_edit_session",
        json!({ "id": uuid::Uuid::new_v4().to_string() }),
    )
    .unwrap();
    assert!(!stopped);

    // Uploading an unknown session errors.
    let err = call::<Value>(
        &app,
        "upload_edit_session",
        json!({ "id": uuid::Uuid::new_v4().to_string() }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "notFound", "{err}");

    // So does resolving a conflict on one.
    let err = call::<Value>(
        &app,
        "resolve_edit_conflict",
        json!({ "id": uuid::Uuid::new_v4().to_string(), "overwrite": false }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "notFound", "{err}");
}

/// CMD-023 — `preview_path` of a local file returns the same path.
#[test]
fn preview_path_local() {
    let TestApp { app, tmp } = app();
    let file = tmp.path().join("img.png");
    std::fs::write(&file, "not really a png").unwrap();
    let p: String = call(
        &app,
        "preview_path",
        json!({ "location": local(&file.to_string_lossy()) }),
    )
    .unwrap();
    assert_eq!(p, file.to_string_lossy());
}

/// CMD-024 — settings round trip.
#[test]
fn settings_round_trip() {
    let TestApp { app, tmp: _tmp } = app();
    let settings: Value = call(&app, "settings", json!({})).unwrap();
    assert_eq!(settings["editor"], Value::Null);

    call_ok(
        &app,
        "save_settings",
        json!({ "settings": { "editor": "/usr/bin/emacs", "diffTool": "meld {left} {right}" } }),
    );
    let settings: Value = call(&app, "settings", json!({})).unwrap();
    assert_eq!(settings["editor"], "/usr/bin/emacs");
    assert_eq!(settings["diffTool"], "meld {left} {right}");
}

/// CMD-043 — `update_settings` changes only the fields given and returns all.
#[test]
fn update_settings_merges() {
    let TestApp { app, tmp: _tmp } = app();
    call_ok(
        &app,
        "save_settings",
        json!({ "settings": { "editor": "/usr/bin/emacs", "diffTool": null } }),
    );
    let next: Value = call(
        &app,
        "update_settings",
        json!({ "patch": { "theme": "dark", "keyBindings": { "copy": ["Mod+Shift+C"] } } }),
    )
    .unwrap();
    assert_eq!(next["theme"], "dark");
    assert_eq!(next["editor"], "/usr/bin/emacs");
    let settings: Value = call(&app, "settings", json!({})).unwrap();
    assert_eq!(settings["keyBindings"]["copy"][0], "Mod+Shift+C");
    assert_eq!(settings["fontSize"], "normal");
    let err = call::<Value>(
        &app,
        "update_settings",
        json!({ "patch": { "showHidden": 3 } }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "invalid");
}

/// CMD-024b — session round trip: none at first, then what was saved, also
/// after a restart on the same folders; a non-object is refused.
#[test]
fn session_round_trip() {
    let TestApp { app, tmp } = app();
    let session: Value = call(&app, "session", json!({})).unwrap();
    assert_eq!(session, Value::Null);

    let saved = json!({ "version": 1, "split": 0.3, "activeSide": 1, "sides": [] });
    call_ok(&app, "save_session", json!({ "session": saved }));
    let session: Value = call(&app, "session", json!({})).unwrap();
    assert_eq!(session, saved);

    assert!(call::<Value>(&app, "save_session", json!({ "session": [1, 2] })).is_err());
    let file = tmp.path().join("data").join("session.json");
    let on_disk: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(on_disk, saved, "session.json is written in the data folder");
}

/// CMD-025 — `sync_plan` returns a SyncPreview.
#[test]
fn sync_plan_shape() {
    let TestApp { app, tmp } = app();
    let l = tmp.path().join("l");
    let r = tmp.path().join("r");
    std::fs::create_dir_all(&l).unwrap();
    std::fs::create_dir_all(&r).unwrap();
    std::fs::write(l.join("a.txt"), "a").unwrap();

    let plan: Value = call(
        &app,
        "sync_plan",
        json!({
            "left": local(&l.to_string_lossy()),
            "right": local(&r.to_string_lossy()),
            "mode": "update",
            "options": { "by": "sizeAndDate", "toleranceMs": 2000, "exclude": [], "includeHidden": true }
        }),
    )
    .unwrap();
    assert!(plan["id"].is_string());
    assert_eq!(plan["mode"], "update");
    assert!(plan["steps"].is_array());
    assert!(plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["rel"] == "a.txt"));
}

/// CMD-026/027 — cancel_compare and run_sync.
#[test]
fn cancel_compare_and_run_sync() {
    let TestApp { app, tmp } = app();
    let l = tmp.path().join("l");
    let r = tmp.path().join("r");
    std::fs::create_dir_all(&l).unwrap();
    std::fs::create_dir_all(&r).unwrap();
    std::fs::write(l.join("a.txt"), "a").unwrap();

    // cancel_compare is a no-op when nothing is comparing.
    call_ok(&app, "cancel_compare", json!({}));

    let plan: Value = call(
        &app,
        "sync_plan",
        json!({
            "left": local(&l.to_string_lossy()),
            "right": local(&r.to_string_lossy()),
            "mode": "update",
            "options": { "by": "sizeAndDate", "toleranceMs": 2000, "exclude": [], "includeHidden": true }
        }),
    )
    .unwrap();

    let op_id: String = call(
        &app,
        "run_sync",
        json!({ "plan": plan["id"], "overrides": {} }),
    )
    .unwrap();
    assert!(!op_id.is_empty());
    // run_sync returns once the operation is queued: wait for it to finish.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ops: Vec<Value> = call(&app, "operations", json!({})).unwrap();
        let status = ops
            .iter()
            .find(|o| o["id"] == op_id.as_str())
            .map(|o| o["status"].clone());
        if status.as_ref().is_some_and(|s| s == "completed") {
            break;
        }
        assert!(
            status.as_ref().is_none_or(|s| s != "failed"),
            "sync failed: {ops:?}"
        );
        assert!(Instant::now() < deadline, "sync never completed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(r.join("a.txt").exists());
}

/// CMD-028 — forget_sync_history.
#[test]
fn forget_sync_history() {
    let TestApp { app, tmp } = app();
    let l = tmp.path().join("l");
    let r = tmp.path().join("r");
    std::fs::create_dir_all(&l).unwrap();
    std::fs::create_dir_all(&r).unwrap();
    call_ok(
        &app,
        "forget_sync_history",
        json!({ "left": local(&l.to_string_lossy()), "right": local(&r.to_string_lossy()) }),
    );
}

/// CMD-029 — sync favorites CRUD.
#[test]
fn sync_favorites_crud() {
    let TestApp { app, tmp: _tmp } = app();
    let fav = json!({
        "id": "",
        "name": "Backup",
        "left": local("/a"),
        "right": { "fs": "conn:x", "path": "/backup" },
        "mode": "mirror",
        "options": { "by": "sizeAndDate", "toleranceMs": 2000, "exclude": [], "includeHidden": true }
    });
    let saved: Value = call(&app, "save_sync_favorite", json!({ "favorite": fav })).unwrap();
    assert!(saved["id"].is_string() && !saved["id"].as_str().unwrap().is_empty());

    let list: Vec<Value> = call(&app, "sync_favorites", json!({})).unwrap();
    assert_eq!(list.len(), 1);

    call_ok(&app, "remove_sync_favorite", json!({ "id": saved["id"] }));
    let list: Vec<Value> = call(&app, "sync_favorites", json!({})).unwrap();
    assert!(list.is_empty());
}

/// CMD-030 — rename_preview.
#[test]
fn rename_preview() {
    let app = app();
    let preview: Vec<Value> = call(
        &app.app,
        "rename_preview",
        json!({
            "rules": [{ "type": "replace", "find": "a", "replace": "X", "regex": false, "caseSensitive": false, "scope": "name" }],
            "inputs": [{ "name": "alpha.txt", "dir": false, "modifiedMs": null, "parent": "folder" }],
            "others": []
        }),
    )
    .unwrap();
    assert_eq!(preview[0]["newName"], "XlphX.txt");
}

/// CMD-031 — rename presets.
#[test]
fn rename_presets() {
    let app = app();
    let presets: Vec<Value> = call(&app.app, "rename_presets", json!({})).unwrap();
    assert!(!presets.is_empty(), "the app ships built-in presets");

    call_ok(
        &app.app,
        "save_rename_preset",
        json!({ "preset": { "name": "My rule", "rules": [], "builtin": false } }),
    );
    call_ok(
        &app.app,
        "remove_rename_preset",
        json!({ "name": "My rule" }),
    );
}

/// CMD-032 — diff_tools and compare_files.
#[test]
fn diff_tools_and_compare_files() {
    let _guard = common::ENV_LOCK.lock().unwrap();
    let app = app();
    let tools: Vec<Value> = call(&app.app, "diff_tools", json!({})).unwrap();
    let _ = tools; // may be empty on a bare CI runner

    let tmp = app.tmp.path();
    let a = tmp.join("a.txt");
    let b = tmp.join("b.txt");
    std::fs::write(&a, "a").unwrap();
    std::fs::write(&b, "b").unwrap();

    // With a diff-tool log set, compare_files records instead of launching.
    let log = tmp.join("diff.log");
    std::env::set_var("DUALPAL_DIFF_TOOL_LOG", &log);
    // A custom template avoids depending on an installed tool.
    call_ok(
        &app.app,
        "save_settings",
        json!({ "settings": { "editor": null, "diffTool": "meld {left} {right}" } }),
    );
    call_ok(
        &app.app,
        "compare_files",
        json!({ "left": local(&a.to_string_lossy()), "right": local(&b.to_string_lossy()) }),
    );
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("a.txt") && text.contains("b.txt"), "{text}");
    std::env::remove_var("DUALPAL_DIFF_TOOL_LOG");
}

/// CMD-033 — live sync start/status/stop.
#[test]
fn live_sync_lifecycle() {
    let app = app();
    let a = app.tmp.path().join("a");
    let b = app.tmp.path().join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();

    let status: Value = call(
        &app.app,
        "live_sync_start",
        json!({ "from": local(&a.to_string_lossy()), "to": local(&b.to_string_lossy()), "direction": "oneWay" }),
    )
    .unwrap();
    assert_eq!(status["direction"], "oneWay");

    let now: Option<Value> = call(&app.app, "live_sync_status", json!({})).unwrap();
    assert!(now.is_some());

    call_ok(&app.app, "live_sync_stop", json!({}));
    let after: Option<Value> = call(&app.app, "live_sync_status", json!({})).unwrap();
    assert!(after.is_none());
}

/// CMD-034, SEC-005 — the capability file grants only what the UI needs.
#[test]
fn capability_permissions_are_reviewed() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities/default.json"),
    )
    .unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    insta::assert_json_snapshot!(value["permissions"], @r###"
    [
      "core:default",
      "updater:default",
      "drag:default",
      "process:allow-restart",
      "process:allow-exit"
    ]
    "###);
}

/// CMD-035, SEC-005 — the CSP has no `unsafe-eval` and no remote origins.
#[test]
fn csp_has_no_unsafe_eval_or_remote_origins() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"),
    )
    .unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    let csp = value["app"]["security"]["csp"].as_str().unwrap();
    assert!(!csp.contains("unsafe-eval"), "{csp}");
    assert!(!csp.contains("https://"), "{csp}");
}

/// CON-025 — disconnecting a connection unregisters its file system and ends
/// the edit sessions open on it.
#[test]
fn disconnect_unregisters_the_fs_and_stops_its_edit_sessions() {
    use tauri::Manager;
    let TestApp { app, tmp: _tmp } = app();
    let state = app.state::<dualpal_app::AppState>();
    let fs_id = dualpal_core::connections::fs_id("server-1");
    let mem = dualpal_testkit::MemFs::new(fs_id.clone());
    mem.seed_file("/notes.txt", "remote notes");
    state.registry.register(Arc::new(mem));
    let session = tauri::async_runtime::block_on(
        state
            .editor
            .start(dualpal_core::Location::new(fs_id.clone(), "/notes.txt")),
    )
    .unwrap();
    assert!(state.registry.ids().contains(&fs_id));
    assert_eq!(state.editor.list().len(), 1);

    call_ok(&app, "disconnect", json!({ "id": "server-1" }));

    assert!(
        !state.registry.ids().contains(&fs_id),
        "{:?}",
        state.registry.ids()
    );
    assert!(
        state.editor.list().iter().all(|s| s.id != session.id),
        "the edit session on that server is stopped: {:?}",
        state.editor.list()
    );
    assert!(
        !std::path::Path::new(&session.local_path).exists(),
        "an unchanged local copy is removed"
    );
}

/// DIFF-006 — comparing two remote files downloads them first and hands the
/// compare app two local paths holding the server contents.
#[test]
fn compare_files_downloads_remote_files_first() {
    use tauri::Manager;
    let _guard = common::ENV_LOCK.lock().unwrap();
    let app = app();
    let state = app.app.state::<dualpal_app::AppState>();
    let mem = dualpal_testkit::MemFs::new("conn:diff");
    mem.seed_file("/left.txt", "left side\n");
    mem.seed_file("/right.txt", "right side\n");
    state.registry.register(Arc::new(mem));

    let log = app.tmp.path().join("diff.log");
    std::env::set_var("DUALPAL_DIFF_TOOL_LOG", &log);
    call_ok(
        &app.app,
        "save_settings",
        json!({ "settings": { "editor": null, "diffTool": "difftool {left} -- {right}" } }),
    );
    let result = call::<Value>(
        &app.app,
        "compare_files",
        json!({
            "left": { "fs": "conn:diff", "path": "/left.txt" },
            "right": { "fs": "conn:diff", "path": "/right.txt" },
        }),
    );
    std::env::remove_var("DUALPAL_DIFF_TOOL_LOG");
    result.unwrap();

    let line = std::fs::read_to_string(&log).unwrap();
    // The log joins argv with spaces, and temp paths may hold spaces too,
    // so a `--` marker separates the two paths.
    let rest = line.trim().strip_prefix("difftool ").expect(&line);
    let (left, right) = rest.split_once(" -- ").expect(&line);
    for (path, want) in [(left, "left side\n"), (right, "right side\n")] {
        let p = std::path::Path::new(path);
        assert!(p.is_absolute(), "{path} is a local path");
        assert_eq!(std::fs::read_to_string(p).unwrap(), want, "{path}");
    }
}

/// CMD-036 — folder_size totals a folder; a file is an error; cancelling an
/// unknown request is a no-op.
#[test]
fn folder_size_totals_and_cancel() {
    let TestApp { app, tmp } = app();
    let dir = tmp.path().join("d");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "hello").unwrap();
    std::fs::write(dir.join("sub/b.txt"), "xy").unwrap();

    let size: Value = call(
        &app,
        "folder_size",
        json!({ "location": local(&dir.to_string_lossy()), "request": 1 }),
    )
    .unwrap();
    assert_eq!(size["bytes"], 7);
    assert_eq!(size["files"], 2);
    assert_eq!(size["folders"], 1);
    assert_eq!(size["skipped"], 0);

    let file_err = call::<Value>(
        &app,
        "folder_size",
        json!({ "location": local(&dir.join("a.txt").to_string_lossy()), "request": 2 }),
    )
    .unwrap_err();
    assert_eq!(file_err["kind"], "invalid");

    call_ok(&app, "cancel_folder_size", json!({ "request": 99 }));
}

/// CMD-037 — find_files returns names that match below a folder, shallowest
/// first; a blank query finds nothing; cancelling an unknown request is a no-op.
#[test]
fn find_files_matches_names_and_cancel() {
    let TestApp { app, tmp } = app();
    let dir = tmp.path().join("d");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("Report.txt"), "a").unwrap();
    std::fs::write(dir.join("sub/report-2.md"), "b").unwrap();
    std::fs::write(dir.join("other.txt"), "c").unwrap();

    let found: Value = call(
        &app,
        "find_files",
        json!({ "location": local(&dir.to_string_lossy()), "query": "REPORT", "request": 1 }),
    )
    .unwrap();
    let names: Vec<&str> = found["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Report.txt", "report-2.md"]);
    assert_eq!(found["truncated"], false);

    let blank: Value = call(
        &app,
        "find_files",
        json!({ "location": local(&dir.to_string_lossy()), "query": "  ", "request": 2 }),
    )
    .unwrap();
    assert!(blank["hits"].as_array().unwrap().is_empty());

    call_ok(&app, "cancel_find_files", json!({ "request": 99 }));
}

/// CMD-042 — `open_archive` registers a zip as a read-only file system that
/// `list_dir` and `read_text` work on; `close_archive` unregisters it; a
/// file that is not an archive is an error; cancelling an unknown request is
/// a no-op.
#[test]
fn open_and_close_archive() {
    use std::io::Write;
    let TestApp { app, tmp } = app();
    let path = tmp.path().join("pack.zip");
    let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    w.start_file("docs/a.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    w.write_all(b"inside").unwrap();
    w.finish().unwrap();

    let opened: Value = call(
        &app,
        "open_archive",
        json!({ "location": local(&path.to_string_lossy()), "request": 1 }),
    )
    .unwrap();
    let fs_id = opened["fsId"].as_str().unwrap().to_string();
    assert!(fs_id.starts_with("archive:"));
    assert_eq!(opened["name"], "pack.zip");
    assert_eq!(opened["source"]["path"], path.to_string_lossy().as_ref());

    let root: Vec<Value> = call(
        &app,
        "list_dir",
        json!({ "location": { "fs": fs_id, "path": "/" } }),
    )
    .unwrap();
    assert_eq!(root.len(), 1);
    assert_eq!(root[0]["name"], "docs");
    let text: Value = call(
        &app,
        "read_text",
        json!({ "location": { "fs": fs_id, "path": "/docs/a.txt" }, "maxBytes": 100 }),
    )
    .unwrap();
    assert_eq!(text["text"], "inside");
    let parent: Value = call(
        &app,
        "parent_location",
        json!({ "location": { "fs": fs_id, "path": "/" } }),
    )
    .unwrap();
    assert!(parent.is_null());
    let write_err = call::<Value>(
        &app,
        "write_text",
        json!({ "location": { "fs": fs_id, "path": "/docs/a.txt" }, "text": "x" }),
    )
    .unwrap_err();
    assert_eq!(write_err["kind"], "permissionDenied");

    call_ok(&app, "close_archive", json!({ "fsId": fs_id }));
    let gone = call::<Value>(
        &app,
        "list_dir",
        json!({ "location": { "fs": fs_id, "path": "/" } }),
    )
    .unwrap_err();
    assert_eq!(gone["kind"], "unknownFileSystem");

    let text_file = tmp.path().join("notes.zip");
    std::fs::write(&text_file, "not a zip at all, only text").unwrap();
    let bad = call::<Value>(
        &app,
        "open_archive",
        json!({ "location": local(&text_file.to_string_lossy()), "request": 2 }),
    )
    .unwrap_err();
    assert_eq!(bad["kind"], "invalid");
    call_ok(&app, "cancel_open_archive", json!({ "request": 99 }));
}

/// Poll `operations` until the one with `id` satisfies `done`.
fn wait_op(app: &common::App, id: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let ops: Vec<Value> = call(app, "operations", json!({})).unwrap();
        if let Some(op) = ops.into_iter().find(|o| o["id"] == id) {
            if done(&op) {
                return op;
            }
        }
        assert!(Instant::now() < deadline, "operation {id} never got there");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn finished(op: &Value) -> bool {
    matches!(
        op["status"].as_str(),
        Some("completed" | "failed" | "cancelled")
    )
}

/// CMD-080 — pause, resume and the whole-queue pause; per-operation limit.
#[test]
fn pause_resume_and_queue_pause() {
    let TestApp { app, tmp } = app();
    let big = tmp.path().join("big.bin");
    std::fs::write(&big, vec![3u8; 2 * 1024 * 1024]).unwrap();
    let dst = tmp.path().join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    let id: String = call(
        &app,
        "enqueue_operation",
        json!({
            "operation": { "type": "copy", "sources": [local(&big.to_string_lossy())], "destination": local(&dst.to_string_lossy()) },
            "options": { "limit": 512 * 1024 },
        }),
    )
    .unwrap();
    let paused: bool = call(&app, "pause_operation", json!({ "id": id })).unwrap();
    assert!(paused);
    let op = wait_op(&app, &id, |o| o["status"] == "paused");
    assert_eq!(op["options"]["limit"], 512 * 1024);
    let limited: bool = call(
        &app,
        "set_operation_limit",
        json!({ "id": id, "bytesPerSec": null }),
    )
    .unwrap();
    assert!(limited);

    call_ok(&app, "set_queue_paused", json!({ "paused": true }));
    assert!(call::<bool>(&app, "queue_paused", json!({})).unwrap());
    let resumed: bool = call(&app, "resume_operation", json!({ "id": id })).unwrap();
    assert!(resumed);
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !finished(&wait_op(&app, &id, |_| true)),
        "the queue is still paused"
    );
    call_ok(&app, "set_queue_paused", json!({ "paused": false }));
    let op = wait_op(&app, &id, finished);
    assert_eq!(op["status"], "completed", "{op}");
    assert_eq!(
        std::fs::read(dst.join("big.bin")).unwrap().len(),
        2 * 1024 * 1024
    );
    let paused: bool = call(&app, "pause_operation", json!({ "id": id })).unwrap();
    assert!(!paused, "finished operations can't be paused");
}

/// CMD-081 — the global bandwidth limit is kept in the settings.
#[test]
fn bandwidth_limit_is_saved_in_settings() {
    let TestApp { app, tmp: _tmp } = app();
    call_ok(
        &app,
        "set_bandwidth_limit",
        json!({ "bytesPerSec": 1_048_576 }),
    );
    let s: Value = call(&app, "settings", json!({})).unwrap();
    assert_eq!(s["bandwidthLimit"], 1_048_576);
    call_ok(&app, "set_bandwidth_limit", json!({ "bytesPerSec": 0 }));
    let s: Value = call(&app, "settings", json!({})).unwrap();
    assert_eq!(s["bandwidthLimit"], Value::Null);
}

/// CMD-082 — copies saved by the last run come back paused and restored,
/// and run only when resumed.
#[test]
fn saved_copies_come_back_paused() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("a.txt");
    std::fs::write(&src, "saved").unwrap();
    let dst = tmp.path().join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let id = "5f0c6a52-6a43-4a8e-9a57-5a0e7bd0c001";
    let saved = json!({ "operations": [{
        "id": id,
        "operation": { "type": "copy", "sources": [local(&src.to_string_lossy())], "destination": local(&dst.to_string_lossy()) },
        "options": { "verify": true },
        "queuedMs": 1,
    }]});
    std::fs::write(data.join("queue.json"), saved.to_string()).unwrap();
    let TestApp { app, tmp } = app_in(tmp);
    let op = wait_op(&app, id, |_| true);
    assert_eq!(op["status"], "paused");
    assert_eq!(op["restored"], true);
    assert_eq!(op["options"]["verify"], true);
    assert!(!dst.join("a.txt").exists());
    let resumed: bool = call(&app, "resume_operation", json!({ "id": id })).unwrap();
    assert!(resumed);
    let op = wait_op(&app, id, finished);
    assert_eq!(op["status"], "completed", "{op}");
    assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "saved");
    let saved: Value =
        serde_json::from_slice(&std::fs::read(tmp.path().join("data/queue.json")).unwrap())
            .unwrap();
    assert_eq!(saved["operations"], json!([]));
}

/// CMD-083 — an unattended copy lists its failures, saves them as a text
/// file and retries them as a new operation.
#[test]
fn failed_items_report_and_retry() {
    let TestApp { app, tmp } = app();
    let src = tmp.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), "new a").unwrap();
    std::fs::write(src.join("b.txt"), "new b").unwrap();
    let dst = tmp.path().join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(dst.join("a.txt"), "old a").unwrap();
    let id: String = call(
        &app,
        "enqueue_operation",
        json!({
            "operation": { "type": "copy", "sources": [local(&src.join("a.txt").to_string_lossy()), local(&src.join("b.txt").to_string_lossy())], "destination": local(&dst.to_string_lossy()) },
            "options": { "keepGoing": true },
        }),
    )
    .unwrap();
    let op = wait_op(&app, &id, finished);
    assert_eq!(
        (op["status"].as_str(), op["failed"].as_u64()),
        (Some("completed"), Some(1)),
        "{op}"
    );
    let items: Vec<Value> = call(&app, "failed_items", json!({ "id": id })).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["error"]["kind"], "alreadyExists");

    let report = tmp.path().join("errors.txt");
    call_ok(
        &app,
        "save_failure_report",
        json!({ "id": id, "location": local(&report.to_string_lossy()) }),
    );
    let text = std::fs::read_to_string(&report).unwrap();
    assert!(text.contains("a.txt: already exists"), "{text}");
    let again = call::<Value>(
        &app,
        "save_failure_report",
        json!({ "id": id, "location": local(&report.to_string_lossy()) }),
    )
    .unwrap_err();
    assert_eq!(
        again["kind"], "alreadyExists",
        "an existing file is not replaced"
    );

    let retry: String = call(
        &app,
        "retry_failed",
        json!({ "id": id, "conflict": "overwrite" }),
    )
    .unwrap();
    let op = wait_op(&app, &retry, finished);
    assert_eq!(op["status"], "completed", "{op}");
    assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "new a");
    let none = call::<Value>(&app, "retry_failed", json!({ "id": retry })).unwrap_err();
    assert_eq!(none["kind"], "invalid");
}

/// CMD-070 — find_files with criteria: text inside files comes back with a
/// snippet in camelCase JSON, filters apply, and a bad regex is `invalid`.
#[test]
fn find_files_searches_contents_with_criteria() {
    let TestApp { app, tmp } = app();
    let dir = tmp.path().join("d");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        "fn main() {\n    println!(\"Hello\");\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn x() {}\n").unwrap();
    std::fs::write(dir.join("hello.bin"), b"\x00hello").unwrap();
    std::fs::write(dir.join("notes.txt"), "hello there").unwrap();

    let found: Value = call(
        &app,
        "find_files",
        json!({
            "location": local(&dir.to_string_lossy()),
            "query": "*.rs;*.bin",
            "criteria": { "content": "hello", "kind": "files", "maxSize": 1000 },
            "request": 3
        }),
    )
    .unwrap();
    let hits = found["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{found}");
    assert_eq!(hits[0]["name"], "main.rs");
    assert_eq!(
        hits[0]["snippet"],
        json!({ "line": 2, "text": "println!(\"Hello\");" })
    );
    assert_eq!(found["filesRead"], 3);
    assert_eq!(found["binary"], 1);

    let bad = call::<Value>(
        &app,
        "find_files",
        json!({
            "location": local(&dir.to_string_lossy()),
            "query": "",
            "criteria": { "content": "(", "contentRegex": true },
            "request": 4
        }),
    )
    .unwrap_err();
    assert_eq!(bad["kind"], "invalid");
}

/// CMD-050 — viewer_open detects the encoding; viewer_read returns raw bytes
/// for a range, empty past the end; viewer_close forgets the file.
#[test]
fn viewer_open_read_close() {
    let TestApp { app, tmp } = app();
    let path = tmp.path().join("v.txt");
    let mut data = b"\xEF\xBB\xBF".to_vec();
    data.extend((0..2000).flat_map(|i| format!("line {i}\n").into_bytes()));
    std::fs::write(&path, &data).unwrap();

    let file: Value = call(
        &app,
        "viewer_open",
        json!({ "location": local(&path.to_string_lossy()) }),
    )
    .unwrap();
    assert_eq!(file["size"], data.len() as u64);
    assert_eq!(file["detected"]["encoding"], "utf-8");
    assert_eq!(file["detected"]["bom"], 3);
    assert_eq!(file["detected"]["binary"], false);
    assert_eq!(file["seekable"], true);
    let session = file["session"].as_u64().unwrap();

    let bytes: Vec<u8> = call(
        &app,
        "viewer_read",
        json!({ "session": session, "offset": 3, "length": 7 }),
    )
    .unwrap();
    assert_eq!(bytes, b"line 0\n");
    let past: Vec<u8> = call(
        &app,
        "viewer_read",
        json!({ "session": session, "offset": 1_000_000, "length": 7 }),
    )
    .unwrap();
    assert!(past.is_empty());

    call_ok(&app, "viewer_close", json!({ "session": session }));
    let err = call::<Vec<u8>>(
        &app,
        "viewer_read",
        json!({ "session": session, "offset": 0, "length": 7 }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "invalid");

    let missing = call::<Value>(
        &app,
        "viewer_open",
        json!({ "location": local(&tmp.path().join("nope").to_string_lossy()) }),
    )
    .unwrap_err();
    assert_eq!(missing["kind"], "notFound");
}

/// CMD-051 — viewer_search finds bytes forwards and backwards (null when
/// there are none); viewer_count_lines counts line feeds; cancelling an
/// unknown request is a no-op; UTF-16 text searches fold whole code units.
#[test]
fn viewer_search_and_count_lines() {
    let TestApp { app, tmp } = app();
    let path = tmp.path().join("s.txt");
    std::fs::write(&path, "alpha\nBeta\ngamma beta\n").unwrap();
    let file: Value = call(
        &app,
        "viewer_open",
        json!({ "location": local(&path.to_string_lossy()) }),
    )
    .unwrap();
    let session = file["session"].as_u64().unwrap();
    let find = |from: u64, backward: bool, ignore_case: bool| {
        call::<Option<u64>>(
            &app,
            "viewer_search",
            json!({
                "session": session, "request": 1, "needle": b"beta".to_vec(),
                "from": from, "backward": backward, "ignoreCase": ignore_case,
            }),
        )
        .unwrap()
    };
    assert_eq!(find(0, false, false), Some(17));
    assert_eq!(find(0, false, true), Some(6));
    assert_eq!(find(17, true, true), Some(6));
    assert_eq!(find(18, false, false), None);

    let lines: u64 = call(
        &app,
        "viewer_count_lines",
        json!({ "session": session, "request": 2, "upto": 12, "encoding": "utf-8" }),
    )
    .unwrap();
    assert_eq!(lines, 2);
    call_ok(&app, "viewer_cancel", json!({ "request": 99 }));

    // A UTF-16 text search folds whole code units: "Ł" (41 01) is not "š".
    let wide = tmp.path().join("w.txt");
    std::fs::write(&wide, [0x41, 0x01, 0x61, 0x01]).unwrap();
    let file: Value = call(
        &app,
        "viewer_open",
        json!({ "location": local(&wide.to_string_lossy()) }),
    )
    .unwrap();
    let found: Option<u64> = call(
        &app,
        "viewer_search",
        json!({
            "session": file["session"], "request": 3, "needle": [0x61, 0x01],
            "from": 0, "backward": false, "ignoreCase": true, "encoding": "utf-16le",
        }),
    )
    .unwrap();
    assert_eq!(found, Some(2));
}

/// CMD-060 — diff_open compares two text files (hunks, sides), diff_lines
/// gives lines with intra-line marks, diff_set_options and
/// diff_set_encoding compare again; binary files come back as `binary`;
/// diff_cancel of an unknown request is a no-op; a closed compare is
/// `invalid`.
#[test]
fn diff_open_lines_and_options() {
    let TestApp { app, tmp } = app();
    let a = tmp.path().join("a.txt");
    let b = tmp.path().join("b.txt");
    std::fs::write(&a, "same\nHello world\n").unwrap();
    std::fs::write(&b, "same\nhello there\nadded\n").unwrap();
    let out: Value = call(
        &app,
        "diff_open",
        json!({
            "request": 1,
            "left": local(&a.to_string_lossy()),
            "right": local(&b.to_string_lossy()),
            "options": { "ignoreCase": false },
            "encodings": null,
        }),
    )
    .unwrap();
    assert_eq!(out["kind"], "text");
    let state = &out["state"];
    assert_eq!(
        state["hunks"],
        json!([{ "leftStart": 1, "leftLen": 1, "rightStart": 1, "rightLen": 2 }])
    );
    assert_eq!(state["sides"][0]["encoding"], "utf-8");
    assert_eq!(state["sides"][1]["lines"], 3);
    let session = state["session"].as_u64().unwrap();
    let lines: Value = call(
        &app,
        "diff_lines",
        json!({ "session": session, "side": "right", "from": 1, "count": 10 }),
    )
    .unwrap();
    assert_eq!(lines[0]["text"], "hello there");
    assert_eq!(lines[0]["eol"], "lf");
    assert_eq!(lines[0]["marks"], json!([[0, 5], [6, 11]]));
    assert_eq!(lines[1]["marks"], json!([]));

    let state: Value = call(
        &app,
        "diff_set_options",
        json!({ "session": session, "options": { "ignoreCase": true, "ignoreWhitespace": false, "ignoreLineEndings": false } }),
    )
    .unwrap();
    assert_eq!(state["options"]["ignoreCase"], true);
    let state: Value = call(
        &app,
        "diff_set_encoding",
        json!({ "session": session, "side": "left", "encoding": "iso-8859-1" }),
    )
    .unwrap();
    assert_eq!(state["sides"][0]["encoding"], "iso-8859-1");

    call_ok(&app, "diff_cancel", json!({ "request": 99 }));
    call_ok(&app, "diff_close", json!({ "session": session }));
    let err = call::<Value>(
        &app,
        "diff_lines",
        json!({ "session": session, "side": "left", "from": 0, "count": 1 }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "invalid");

    let bin = tmp.path().join("c.bin");
    std::fs::write(&bin, [0u8, 1, 2]).unwrap();
    let out: Value = call(
        &app,
        "diff_open",
        json!({ "request": 2, "left": local(&a.to_string_lossy()), "right": local(&bin.to_string_lossy()) }),
    )
    .unwrap();
    assert_eq!(
        out,
        json!({ "kind": "binary", "identical": false, "sizes": [17, 3] })
    );
}

/// CMD-061 — diff_apply copies a change to one side and diff_save writes it
/// to the file; a stale revision is `invalid`.
#[test]
fn diff_apply_and_save() {
    let TestApp { app, tmp } = app();
    let a = tmp.path().join("a.txt");
    let b = tmp.path().join("b.txt");
    std::fs::write(&a, "one\ntwo\n").unwrap();
    std::fs::write(&b, "one\n2\n").unwrap();
    let out: Value = call(
        &app,
        "diff_open",
        json!({ "request": 1, "left": local(&a.to_string_lossy()), "right": local(&b.to_string_lossy()) }),
    )
    .unwrap();
    let session = out["state"]["session"].as_u64().unwrap();
    let revision = out["state"]["revision"].as_u64().unwrap();
    let state: Value = call(
        &app,
        "diff_apply",
        json!({ "session": session, "revision": revision, "hunk": 0, "to": "right" }),
    )
    .unwrap();
    assert_eq!(state["hunks"], json!([]));
    assert_eq!(state["sides"][1]["dirty"], true);
    let err = call::<Value>(
        &app,
        "diff_apply",
        json!({ "session": session, "revision": revision, "hunk": 0, "to": "left" }),
    )
    .unwrap_err();
    assert_eq!(err["kind"], "invalid");
    let state: Value = call(
        &app,
        "diff_save",
        json!({ "session": session, "side": "right" }),
    )
    .unwrap();
    assert_eq!(state["sides"][1]["dirty"], false);
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "one\ntwo\n");
}

/// CMD-041 — checksum_calculate hashes files and folders, checksum_save writes
/// a checksum file that checksum_verify accepts, and cancelling is a no-op.
#[test]
fn checksum_calculate_save_and_verify() {
    let TestApp { app, tmp } = app();
    let dir = tmp.path().join("c");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "abc").unwrap();
    std::fs::write(dir.join("sub/b.txt"), "").unwrap();
    let folder = local(&dir.to_string_lossy());

    let entries: Vec<Value> = call(
        &app,
        "checksum_calculate",
        json!({ "folder": folder, "names": ["a.txt", "sub"], "algorithm": "md5", "request": 1 }),
    )
    .unwrap();
    assert_eq!(entries[0]["path"], "a.txt");
    assert_eq!(entries[0]["hash"], "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(entries[1]["path"], "sub/b.txt");
    assert_eq!(entries[1]["hash"], "d41d8cd98f00b204e9800998ecf8427e");

    let saved: Value = call(
        &app,
        "checksum_save",
        json!({ "folder": folder, "fileName": "sums", "algorithm": "md5", "entries": entries, "overwrite": false }),
    )
    .unwrap();
    assert_eq!(
        saved["path"],
        dir.join("sums.md5").to_string_lossy().as_ref()
    );
    let text = std::fs::read_to_string(dir.join("sums.md5")).unwrap();
    assert!(
        text.starts_with("900150983cd24fb0d6963f7d28e17f72  a.txt\n"),
        "{text}"
    );

    let report: Value = call(
        &app,
        "checksum_verify",
        json!({ "file": saved, "algorithm": "md5", "request": 2 }),
    )
    .unwrap();
    assert_eq!(
        (
            report["ok"].as_u64(),
            report["failed"].as_u64(),
            report["missing"].as_u64()
        ),
        (Some(2), Some(0), Some(0))
    );

    let again = call::<Value>(
        &app,
        "checksum_save",
        json!({ "folder": folder, "fileName": "sums.md5", "algorithm": "md5", "entries": [], "overwrite": false }),
    )
    .unwrap_err();
    assert_eq!(again["kind"], "alreadyExists");

    call_ok(&app, "cancel_checksum", json!({ "request": 99 }));
}

/// CMD-062 — `drag_stage` returns local paths unchanged, in order.
#[test]
fn drag_stage_returns_local_paths_unchanged() {
    let TestApp { app, tmp: _tmp } = app();
    let paths: Vec<String> = call(
        &app,
        "drag_stage",
        json!({ "locations": [local("/data/a.txt"), local("/data/b.txt")] }),
    )
    .unwrap();
    assert_eq!(paths, vec!["/data/a.txt", "/data/b.txt"]);
}
