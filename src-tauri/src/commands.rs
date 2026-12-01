use dualpal_core::checksum::{Algorithm, ChecksumEntry, ChecksumProgress, VerifyReport};
use dualpal_core::folder_size::FolderSize;
use dualpal_core::ops::FailedItem;
use dualpal_core::places::Favorite;
use dualpal_core::search::{SearchCriteria, SearchHit, SearchOptions, SearchResult};
use dualpal_core::{
    ActivityRecord, CancellationToken, ConflictPolicy, Entry, Error, Location, Operation,
    OperationInfo, TransferOptions,
};
use serde::Serialize;
use tauri::State;
use uuid::Uuid;

use crate::AppState;

type CmdResult<T> = Result<T, Error>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSystemInfo {
    id: String,
    name: String,
}

#[tauri::command]
pub fn file_systems(state: State<'_, AppState>) -> Vec<FileSystemInfo> {
    state
        .registry
        .ids()
        .into_iter()
        .filter_map(|id| state.registry.get(&id).ok())
        .map(|fs| FileSystemInfo {
            id: fs.id().to_string(),
            name: fs.display_name(),
        })
        .collect()
}

/// The user's home folder on the local disk. `DUALPAL_HOME` overrides it for
/// tests and packaged smoke runs (PREP-02).
#[tauri::command]
pub fn home_location<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> CmdResult<Location> {
    use tauri::Manager;
    let home = dualpal_core::places::home_dir()
        .or_else(|| app.path().home_dir().ok())
        .ok_or_else(|| Error::NotFound("no home folder".into()))?;
    Ok(Location::new(
        dualpal_core::vfs::LocalFs::ID,
        home.to_string_lossy(),
    ))
}

#[tauri::command]
pub async fn list_dir(state: State<'_, AppState>, location: Location) -> CmdResult<Vec<Entry>> {
    let fs = state.registry.get(&location.fs)?;
    fs.list(&location.path).await
}

#[tauri::command]
pub fn parent_location(
    state: State<'_, AppState>,
    location: Location,
) -> CmdResult<Option<Location>> {
    let fs = state.registry.get(&location.fs)?;
    Ok(fs
        .parent(&location.path)
        .map(|p| Location::new(location.fs, p)))
}

/// Queue an operation; progress arrives as `operation-updated` events.
/// Async so that it runs on the Tokio runtime the queue spawns onto.
#[tauri::command]
pub async fn enqueue_operation(
    state: State<'_, AppState>,
    operation: Operation,
    options: Option<TransferOptions>,
) -> CmdResult<Uuid> {
    Ok(state
        .queue
        .enqueue_with(operation, options.unwrap_or_default()))
}

/// Pause an operation after the chunk it is writing.
#[tauri::command]
pub fn pause_operation(state: State<'_, AppState>, id: Uuid) -> bool {
    state.queue.pause(id)
}

/// Resume a paused operation, or start one kept from the last run. Async so
/// that it runs on the Tokio runtime.
#[tauri::command]
pub async fn resume_operation(state: State<'_, AppState>, id: Uuid) -> CmdResult<bool> {
    Ok(state.queue.resume(id))
}

#[tauri::command]
pub fn set_queue_paused(state: State<'_, AppState>, paused: bool) {
    state.queue.set_queue_paused(paused)
}

#[tauri::command]
pub fn queue_paused(state: State<'_, AppState>) -> bool {
    state.queue.queue_paused()
}

/// Set the global bandwidth limit (bytes per second, 0 for none) and keep it
/// in the settings.
#[tauri::command]
pub fn set_bandwidth_limit(state: State<'_, AppState>, bytes_per_sec: u64) -> CmdResult<()> {
    let mut s = state.settings.get();
    s.bandwidth_limit = (bytes_per_sec > 0).then_some(bytes_per_sec);
    state.settings.set(s)?;
    state.queue.set_bandwidth_limit(bytes_per_sec);
    Ok(())
}

/// Give one operation its own limit (0 for none), or `null` for the global one.
#[tauri::command]
pub fn set_operation_limit(
    state: State<'_, AppState>,
    id: Uuid,
    bytes_per_sec: Option<u64>,
) -> bool {
    state.queue.set_operation_limit(id, bytes_per_sec)
}

#[tauri::command]
pub fn failed_items(state: State<'_, AppState>, id: Uuid) -> Vec<FailedItem> {
    state.queue.failed_items(id)
}

