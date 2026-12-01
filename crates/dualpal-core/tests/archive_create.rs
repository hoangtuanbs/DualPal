//! Creating 7z and tar.gz archives (`Operation::Compress` with a format),
//! checked by reading them back through the archive reader.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dualpal_core::vfs::archive::{open_archive, ProgressFn};
use dualpal_core::vfs::{EntryKind, FileSystem};
use dualpal_core::{
    ActivityLog, ArchiveFormat, CancellationToken, Location, Operation, OperationQueue,
    OperationStatus, Registry,
};
use tokio::io::AsyncReadExt;

fn loc(p: &Path) -> Location {
    Location::new("local", p.to_string_lossy())
}

fn write(p: &Path, content: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn local_queue() -> OperationQueue {
    OperationQueue::new(
        Arc::new(Registry::with_local()),
        Arc::new(ActivityLog::in_memory(1000)),
        2,
    )
}

async fn run(q: &OperationQueue, op: Operation) -> dualpal_core::OperationInfo {
    let id = q.enqueue(op);
    tokio::time::timeout(Duration::from_secs(60), q.wait(id))
        .await
        .expect("the operation finishes")
        .expect("operation known")
}

fn no_progress() -> ProgressFn {
    Arc::new(|_| {})
}

/// Every entry under `dir` as `path -> contents` (`None` for folders).
async fn walk(fs: &dyn FileSystem, dir: &str, out: &mut BTreeMap<String, Option<String>>) {
    for e in fs.list(dir).await.unwrap() {
        let path = if dir == "/" {
            format!("/{}", e.name)
        } else {
            format!("{dir}/{}", e.name)
        };
        if e.kind == EntryKind::Dir {
            out.insert(path.clone(), None);
            Box::pin(walk(fs, &path, out)).await;
        } else {
            let mut text = String::new();
            let mut r = fs.open_read(&path).await.unwrap();
            r.read_to_string(&mut text).await.unwrap();
            out.insert(path, Some(text));
        }
    }
}

/// Opens `archive` through the archive reader and lists all of it.
async fn read_back(archive: &Path, scratch: &Path) -> BTreeMap<String, Option<String>> {
    let registry = Registry::with_local();
    let fs = open_archive(
        &registry,
        &loc(archive),
        "archive:created".into(),
        scratch,
        &CancellationToken::new(),
        no_progress(),
        None,
    )
    .await
    .unwrap_or_else(|e| panic!("{}: {e}", archive.display()));
    let mut out = BTreeMap::new();
    walk(&fs, "/", &mut out).await;
    out
}

/// A tree with unicode names, nested folders, an empty folder and an empty
/// file.
fn make_source(root: &Path) -> std::path::PathBuf {
    let src = root.join("Ünïcødé");
    write(&src.join("日本語.txt"), "こんにちは");
    write(&src.join("emoji 🎉.md"), "party");
    write(&src.join("empty.bin"), "");
    write(&src.join("docs/deep/notes.txt"), "nested");
    std::fs::create_dir_all(src.join("vide/leer")).unwrap();
    src
}

fn expected() -> BTreeMap<String, Option<String>> {
    [
        ("/Ünïcødé", None),
        ("/Ünïcødé/docs", None),
        ("/Ünïcødé/docs/deep", None),
        ("/Ünïcødé/docs/deep/notes.txt", Some("nested")),
        ("/Ünïcødé/emoji 🎉.md", Some("party")),
        ("/Ünïcødé/empty.bin", Some("")),
        ("/Ünïcødé/vide", None),
        ("/Ünïcødé/vide/leer", None),
        ("/Ünïcødé/日本語.txt", Some("こんにちは")),
    ]
    .into_iter()
    .map(|(p, c)| (p.to_string(), c.map(str::to_string)))
    .collect()
}

/// Creates an archive of `format` from the sample tree and reads it back.
async fn round_trip(format: ArchiveFormat, ext: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let src = make_source(tmp.path());
    let out = tmp.path().join(format!("out{ext}"));

    let info = run(
        &local_queue(),
        Operation::Compress {
            sources: vec![loc(&src)],
            destination: loc(&out),
            format,
        },
    )
    .await;
    assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
    assert_eq!(info.progress.files_done, 4, "{format:?}");
    assert!(
        std::fs::read_dir(tmp.path()).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("dualpal")),
        "no temporary files are left behind"
    );

    let got = read_back(&out, &tmp.path().join("scratch")).await;
    assert_eq!(got, expected(), "{format:?}");
}

/// TAR-GZ-001 — tar.gz keeps unicode names, nested and empty folders and
/// empty files.
#[tokio::test]
async fn tar_gz_round_trip_keeps_names_folders_and_empty_files() {
    round_trip(ArchiveFormat::TarGz, ".tar.gz").await;
}

/// SEVEN-Z-001 — 7z keeps unicode names, nested and empty folders and empty
/// files.
#[tokio::test]
async fn seven_z_round_trip_keeps_names_folders_and_empty_files() {
    round_trip(ArchiveFormat::SevenZ, ".7z").await;
}

/// A single file, not a folder, is archived at the top level.
#[tokio::test]
async fn single_file_round_trips_in_each_new_format() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("notes 日本.txt");
    write(&src, "one file");
    for (format, ext) in [
        (ArchiveFormat::TarGz, "tar.gz"),
        (ArchiveFormat::SevenZ, "7z"),
    ] {
        let out = tmp.path().join(format!("single.{ext}"));
        let info = run(
            &local_queue(),
            Operation::Compress {
                sources: vec![loc(&src)],
                destination: loc(&out),
                format,
            },
        )
        .await;
        assert_eq!(
            info.status,
            OperationStatus::Completed,
            "{ext}: {:?}",
            info.error
        );
        let got = read_back(&out, &tmp.path().join("scratch")).await;
        let want: BTreeMap<String, Option<String>> =
            [("/notes 日本.txt".to_string(), Some("one file".to_string()))].into();
        assert_eq!(got, want, "{ext}");
    }
}

