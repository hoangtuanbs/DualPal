//! Tauri shell: wires `dualpal-core` to the web UI.
//!
//! Commands are thin wrappers around the core; operation progress is pushed
//! to the UI as `operation-updated` events.

mod archive;
mod commands;
mod diff;
mod drag;
mod remote;
mod tools;
mod upgrade;
mod viewer;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dualpal_core::connections::{Connections, MemorySecrets, SecretStore};
use dualpal_core::livesync::LiveSync;
use dualpal_core::places::Favorites;
use dualpal_core::remote_edit::RemoteEditor;
use dualpal_core::rename::RenamePresets;
use dualpal_core::session::SessionStore;
use dualpal_core::settings::SettingsStore;
use dualpal_core::sync::{SyncEngine, SyncFavorites};
use dualpal_core::vault::ProtectedSecrets;
use dualpal_core::vfs::Archives;
use dualpal_core::{ActivityLog, CancellationToken, OperationQueue, Registry};
use tauri::{Emitter, Manager};

/// Keep this many finished operations in the activity log.
const ACTIVITY_CAPACITY: usize = 1000;
/// Operations allowed to run at the same time; the rest wait in the queue.
const MAX_CONCURRENT_OPS: usize = 2;

/// Where the app keeps its state. Tests build this from a temp folder instead
/// of the real profile (PREP-01).
#[derive(Clone, Debug)]
pub struct AppDirs {
    pub data: PathBuf,
    pub cache: PathBuf,
}

pub struct AppState {
    pub registry: Arc<Registry>,
    pub queue: OperationQueue,
    pub favorites: Favorites,
    pub connections: Connections,
    /// The optional master password over the connections' secrets.
    pub vault: Arc<ProtectedSecrets>,
    pub settings: SettingsStore,
    /// Tabs, folders and layout of the last session, restored at launch.
    pub session: SessionStore,
    pub editor: RemoteEditor,
    /// Folder each live connection opened in, by file system id.
    pub start_paths: Mutex<HashMap<String, String>>,
    /// Downloaded copies of remote files for previews and compare apps.
    pub preview_dir: PathBuf,
    /// Remote files staged for drag-out to other apps.
    pub drag_dir: PathBuf,
    pub sync: Arc<SyncEngine>,
    pub live: Arc<LiveSync>,
    pub sync_favorites: SyncFavorites,
    pub rename_presets: RenamePresets,
    /// Stops the folder comparison that is running, if any.
    pub compare_cancel: Mutex<Option<CancellationToken>>,
    /// Folder size calculations that are running, by request id.
    pub folder_size_cancel: Mutex<HashMap<u64, CancellationToken>>,
    /// Name searches that are running, by request id.
    pub find_cancel: Mutex<HashMap<u64, CancellationToken>>,
    /// Archives open as folders, with their downloads and unpacked tars.
    pub archives: Archives,
    /// Archives being opened, by request id.
    pub archive_cancel: Mutex<HashMap<u64, CancellationToken>>,
    /// Files open in the viewer (F3), with their page caches.
    pub viewer: dualpal_core::viewer::Sessions,
    /// Files open in the built-in compare view.
    pub diff: dualpal_core::diff::DiffSessions,
    /// Checksum calculations and verifications that are running, by request id.
    pub checksum_cancel: Mutex<HashMap<u64, CancellationToken>>,
}