/// Copy or move the failed items of `id` again as a new operation.
#[tauri::command]
pub async fn retry_failed(
    state: State<'_, AppState>,
    id: Uuid,
    conflict: Option<ConflictPolicy>,
) -> CmdResult<Uuid> {
    state
        .queue
        .retry_failed(id, conflict)
        .ok_or_else(|| Error::Invalid("nothing to retry".into()))
}

/// Save the list of failed items of `id` as a new text file at `location`.
#[tauri::command]
pub async fn save_failure_report(
    state: State<'_, AppState>,
    id: Uuid,
    location: Location,
) -> CmdResult<()> {
    let text = dualpal_core::ops::failure_report(&state.queue.failed_items(id));
    let fs = state.registry.get(&location.fs)?;
    dualpal_core::vfs::create_text(fs.as_ref(), &location.path, &text).await
}

#[tauri::command]
pub fn cancel_operation(state: State<'_, AppState>, id: Uuid) -> bool {
    state.queue.cancel(id)
}

#[tauri::command]
pub fn operations(state: State<'_, AppState>) -> Vec<OperationInfo> {
    state.queue.list()
}

#[tauri::command]
pub fn clear_finished_operations(state: State<'_, AppState>) {
    state.queue.clear_finished();
    // Archives kept for retrying a failed extraction can close now.
    state.archives.reap();
}

#[tauri::command]
pub fn activity(state: State<'_, AppState>) -> Vec<ActivityRecord> {
    state.queue.activity().list()
}

#[tauri::command]
pub fn clear_activity(state: State<'_, AppState>) -> CmdResult<()> {
    state.queue.activity().clear().map_err(|e| Error::Io {
        path: "activity log".into(),
        source: e,
    })
}

// ---- sidebar -----------------------------------------------------------------

#[tauri::command]
pub async fn volumes() -> Vec<dualpal_core::places::Volume> {
    tauri::async_runtime::spawn_blocking(dualpal_core::places::volumes)
        .await
        .unwrap_or_default()
}

/// Free bytes on the volume holding `location` (local only for now).
#[tauri::command]
pub async fn available_space(location: Location) -> Option<u64> {
    if location.fs != dualpal_core::vfs::LocalFs::ID {
        return None;
    }
    tauri::async_runtime::spawn_blocking(move || {
        dualpal_core::places::available_space(&location.path)
    })
    .await
    .ok()
    .flatten()
}

/// Numeric owner of `location`, where its file system has owners (Unix disks, SFTP).
#[tauri::command]
pub async fn ownership(
    state: State<'_, AppState>,
    location: Location,
) -> CmdResult<Option<dualpal_core::vfs::Owner>> {
    let fs = state.registry.get(&location.fs)?;
    fs.owner(&location.path).await
}

#[tauri::command]
pub fn favorites(state: State<'_, AppState>) -> Vec<Favorite> {
    state.favorites.list()
}

#[tauri::command]
pub fn add_favorite(state: State<'_, AppState>, favorite: Favorite) -> CmdResult<Vec<Favorite>> {
    state
        .favorites
        .add(favorite)
        .map_err(|e| io_err("favorites", e))
}

#[tauri::command]
pub fn remove_favorite(state: State<'_, AppState>, location: Location) -> CmdResult<Vec<Favorite>> {
    state
        .favorites
        .remove(&location)
        .map_err(|e| io_err("favorites", e))
}

#[tauri::command]
pub fn reorder_favorites(
    state: State<'_, AppState>,
    from: usize,
    to: usize,
) -> CmdResult<Vec<Favorite>> {
    state
        .favorites
        .reorder(from, to)
        .map_err(|e| io_err("favorites", e))
}

/// Open a file with its default application.
#[tauri::command]
pub fn open_path<R: tauri::Runtime>(app: tauri::AppHandle<R>, location: Location) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    if location.fs != dualpal_core::vfs::LocalFs::ID {
        return Err(Error::Unsupported("opening remote files".into()));
    }
    if dualpal_core::launch_log::record("DUALPAL_OPENER_LOG", &location.path) {
        return Ok(());
    }
    app.opener()
        .open_path(&location.path, None::<&str>)
        .map_err(|e| Error::Io {
            path: location.path.clone(),
            source: std::io::Error::other(e.to_string()),
        })
}