/// Compressing onto an existing file is `alreadyExists` in every format, and
/// the file is left alone.
#[tokio::test]
async fn compress_onto_an_existing_file_is_refused_for_every_format() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("a.txt");
    write(&src, "a");
    for (format, name) in [
        (ArchiveFormat::Zip, "taken.zip"),
        (ArchiveFormat::SevenZ, "taken.7z"),
        (ArchiveFormat::TarGz, "taken.tar.gz"),
    ] {
        let existing = tmp.path().join(name);
        write(&existing, "not an archive, but mine");

        let info = run(
            &local_queue(),
            Operation::Compress {
                sources: vec![loc(&src)],
                destination: loc(&existing),
                format,
            },
        )
        .await;
        assert_eq!(info.status, OperationStatus::Failed, "{name}");
        assert_eq!(info.error.unwrap().kind, "alreadyExists", "{name}");
        assert_eq!(
            std::fs::read_to_string(&existing).unwrap(),
            "not an archive, but mine",
            "{name}"
        );
    }
}

/// Queued operations written before the format existed are ZIP archives.
#[test]
fn compress_without_a_format_is_zip() {
    let op = Operation::Compress {
        sources: vec![Location::new("local", "/a")],
        destination: Location::new("local", "/a.zip"),
        format: ArchiveFormat::SevenZ,
    };
    let mut value = serde_json::to_value(&op).unwrap();
    assert_eq!(value["format"], "7z");
    value.as_object_mut().unwrap().remove("format");
    let old: Operation = serde_json::from_value(value).unwrap();
    assert!(matches!(
        old,
        Operation::Compress {
            format: ArchiveFormat::Zip,
            ..
        }
    ));
    assert_eq!(serde_json::to_value(ArchiveFormat::TarGz).unwrap(), "tarGz");
}

/// Pseudo-random bytes, so the encoder has real work to do.
fn noise(n: usize) -> Vec<u8> {
    let mut x = 0x2545_f491u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

/// Starts compressing `sources`, runs `change` once the encoder is part-way
/// through, and returns the finished operation.
async fn compress_while(
    sources: Vec<Location>,
    out: &Path,
    format: ArchiveFormat,
    change: impl FnOnce(),
) -> dualpal_core::OperationInfo {
    let q = local_queue();
    let mut rx = q.subscribe();
    let id = q.enqueue(Operation::Compress {
        sources,
        destination: loc(out),
        format,
    });
    while let Ok(info) = rx.recv().await {
        if info.id == id && info.status == OperationStatus::Running && info.progress.bytes_done > 0
        {
            change();
            break;
        }
    }
    tokio::time::timeout(Duration::from_secs(60), q.wait(id))
        .await
        .expect("the operation finishes")
        .expect("operation known")
}

const FORMATS: [(ArchiveFormat, &str); 2] = [
    (ArchiveFormat::TarGz, ".tar.gz"),
    (ArchiveFormat::SevenZ, ".7z"),
];

/// A file that is shorter than when it was listed fails the job, and no
/// archive is left behind.
#[tokio::test]
async fn a_file_that_shrinks_while_archived_fails_the_job() {
    for (format, ext) in FORMATS {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("shrinking.bin");
        std::fs::write(&src, noise(8 * 1024 * 1024)).unwrap();
        let out = tmp.path().join(format!("shrunk{ext}"));

        let info = compress_while(vec![loc(&src)], &out, format, || {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&src)
                .unwrap()
                .set_len(0)
                .unwrap();
        })
        .await;
        assert_eq!(info.status, OperationStatus::Failed, "{ext}");
        assert!(!out.exists(), "{ext}: no archive is left behind");
        assert_eq!(
            std::fs::read_dir(tmp.path()).unwrap().count(),
            1,
            "{ext}: only the source is left"
        );
    }
}

/// A file that grew after it was listed fails the job rather than being
/// archived short or with data its header does not account for.
#[tokio::test]
async fn a_file_that_grows_while_archived_fails_the_job() {
    for (format, ext) in FORMATS {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("growing.bin");
        std::fs::write(&src, noise(8 * 1024 * 1024)).unwrap();
        let out = tmp.path().join(format!("grown{ext}"));

        let info = compress_while(vec![loc(&src)], &out, format, || {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&src)
                .unwrap()
                .write_all(&noise(1024 * 1024))
                .unwrap();
        })
        .await;
        assert_eq!(info.status, OperationStatus::Failed, "{ext}");
        assert!(!out.exists(), "{ext}: no archive is left behind");
    }
}

/// An empty file that has data by the time it is archived fails the job
/// (7z stores empty files without a data stream, so this is the check that
/// keeps their data from being dropped silently).
#[tokio::test]
async fn an_empty_file_that_gains_data_fails_the_job() {
    for (format, ext) in FORMATS {
        let tmp = tempfile::tempdir().unwrap();
        // The sources are encoded in order, so the big file is being
        // archived when the empty one, listed as empty, gains data.
        let big = tmp.path().join("big.bin");
        std::fs::write(&big, noise(8 * 1024 * 1024)).unwrap();
        let empty = tmp.path().join("empty.txt");
        std::fs::write(&empty, "").unwrap();
        let out = tmp.path().join(format!("gained{ext}"));

        let info = compress_while(vec![loc(&big), loc(&empty)], &out, format, || {
            std::fs::write(&empty, "late data").unwrap()
        })
        .await;
        assert_eq!(info.status, OperationStatus::Failed, "{ext}");
        assert!(!out.exists(), "{ext}: no archive is left behind");
    }
}
