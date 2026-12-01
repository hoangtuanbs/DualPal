//! Commands for browsing archives as folders.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use dualpal_core::vfs::archive::{Download, OpenProgress, ProgressFn};
use dualpal_core::vfs::FileSystem;
use dualpal_core::{CancellationToken, Error, Location};
use serde::Serialize;
use tauri::State;

use crate::AppState;

type CmdResult<T> = Result<T, Error>;

/// Downloads kept for the open requests that are asking for a password, by
/// request. A retry with the password reuses its download; cancelling the
/// request drops it, which removes the download.
static PENDING: LazyLock<Mutex<HashMap<u64, Download>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// An archive opened as a folder.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedArchive {
    /// File system id of the archive's contents.
    fs_id: String,
    /// The archive's file name.
    name: String,
    /// Where the archive file is.
    source: Location,
}

/// Progress of `open_archive` `request`, sent as `archive-progress`.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveProgress {
    request: u64,
    #[serde(flatten)]
    progress: OpenProgress,
}

/// Open the archive at `location` as a read-only file system. An archive on
/// a server is downloaded first; progress goes out as `archive-progress`
/// events, and [`cancel_open_archive`] stops it. `password` opens a
/// password-protected archive; it is kept in memory only, never logged.
#[tauri::command]
pub async fn open_archive<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    location: Location,
    request: u64,
    password: Option<String>,
) -> CmdResult<OpenedArchive> {
    use tauri::Emitter;
    let cancel = CancellationToken::new();
    state
        .archive_cancel
        .lock()
        .unwrap()
        .insert(request, cancel.clone());
    let last = std::sync::Mutex::new(std::time::Instant::now());
    let progress: ProgressFn = Arc::new(move |p: OpenProgress| {
        let mut last = last.lock().unwrap();
        if last.elapsed().as_millis() < 100 && p.done < p.total {
            return;
        }
        *last = std::time::Instant::now();
        let _ = app.emit(
            "archive-progress",
            ArchiveProgress {
                request,
                progress: p,
            },
        );
    });
    // A retry for the same location reuses the download of the attempt that
    // asked for the password.
    let kept = PENDING.lock().unwrap().remove(&request);
    let download = match kept {
        Some(d) if d.location() == &location => d,
        _ => match state
            .archives
            .download(&location, &cancel, progress.clone())
            .await
        {
            Ok(d) => d,
            Err(e) => {
                state.archive_cancel.lock().unwrap().remove(&request);
                return Err(e);
            }
        },
    };
    let result = state
        .archives
        .open_download(&download, &cancel, progress, password)
        .await;
    state.archive_cancel.lock().unwrap().remove(&request);
    let fs = match result {
        Ok(fs) => fs,
        Err(e @ (Error::PasswordRequired(_) | Error::WrongPassword(_))) => {
            PENDING.lock().unwrap().insert(request, download);
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    Ok(OpenedArchive {
        fs_id: fs.id().to_string(),
        name: fs.name().to_string(),
        source: fs.source().clone(),
    })
}

/// Stop opening archive `request`. Does nothing if it has finished.
#[tauri::command]
pub fn cancel_open_archive(state: State<'_, AppState>, request: u64) {
    if let Some(c) = state.archive_cancel.lock().unwrap().remove(&request) {
        c.cancel();
    }
    // Dropping a download that was waiting for a password removes it.
    PENDING.lock().unwrap().remove(&request);
}

/// Close an open archive once no operation uses it, removing its temporary
/// files.
#[tauri::command]
pub fn close_archive(state: State<'_, AppState>, fs_id: String) {
    state.archives.close(&fs_id);
}