/// Open the system terminal in a local folder.
#[tauri::command]
pub fn open_terminal(location: Location) -> CmdResult<()> {
    if location.fs != dualpal_core::vfs::LocalFs::ID {
        return Err(Error::Unsupported(
            "opening a terminal on a server. Open a local folder first".into(),
        ));
    }
    dualpal_core::terminal::open(std::path::Path::new(&location.path))
}

fn io_err(path: &str, e: std::io::Error) -> Error {
    Error::Io {
        path: path.into(),
        source: e,
    }
}

// ---- preview panel ---------------------------------------------------------

#[tauri::command]
pub async fn stat(state: State<'_, AppState>, location: Location) -> CmdResult<Entry> {
    state.registry.get(&location.fs)?.stat(&location.path).await
}

/// Total size and item counts of a folder. `request` names this calculation
/// so that [`cancel_folder_size`] can stop it.
#[tauri::command]
pub async fn folder_size(
    state: State<'_, AppState>,
    location: Location,
    request: u64,
) -> CmdResult<FolderSize> {
    let cancel = CancellationToken::new();
    state
        .folder_size_cancel
        .lock()
        .unwrap()
        .insert(request, cancel.clone());
    let result = dualpal_core::folder_size::calculate(&state.registry, &location, &cancel).await;
    state.folder_size_cancel.lock().unwrap().remove(&request);
    result
}

/// Stop the folder size calculation `request`. Does nothing if it has finished.
#[tauri::command]
pub fn cancel_folder_size(state: State<'_, AppState>, request: u64) {
    if let Some(c) = state.folder_size_cancel.lock().unwrap().remove(&request) {
        c.cancel();
    }
}

/// Matches found so far by search `request`, sent as `find-files-progress`.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FindProgress {
    request: u64,
    hits: Vec<SearchHit>,
    folders: u64,
    files: u64,
}

/// How long a search from the Find dialog may run. It runs in the
/// background and can be stopped, so the limit only ends a forgotten one.
const FIND_MAX_MILLIS: u64 = 30 * 60 * 1000;

/// Most matches a search from the Find dialog collects.
const FIND_MAX_RESULTS: usize = 10_000;

/// Find files and folders below `location` whose names match `query`, and
/// that meet `criteria` when given (text inside, size, date, kind, hidden;
/// its own `name` is replaced by `query`). `request` names this search so
/// that [`cancel_find_files`] can stop it. Matches are also sent as
/// `find-files-progress` events while the search runs, so the first ones
/// show before a large tree has been read.
#[tauri::command]
pub async fn find_files<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    location: Location,
    query: String,
    criteria: Option<SearchCriteria>,
    request: u64,
) -> CmdResult<SearchResult> {
    use tauri::Emitter;
    let cancel = CancellationToken::new();
    state
        .find_cancel
        .lock()
        .unwrap()
        .insert(request, cancel.clone());
    let criteria = SearchCriteria {
        name: query,
        ..criteria.unwrap_or_default()
    };
    let options = SearchOptions {
        max_millis: FIND_MAX_MILLIS,
        max_results: FIND_MAX_RESULTS,
        ..SearchOptions::default()
    };
    // New matches go out at once; counts at most every 150 ms.
    let mut last = std::time::Instant::now();
    let result = dualpal_core::search::find(
        &state.registry,
        &location,
        &criteria,
        options,
        &cancel,
        |p| {
            if p.hits.is_empty() && last.elapsed().as_millis() < 150 {
                return;
            }
            last = std::time::Instant::now();
            let _ = app.emit(
                "find-files-progress",
                FindProgress {
                    request,
                    hits: p.hits,
                    folders: p.folders,
                    files: p.files,
                },
            );
        },
    )
    .await;
    state.find_cancel.lock().unwrap().remove(&request);
    result
}

/// Stop the search `request`. Does nothing if it has finished.
#[tauri::command]
pub fn cancel_find_files(state: State<'_, AppState>, request: u64) {
    if let Some(c) = state.find_cancel.lock().unwrap().remove(&request) {
        c.cancel();
    }
}

/// Checksum progress for `request`, sent as `checksum-progress` events.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChecksumProgressEvent {
    request: u64,
    #[serde(flatten)]
    progress: ChecksumProgress,
}

