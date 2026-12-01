//! Files dragged out of Dual Pal into other apps. Local files are dragged as
//! they are. Files on other file systems are first downloaded to a staging
//! folder, so the OS receives a real path.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use dualpal_core::remote_edit;
use dualpal_core::vfs::{safe_local_name, LocalFs, Registry};
use dualpal_core::{Error, Location};
use tauri::State;
use uuid::Uuid;

use crate::AppState;

type CmdResult<T> = Result<T, Error>;

/// Largest total size of remote files one drag may download.
const MAX_DRAG_BYTES: u64 = 100 * 1024 * 1024;
/// Staging folders older than this are removed when a new drag starts.
const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Local paths for `locations`, in the same order. Local files keep their
/// path; other files are downloaded into a new staging folder first.
#[tauri::command]
pub async fn drag_stage(
    state: State<'_, AppState>,
    locations: Vec<Location>,
) -> CmdResult<Vec<String>> {
    stage(
        &state.registry,
        &state.drag_dir,
        locations,
        SystemTime::now(),
        MAX_DRAG_BYTES,
    )
    .await
}

/// The work of [`drag_stage`], on a registry and staging root given by the
/// caller. `now` is the time stale folders are judged against, and
/// `max_bytes` caps the total size of the remote files.
async fn stage(
    registry: &Registry,
    root: &Path,
    locations: Vec<Location>,
    now: SystemTime,
    max_bytes: u64,
) -> CmdResult<Vec<String>> {
    remove_stale(root, now, STALE_AFTER);

    // Check every remote entry before downloading anything, so a folder or
    // an oversized selection fails the drag without leaving partial copies.
    let mut remote = Vec::new();
    let mut total: u64 = 0;
    for location in &locations {
        if location.fs == LocalFs::ID {
            continue;
        }
        let fs = registry.get(&location.fs)?;
        let entry = fs.stat(&location.path).await?;
        if entry.is_dir() {
            return Err(Error::Unsupported(
                "dragging a folder from a remote location; copy it to this computer first".into(),
            ));
        }
        total = total.saturating_add(entry.size);
        remote.push((fs, entry.name));
    }
    if total > max_bytes {
        return Err(Error::Unsupported(format!(
            "dragging more than {} MB from remote locations; copy them to this computer first",
            max_bytes / (1024 * 1024)
        )));
    }

    // Each remote item gets its own subfolder, so equal names from different
    // folders (including names that differ only in case) never collide.
    let call_dir = root.join(Uuid::new_v4().simple().to_string());
    let mut remote = remote.into_iter();
    let mut paths = Vec::with_capacity(locations.len());
    for (index, location) in locations.into_iter().enumerate() {
        if location.fs == LocalFs::ID {
            paths.push(location.path);
            continue;
        }
        let (fs, name) = remote.next().expect("one entry per remote location");
        let local = call_dir
            .join(index.to_string())
            .join(safe_local_name(&name));
        remote_edit::download(fs.as_ref(), &location.path, &local).await?;
        paths.push(local.to_string_lossy().into_owned());
    }
    Ok(paths)
}