/// Build the whole application state on `dirs`. The shell calls this with the
/// real app folders; tests call it with a temp folder and [`MemorySecrets`].
/// `secrets` is the system store; with a master password set, secrets live in
/// `secrets.vault` instead.
pub fn build_state(dirs: AppDirs, secrets: Arc<dyn SecretStore>) -> std::io::Result<AppState> {
    let registry = Arc::new(Registry::with_local());
    let data_dir = dirs.data;
    let favorites = Favorites::open(data_dir.join("favorites.json"));
    let vault = Arc::new(ProtectedSecrets::open(
        data_dir.join("secrets.vault"),
        secrets,
    ));
    let connections = Connections::open(data_dir.join("connections.json"), vault.clone());
    let settings = SettingsStore::open(data_dir.join("settings.json"));
    let session = SessionStore::open(data_dir.join("session.json"));
    let cache_dir = dirs.cache;
    let preview_dir = cache_dir.join("preview");
    // Previews are only useful for one run of the app.
    let _ = std::fs::remove_dir_all(&preview_dir);
    // Staged drag copies are only needed while the drag is in progress.
    let drag_dir = cache_dir.join("drag");
    let _ = std::fs::remove_dir_all(&drag_dir);
    // Kept across runs: copies holding saves that never reached the server
    // come back as sessions to upload.
    let edits_dir = data_dir.join("edits");
    let editor = RemoteEditor::new(registry.clone(), edits_dir);
    let log_path = data_dir.join("activity.jsonl");
    let activity = match ActivityLog::open(&log_path, ACTIVITY_CAPACITY) {
        Ok(log) => log,
        Err(e) => {
            eprintln!(
                "activity log unavailable ({}): {e}; using memory only",
                log_path.display()
            );
            ActivityLog::in_memory(ACTIVITY_CAPACITY)
        }
    };
    // Unfinished copies and moves from the last run come back paused.
    let queue = OperationQueue::with_store(
        registry.clone(),
        Arc::new(activity),
        MAX_CONCURRENT_OPS,
        data_dir.join("queue.json"),
    );
    queue.restore();
    queue.set_bandwidth_limit(settings.get().bandwidth_limit.unwrap_or(0));
    let sync = SyncEngine::new(queue.clone(), Some(data_dir.join("sync-state")));
    let live = LiveSync::new(sync.clone(), queue.clone());
    let sync_favorites = SyncFavorites::open(data_dir.join("syncs.json"));
    let rename_presets = RenamePresets::open(data_dir.join("rename-presets.json"));
    // Like previews, archive copies are only useful for one run.
    let archives = Archives::new(registry.clone(), queue.clone(), cache_dir.join("archives"));

    Ok(AppState {
        registry,
        queue,
        favorites,
        connections,
        vault,
        settings,
        session,
        editor,
        start_paths: Mutex::new(HashMap::new()),
        preview_dir,
        drag_dir,
        sync,
        live,
        sync_favorites,
        rename_presets,
        compare_cancel: Mutex::new(None),
        folder_size_cancel: Mutex::new(HashMap::new()),
        find_cancel: Mutex::new(HashMap::new()),
        archives,
        archive_cancel: Mutex::new(HashMap::new()),
        viewer: dualpal_core::viewer::Sessions::default(),
        diff: dualpal_core::diff::DiffSessions::default(),
        checksum_cancel: Mutex::new(HashMap::new()),
    })
}