/// Forward progress to the window, at most every 150 ms (the last state of a
/// burst can still be dropped; the command's result carries the final state).
fn checksum_reporter<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    request: u64,
) -> impl FnMut(ChecksumProgress) {
    use tauri::Emitter;
    let mut last: Option<std::time::Instant> = None;
    move |progress| {
        if last.is_some_and(|t| t.elapsed().as_millis() < 150) {
            return;
        }
        last = Some(std::time::Instant::now());
        let _ = app.emit(
            "checksum-progress",
            ChecksumProgressEvent { request, progress },
        );
    }
}

/// Hash `names` (items inside `folder`) with `algorithm`, folders recursively.
/// `request` names this calculation for [`cancel_checksum`].
#[tauri::command]
pub async fn checksum_calculate<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    folder: Location,
    names: Vec<String>,
    algorithm: Algorithm,
    request: u64,
) -> CmdResult<Vec<ChecksumEntry>> {
    let cancel = CancellationToken::new();
    state
        .checksum_cancel
        .lock()
        .unwrap()
        .insert(request, cancel.clone());
    let result = dualpal_core::checksum::calculate(
        &state.registry,
        &folder,
        &names,
        algorithm,
        &cancel,
        checksum_reporter(app, request),
    )
    .await;
    state.checksum_cancel.lock().unwrap().remove(&request);
    result
}

/// Check the files listed in the checksum file `file`. `request` names this
/// check for [`cancel_checksum`].
#[tauri::command]
pub async fn checksum_verify<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    file: Location,
    algorithm: Algorithm,
    request: u64,
) -> CmdResult<VerifyReport> {
    let cancel = CancellationToken::new();
    state
        .checksum_cancel
        .lock()
        .unwrap()
        .insert(request, cancel.clone());
    let result = dualpal_core::checksum::verify(
        &state.registry,
        &file,
        algorithm,
        &cancel,
        checksum_reporter(app, request),
    )
    .await;
    state.checksum_cancel.lock().unwrap().remove(&request);
    result
}

/// Stop the checksum calculation or verification `request`. Does nothing if
/// it has finished.
#[tauri::command]
pub fn cancel_checksum(state: State<'_, AppState>, request: u64) {
    if let Some(c) = state.checksum_cancel.lock().unwrap().remove(&request) {
        c.cancel();
    }
}

/// Write the hashes in `entries` to a checksum file `file_name` in `folder`.
#[tauri::command]
pub async fn checksum_save(
    state: State<'_, AppState>,
    folder: Location,
    file_name: String,
    algorithm: Algorithm,
    entries: Vec<ChecksumEntry>,
    overwrite: bool,
) -> CmdResult<Location> {
    dualpal_core::checksum::write_file(
        &state.registry,
        &folder,
        &file_name,
        algorithm,
        &entries,
        overwrite,
    )
    .await
}

#[tauri::command]
pub async fn read_text(
    state: State<'_, AppState>,
    location: Location,
    max_bytes: usize,
) -> CmdResult<dualpal_core::vfs::TextFile> {
    let fs = state.registry.get(&location.fs)?;
    dualpal_core::vfs::read_text(fs.as_ref(), &location.path, max_bytes).await
}

#[tauri::command]
pub async fn write_text(
    state: State<'_, AppState>,
    location: Location,
    text: String,
) -> CmdResult<()> {
    let fs = state.registry.get(&location.fs)?;
    dualpal_core::vfs::write_text(fs.as_ref(), &location.path, &text).await
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutInfo {
    version: String,
    os: String,
    arch: String,
}

/// Version and platform for the About window and support emails.
#[tauri::command]
pub fn about_info<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> AboutInfo {
    AboutInfo {
        version: app.package_info().version.to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    }
}

/// The licenses of the third-party code inside Dual Pal, for the About window.
/// Generated by scripts/licenses/generate.mjs; the installers also ship it as a file.
#[tauri::command]
pub fn third_party_notices() -> &'static str {
    include_str!("../../THIRD_PARTY_NOTICES.txt")
}

/// Open a web or email link in the default browser or mail app.
/// Only https: and mailto: links are allowed.
#[tauri::command]
pub fn open_url<R: tauri::Runtime>(app: tauri::AppHandle<R>, url: String) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    if !(url.starts_with("https://") || url.starts_with("mailto:")) {
        return Err(Error::Unsupported(format!("opening {url}")));
    }
    if dualpal_core::launch_log::record("DUALPAL_OPENER_LOG", &url) {
        return Ok(());
    }
    app.opener()
        .open_url(&url, None::<&str>)
        .map_err(|e| Error::Io {
            path: url.clone(),
            source: std::io::Error::other(e.to_string()),
        })
}