/// Remove the folders in `root` last changed more than `max_age` before
/// `now`. Best effort: errors are ignored, and files in `root` are left alone.
fn remove_stale(root: &Path, now: SystemTime, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path: PathBuf = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_dir() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let age = now.duration_since(modified).unwrap_or_default();
        if age > max_age {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dualpal_testkit::MemFs;
    use std::sync::Arc;

    fn registry_with_mem() -> (Registry, MemFs) {
        let registry = Registry::with_local();
        let mem = MemFs::new("mem");
        mem.seed_dir("/docs");
        mem.seed_file("/docs/report.txt", b"hello");
        registry.register(Arc::new(mem.clone()));
        (registry, mem)
    }

    #[tokio::test]
    async fn local_path_is_returned_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, _) = registry_with_mem();
        let local = Location::new(LocalFs::ID, "/some/where/file.bin");
        let out = stage(
            &registry,
            dir.path(),
            vec![local],
            SystemTime::now(),
            MAX_DRAG_BYTES,
        )
        .await
        .unwrap();
        assert_eq!(out, vec!["/some/where/file.bin".to_string()]);
        // Nothing is staged for local files.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn remote_file_is_downloaded_under_its_name_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, _) = registry_with_mem();
        let locations = vec![
            Location::new(LocalFs::ID, "/keep.txt"),
            Location::new("mem", "/docs/report.txt"),
        ];
        let out = stage(
            &registry,
            dir.path(),
            locations,
            SystemTime::now(),
            MAX_DRAG_BYTES,
        )
        .await
        .unwrap();
        assert_eq!(out[0], "/keep.txt");
        let staged = PathBuf::from(&out[1]);
        assert!(staged.starts_with(dir.path()));
        assert_eq!(staged.file_name().unwrap(), "report.txt");
        assert_eq!(std::fs::read(&staged).unwrap(), b"hello");
    }

    #[tokio::test]
    async fn remote_folder_is_rejected_before_any_download() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, _) = registry_with_mem();
        let locations = vec![
            Location::new("mem", "/docs/report.txt"),
            Location::new("mem", "/docs"),
        ];
        let err = stage(
            &registry,
            dir.path(),
            locations,
            SystemTime::now(),
            MAX_DRAG_BYTES,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn same_named_remote_files_do_not_collide() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, mem) = registry_with_mem();
        mem.seed_dir("/a");
        mem.seed_dir("/b");
        mem.seed_file("/a/notes.txt", b"first");
        mem.seed_file("/b/notes.txt", b"second");
        mem.seed_file("/b/NOTES.txt", b"third");
        let locations = vec![
            Location::new("mem", "/a/notes.txt"),
            Location::new("mem", "/b/notes.txt"),
            Location::new("mem", "/b/NOTES.txt"),
        ];
        let out = stage(
            &registry,
            dir.path(),
            locations,
            SystemTime::now(),
            MAX_DRAG_BYTES,
        )
        .await
        .unwrap();
        assert_eq!(out.len(), 3);
        let paths: Vec<PathBuf> = out.iter().map(PathBuf::from).collect();
        assert!(paths.iter().all(|p| p.exists()));
        assert_ne!(paths[0], paths[1]);
        assert_ne!(paths[1], paths[2]);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"first");
        assert_eq!(std::fs::read(&paths[1]).unwrap(), b"second");
        assert_eq!(std::fs::read(&paths[2]).unwrap(), b"third");
    }

    #[tokio::test]
    async fn oversized_remote_selection_is_rejected_before_any_download() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, mem) = registry_with_mem();
        mem.seed_file("/docs/big.bin", vec![0u8; 2000]);
        // The 5-byte report would fit on its own; the total is over the cap.
        let locations = vec![
            Location::new("mem", "/docs/report.txt"),
            Location::new("mem", "/docs/big.bin"),
        ];
        let err = stage(&registry, dir.path(), locations, SystemTime::now(), 1000)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn symlink_to_remote_folder_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, mem) = registry_with_mem();
        mem.seed_symlink("/docs-link", "/docs");
        let err = stage(
            &registry,
            dir.path(),
            vec![Location::new("mem", "/docs-link")],
            SystemTime::now(),
            MAX_DRAG_BYTES,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn stale_folders_are_removed_and_fresh_ones_kept() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old");
        let fresh = root.path().join("fresh");
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&fresh).unwrap();
        std::fs::write(old.join("a.txt"), b"x").unwrap();
        std::fs::write(root.path().join("loose.txt"), b"x").unwrap();
        // Make `old` two days old; `fresh` keeps the current time.
        let two_days = SystemTime::now() - Duration::from_secs(48 * 60 * 60);
        std::fs::File::open(&old)
            .unwrap()
            .set_modified(two_days)
            .unwrap();

        remove_stale(root.path(), SystemTime::now(), STALE_AFTER);

        assert!(!old.exists());
        assert!(fresh.exists());
        // Files directly in the root are not staging folders.
        assert!(root.path().join("loose.txt").exists());
    }
}
