//! Properties dialog operations: owner, modified date and symbolic links.

use std::path::Path;
use std::sync::Arc;

use dualpal_core::vfs::{FileSystem, LocalFs};
use dualpal_core::{ActivityLog, Location, Operation, OperationQueue, OperationStatus, Registry};

fn loc(p: &Path) -> Location {
    Location::new("local", p.to_string_lossy())
}

fn queue() -> OperationQueue {
    OperationQueue::new(
        Arc::new(Registry::with_local()),
        Arc::new(ActivityLog::in_memory(100)),
        2,
    )
}

async fn run(q: &OperationQueue, op: Operation) -> dualpal_core::OperationInfo {
    let id = q.enqueue(op);
    q.wait(id).await.expect("operation known")
}

#[cfg(unix)]
#[tokio::test]
async fn owner_is_read_and_can_be_set_to_the_current_owner() {
    use std::os::unix::fs::MetadataExt;
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("a.txt");
    std::fs::write(&file, "a").unwrap();
    let fs = LocalFs::new();
    let path = file.to_string_lossy().to_string();

    let meta = std::fs::metadata(&file).unwrap();
    let owner = fs
        .owner(&path)
        .await
        .unwrap()
        .expect("local disks have owners");
    assert_eq!((owner.uid, owner.gid), (meta.uid(), meta.gid()));

    // Setting the owner the file already has needs no root.
    let info = run(
        &queue(),
        Operation::SetOwner {
            location: loc(&file),
            uid: Some(owner.uid),
            gid: None,
        },
    )
    .await;
    assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
    assert_eq!(fs.owner(&path).await.unwrap().unwrap(), owner);
}

#[tokio::test]
async fn sets_the_modified_date() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("dated.txt");
    std::fs::write(&file, "x").unwrap();
    let when: i64 = 1_600_000_000_000;
    let info = run(
        &queue(),
        Operation::SetModified {
            location: loc(&file),
            modified_ms: when,
        },
    )
    .await;
    assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
    let got = LocalFs::new()
        .stat(&file.to_string_lossy())
        .await
        .unwrap()
        .modified_ms
        .unwrap();
    assert_eq!(got / 1000, when / 1000);
}

#[cfg(unix)]
#[tokio::test]
async fn creates_a_relative_symlink_as_typed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("docs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("readme.txt"), "hi").unwrap();
    let link = tmp.path().join("shortcut");
    let info = run(
        &queue(),
        Operation::CreateSymlink {
            target: "docs/readme.txt".into(),
            link: loc(&link),
        },
    )
    .await;
    assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
    let meta = std::fs::symlink_metadata(&link).unwrap();
    assert!(meta.file_type().is_symlink());
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        Path::new("docs/readme.txt")
    );
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "hi");
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_to_overwrite_an_existing_name_with_a_link() {
    let tmp = tempfile::tempdir().unwrap();
    let existing = tmp.path().join("taken");
    std::fs::write(&existing, "keep").unwrap();
    let info = run(
        &queue(),
        Operation::CreateSymlink {
            target: "/somewhere".into(),
            link: loc(&existing),
        },
    )
    .await;
    assert_eq!(info.status, OperationStatus::Failed);
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "keep");
}

#[cfg(unix)]
#[tokio::test]
async fn sets_the_modified_date_of_a_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("photos");
    std::fs::create_dir(&dir).unwrap();
    let when: i64 = 1_500_000_000_000;
    let info = run(
        &queue(),
        Operation::SetModified {
            location: loc(&dir),
            modified_ms: when,
        },
    )
    .await;
    assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
    let got = LocalFs::new()
        .stat(&dir.to_string_lossy())
        .await
        .unwrap()
        .modified_ms
        .unwrap();
    assert!((got - when).abs() <= 1000, "stored {got}, wanted {when}");
}

#[cfg(unix)]
#[tokio::test]
async fn sets_the_modified_date_of_a_read_only_file() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("locked.txt");
    std::fs::write(&file, "x").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
    let when: i64 = 1_400_000_000_000;
    let info = run(
        &queue(),
        Operation::SetModified {
            location: loc(&file),
            modified_ms: when,
        },
    )
    .await;
    assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
    let got = LocalFs::new()
        .stat(&file.to_string_lossy())
        .await
        .unwrap()
        .modified_ms
        .unwrap();
    assert!((got - when).abs() <= 1000, "stored {got}, wanted {when}");
}