/// Forward every broadcast channel as a Tauri event. Called once after
/// [`build_state`].
pub fn spawn_event_forwarders<R: tauri::Runtime>(app: &tauri::AppHandle<R>, state: &AppState) {
    let mut rx = state.queue.subscribe();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match rx.recv().await {
                Ok(info) => {
                    // Archives closed while an operation used them close now.
                    if info.status.is_finished() {
                        if let Some(state) = handle.try_state::<AppState>() {
                            state.archives.reap();
                        }
                    }
                    let _ = handle.emit("operation-updated", info);
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });

    let mut edits = state.editor.subscribe();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match edits.recv().await {
                Ok(s) => {
                    let _ = handle.emit("edit-session-updated", s);
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });

    let mut live_rx = state.live.subscribe();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match live_rx.recv().await {
                Ok(s) => {
                    let _ = handle.emit("live-sync-updated", s);
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// Every command name registered with the IPC layer, for `CMD-000`.
pub const COMMANDS: &[&str] = &[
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
    "drag_stage",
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
    "checksum_calculate",
    "checksum_verify",
    "cancel_checksum",
    "checksum_save",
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
];

/// The single `generate_handler!` list, shared by the app and the tests.
macro_rules! all_commands {
    () => {
        tauri::generate_handler![
            commands::file_systems,
            tools::live_sync_start,
            tools::live_sync_stop,
            tools::live_sync_status,
            commands::home_location,
            commands::list_dir,
            commands::parent_location,
            commands::enqueue_operation,
            commands::cancel_operation,
            commands::operations,
            commands::clear_finished_operations,
            commands::pause_operation,
            commands::resume_operation,
            commands::set_queue_paused,
            commands::queue_paused,
            commands::set_bandwidth_limit,
            commands::set_operation_limit,
            commands::failed_items,
            commands::retry_failed,
            commands::save_failure_report,
            commands::activity,
            commands::clear_activity,
            commands::volumes,
            commands::available_space,
            commands::favorites,
            commands::add_favorite,
            commands::remove_favorite,
            commands::reorder_favorites,
            commands::open_path,
            drag::drag_stage,
            commands::open_terminal,
            commands::about_info,
            commands::third_party_notices,
            commands::open_url,
            upgrade::latest_release,
            upgrade::download_upgrade,
            upgrade::apply_upgrade,
            commands::stat,
            commands::folder_size,
            commands::cancel_folder_size,
            commands::find_files,
            commands::cancel_find_files,
            commands::checksum_calculate,
            commands::checksum_verify,
            commands::cancel_checksum,
            commands::checksum_save,
            commands::read_text,
            commands::write_text,
            remote::connections,
            remote::save_connection,
            remote::import_connections,
            remote::remove_connection,
            remote::reorder_connections,
            remote::connect,
            remote::disconnect,
            remote::add_connection_favorite,
            remote::remove_connection_favorite,
            remote::ssh_config_hosts,
            remote::open_file,
            remote::edit_sessions,
            remote::stop_edit_session,
            remote::upload_edit_session,
            remote::resolve_edit_conflict,
            remote::preview_path,
            remote::settings,
            remote::save_settings,
            remote::update_settings,
            remote::session,
            remote::save_session,
            remote::secrets_status,
            remote::protect_secrets,
            remote::unlock_secrets,
            remote::lock_secrets,
            remote::change_master_password,
            remote::unprotect_secrets,
            remote::reset_secrets,
            tools::sync_plan,
            tools::cancel_compare,
            tools::run_sync,
            tools::forget_sync_history,
            tools::sync_favorites,
            tools::save_sync_favorite,
            tools::remove_sync_favorite,
            tools::rename_preview,
            tools::rename_presets,
            tools::save_rename_preset,
            tools::remove_rename_preset,
            tools::diff_tools,
            tools::compare_files,
            tools::activity_insights,
            archive::open_archive,
            archive::cancel_open_archive,
            archive::close_archive,
            viewer::viewer_open,
            viewer::viewer_read,
            viewer::viewer_search,
            viewer::viewer_count_lines,
            viewer::viewer_cancel,
            viewer::viewer_close,
            diff::diff_open,
            diff::diff_lines,
            diff::diff_set_options,
            diff::diff_set_encoding,
            diff::diff_apply,
            diff::diff_save,
            diff::diff_cancel,
            diff::diff_close,
        ]
    };
}

/// Register the same command list the app uses on a test builder (PREP-01).
pub fn register_handlers<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.invoke_handler(all_commands!())
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn env_ms(var: &str) -> Option<u64> {
    std::env::var(var)
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|n| *n > 0)
}

/// App folders, honouring the test overrides (PREP-02).
fn app_dirs(app: &tauri::App) -> std::io::Result<AppDirs> {
    let mut active: Vec<&str> = Vec::new();
    let data = match env_path("DUALPAL_DATA_DIR") {
        Some(p) => {
            active.push("DUALPAL_DATA_DIR");
            p
        }
        None => app
            .path()
            .app_data_dir()
            .map_err(|e| std::io::Error::other(e.to_string()))?,
    };
    let cache = match env_path("DUALPAL_CACHE_DIR") {
        Some(p) => {
            active.push("DUALPAL_CACHE_DIR");
            p
        }
        None => app
            .path()
            .app_cache_dir()
            .map_err(|e| std::io::Error::other(e.to_string()))?,
    };
    if std::env::var_os("DUALPAL_HOME").is_some() {
        active.push("DUALPAL_HOME");
    }
    if !active.is_empty() {
        eprintln!("dualpal: test overrides active: {}", active.join(", "));
    }
    Ok(AppDirs { data, cache })
}

fn secrets_from_env() -> Arc<dyn SecretStore> {
    if std::env::var("DUALPAL_SECRETS").as_deref() == Ok("memory") {
        eprintln!("dualpal: test overrides active: DUALPAL_SECRETS");
        Arc::new(MemorySecrets::default())
    } else {
        remote::secrets()
    }
}

/// Plugins that exist only on desktop: in-app updates, relaunch after one,
/// native drag-out of files, and the window's size and position kept from
/// the last run.
#[cfg(desktop)]
fn desktop_plugins<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    use tauri_plugin_window_state::StateFlags;
    builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        // Lets the window start a native drag of files to other apps.
        .plugin(tauri_plugin_drag::init())
        .plugin(
            tauri_plugin_window_state::Builder::new()
                // Size, place and maximized, not visibility or decorations,
                // so the window always opens visible with its frame.
                .with_state_flags(StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED)
                .build(),
        )
}

/// WebKitGTK's DMA-BUF renderer leaves the window blank or white on many
/// Linux setups (NVIDIA drivers, some Wayland compositors, AppImages on newer
/// distros). Turn it off unless the user chose otherwise. Must run before
/// any other thread starts, since it changes the environment.
#[cfg(target_os = "linux")]
fn linux_webview_workarounds() {
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
}

/// Menu id of the app menu's Settings… item; choosing it sends
/// [`OPEN_SETTINGS_EVENT`] to the window.
const SETTINGS_MENU_ID: &str = "settings";
/// Event that opens the Settings screen in the UI.
pub const OPEN_SETTINGS_EVENT: &str = "open-settings";

/// The standard macOS menu with Settings… (⌘,) after About in the app menu.
/// Other systems have no app menu; the Settings screen opens from the
/// keyboard and the command palette there.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn app_menu<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind, PredefinedMenuItem};
    let menu = Menu::default(app)?;
    if let Some(MenuItemKind::Submenu(app_menu)) = menu.items()?.into_iter().next() {
        let settings = MenuItem::with_id(
            app,
            SETTINGS_MENU_ID,
            "Settings…",
            true,
            Some("CmdOrCtrl+,"),
        )?;
        let separator = PredefinedMenuItem::separator(app)?;
        app_menu.insert_items(&[&settings, &separator], 2)?;
    }
    Ok(menu)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    linux_webview_workarounds();
    let builder = tauri::Builder::default().plugin(tauri_plugin_opener::init());
    #[cfg(desktop)]
    let builder = desktop_plugins(builder);
    #[cfg(target_os = "macos")]
    let builder = builder.menu(app_menu).on_menu_event(|app, event| {
        if event.id().0 == SETTINGS_MENU_ID {
            let _ = app.emit(OPEN_SETTINGS_EVENT, ());
        }
    });
    builder
        .setup(|app| {
            let state = build_state(app_dirs(app)?, secrets_from_env())?;
            if let Some(ms) = env_ms("DUALPAL_LIVE_POLL_MS") {
                state.live.with_poll_interval(Duration::from_millis(ms));
            }
            if let Some(ms) = env_ms("DUALPAL_WATCH_DEBOUNCE_MS") {
                state.live.with_watch_debounce(Duration::from_millis(ms));
            }
            spawn_event_forwarders(app.handle(), &state);
            app.manage(state);
            Ok(())
        })
        .invoke_handler(all_commands!())
        .build(tauri::generate_context!())
        .expect("error while running Dual Pal")
        .run(|app, event| {
            // Remove downloaded and unpacked archives.
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    state.archives.close_all();
                }
            }
        });
}
