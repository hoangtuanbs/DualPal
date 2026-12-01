//! Archives as read-only folders (`dualpal_core::vfs::archive`): every
//! format is built in a temp folder, opened, listed and read, and copied out
//! through the operation queue.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dualpal_core::vfs::archive::{open_archive, Archives, ProgressFn, ENCRYPTED};
use dualpal_core::vfs::{EntryKind, FileSystem, LocalFs};
use dualpal_core::{
    CancellationToken, ConflictPolicy, Error, Location, Operation, OperationStatus, Registry,
};
use dualpal_testkit::MemFs;
use tokio::io::AsyncReadExt;
use zip::unstable::write::FileOptionsExt;

/// The files every test archive holds (folders are implied by the paths).
const FILES: &[(&str, &[u8])] = &[
    ("top.txt", b"top level"),
    ("docs/a.txt", b"alpha"),
    ("docs/deep/b.txt", b"bravo bravo"),
    ("docs/deep/empty.txt", b""),
];

fn no_progress() -> ProgressFn {
    Arc::new(|_| {})
}

fn make_zip(path: &Path, files: &[(&str, &[u8])], dirs: &[&str]) {
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for d in dirs {
        w.add_directory(*d, opts).unwrap();
    }
    for (name, data) in files {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap();
}

/// A tar written header by header, so that names are kept exactly as given
/// (tar::Builder refuses `..`).
fn tar_bytes(files: &[(&str, &[u8])], dirs: &[&str]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    let mut put = |name: &str, data: &[u8], dir: bool| {
        let mut h = tar::Header::new_gnu();
        let bytes = name.as_bytes();
        h.as_old_mut().name[..bytes.len()].copy_from_slice(bytes);
        h.set_size(data.len() as u64);
        h.set_mode(if dir { 0o755 } else { 0o644 });
        h.set_mtime(1_600_000_000);
        h.set_entry_type(if dir {
            tar::EntryType::Directory
        } else {
            tar::EntryType::Regular
        });
        h.set_cksum();
        b.append(&h, data).unwrap();
    };
    for d in dirs {
        put(d, b"", true);
    }
    for (name, data) in files {
        put(name, data, false);
    }
    b.into_inner().unwrap()
}

fn make_7z(path: &Path, files: &[(&str, &[u8])], dirs: &[&str]) {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter};
    let mut w = ArchiveWriter::new(std::fs::File::create(path).unwrap()).unwrap();
    for d in dirs {
        w.push_archive_entry::<&[u8]>(ArchiveEntry::new_directory(d), None)
            .unwrap();
    }
    for (name, data) in files {
        let entry = ArchiveEntry::new_file(name);
        if data.is_empty() {
            w.push_archive_entry::<&[u8]>(entry, None).unwrap();
        } else {
            w.push_archive_entry(entry, Some(*data)).unwrap();
        }
    }
    w.finish().unwrap();
}

/// CRC-32 (IEEE), as RAR uses for headers (low 16 bits) and data.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A RAR 4 header block: its CRC16 covers everything after the CRC field.
fn rar_block(kind: u8, flags: u16, rest: &[u8]) -> Vec<u8> {
    let mut b = vec![kind];
    b.extend((flags).to_le_bytes());
    b.extend(((7 + rest.len()) as u16).to_le_bytes());
    b.extend(rest);
    let crc = (crc32(&b) & 0xFFFF) as u16;
    let mut out = crc.to_le_bytes().to_vec();
    out.extend(b);
    out
}

/// One RAR 4 file entry, stored (not compressed): (name, data, folder,
/// encrypted flag, declared unpacked size).
fn rar_file(name: &str, data: &[u8], dir: bool, encrypted: bool, unp: u64) -> Vec<u8> {
    let mut h = Vec::new();
    h.extend((data.len() as u32).to_le_bytes()); // PACK_SIZE
    h.extend((unp as u32).to_le_bytes()); // UNP_SIZE
    h.push(3); // HOST_OS: Unix
    h.extend(crc32(data).to_le_bytes());
    // 2020-09-13 12:26:40 as a DOS time.
    let date: u32 = ((2020 - 1980) << 9) | (9 << 5) | 13;
    let time: u32 = (12 << 11) | (26 << 5) | 20;
    h.extend(((date << 16) | time).to_le_bytes());
    h.push(29); // UNP_VER
    h.push(0x30); // METHOD: store
    h.extend((name.len() as u16).to_le_bytes());
    h.extend((if dir { 0o40755u32 } else { 0o100644 }).to_le_bytes());
    h.extend(name.as_bytes());
    let mut flags = 0x8000u16; // LONG_BLOCK: data follows
    if dir {
        flags |= 0x00E0;
    }
    if encrypted {
        flags |= 0x0004;
    }
    let mut out = rar_block(0x74, flags, &h);
    out.extend(data);
    out
}

/// A RAR 4 archive of stored entries, for tests (no RAR writer is
/// available, and storing needs none).
fn rar_bytes(files: &[(&str, &[u8])], dirs: &[&str]) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    out.extend(rar_block(0x73, 0, &[0; 6]));
    for d in dirs {
        out.extend(rar_file(d.trim_end_matches('/'), b"", true, false, 0));
    }
    for (name, data) in files {
        out.extend(rar_file(name, data, false, false, data.len() as u64));
    }
    out.extend(rar_block(0x7B, 0x4000, &[]));
    out
}

/// Write an archive called `name` holding `files` into `dir`; the format
/// follows the name.
fn make(dir: &Path, name: &str, files: &[(&str, &[u8])], dirs: &[&str]) -> PathBuf {
    let path = dir.join(name);
    let tar = || tar_bytes(files, dirs);
    if name.ends_with(".zip") {
        make_zip(&path, files, dirs);
    } else if name.ends_with(".7z") {
        make_7z(&path, files, dirs);
    } else if name.ends_with(".tar") {
        std::fs::write(&path, tar()).unwrap();
    } else if name.ends_with(".rar") {
        std::fs::write(&path, rar_bytes(files, dirs)).unwrap();
    } else if name.ends_with(".tgz") || name.ends_with(".tar.gz") {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(&tar()).unwrap();
        std::fs::write(&path, e.finish().unwrap()).unwrap();
    } else if name.ends_with(".tar.bz2") {
        let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
        e.write_all(&tar()).unwrap();
        std::fs::write(&path, e.finish().unwrap()).unwrap();
    } else if name.ends_with(".tar.xz") {
        std::fs::write(&path, compress("xz", &tar())).unwrap();
    } else if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
        std::fs::write(&path, compress("zst", &tar())).unwrap();
    } else {
        panic!("unknown format {name}");
    }
    path
}

/// `data` compressed as gz, bz2, xz or zst.
fn compress(how: &str, data: &[u8]) -> Vec<u8> {
    match how {
        "gz" => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        "bz2" => {
            let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        "xz" => {
            let mut e =
                lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(6))
                    .unwrap();
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        "zst" => {
            ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
        }
        _ => panic!("unknown compression {how}"),
    }
}

const FORMATS: &[&str] = &[
    "t.zip",
    "t.tar",
    "t.tgz",
    "t.tar.gz",
    "t.tar.bz2",
    "t.tar.xz",
    "t.tar.zst",
    "t.tzst",
    "t.7z",
    "t.rar",
];

async fn open_local(
    registry: &Registry,
    path: &Path,
    scratch: &Path,
) -> dualpal_core::Result<Arc<dyn FileSystem>> {
    open_with(registry, path, scratch, None).await
}

/// Open the archive at `path` with `password` (none: as [`open_local`]).
async fn open_with(
    registry: &Registry,
    path: &Path,
    scratch: &Path,
    password: Option<&str>,
) -> dualpal_core::Result<Arc<dyn FileSystem>> {
    let loc = Location::new(LocalFs::ID, path.to_string_lossy());
    let fs = open_archive(
        registry,
        &loc,
        "archive:test".into(),
        scratch,
        &CancellationToken::new(),
        no_progress(),
        password.map(str::to_string),
    )
    .await?;
    Ok(Arc::new(fs))
}

async fn read_all(fs: &dyn FileSystem, path: &str) -> std::io::Result<Vec<u8>> {
    let mut r = fs.open_read(path).await.map_err(std::io::Error::other)?;
    let mut out = Vec::new();
    r.read_to_end(&mut out).await?;
    Ok(out)
}

fn names(entries: &[dualpal_core::Entry]) -> Vec<String> {
    let mut v: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
    v.sort();
    v
}

/// VFS-ARC-001: every format lists nested folders and reads each file back.
#[tokio::test]
async fn lists_and_reads_every_format() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    for name in FORMATS {
        let path = make(tmp.path(), name, FILES, &["docs/"]);
        let fs = open_local(&registry, &path, &tmp.path().join("scratch"))
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            names(&fs.list("/").await.unwrap()),
            ["docs", "top.txt"],
            "{name}"
        );
        assert_eq!(
            names(&fs.list("/docs").await.unwrap()),
            ["a.txt", "deep"],
            "{name}"
        );
        assert_eq!(
            names(&fs.list("/docs/deep").await.unwrap()),
            ["b.txt", "empty.txt"],
            "{name}"
        );
        let docs = fs.stat("/docs").await.unwrap();
        assert_eq!(docs.kind, EntryKind::Dir, "{name}");
        for (file, data) in FILES {
            let p = format!("/{file}");
            let e = fs.stat(&p).await.unwrap();
            assert_eq!(e.kind, EntryKind::File, "{name} {file}");
            assert_eq!(e.size, data.len() as u64, "{name} {file}");
            assert!(e.readonly);
            assert_eq!(
                read_all(fs.as_ref(), &p).await.unwrap(),
                *data,
                "{name} {file}"
            );
        }
        // Paths behave like a folder tree.
        assert_eq!(fs.parent("/docs/deep").as_deref(), Some("/docs"));
        assert_eq!(fs.parent("/docs").as_deref(), Some("/"));
        assert_eq!(fs.parent("/"), None);
        assert_eq!(fs.join("/", "docs"), "/docs");
        assert!(fs.is_within("/docs/a.txt", "/docs"));
        assert!(!fs.is_within("/docsx", "/docs"));
        assert_eq!(fs.file_name("/").as_deref(), Some("t"));
        assert!(matches!(fs.stat("/missing").await, Err(Error::NotFound(_))));
        assert!(fs.open_read("/docs").await.is_err());
    }
}

/// VFS-ARC-002: anything that would change an archive fails as read-only.
#[tokio::test]
async fn archives_are_read_only() {
    let tmp = tempfile::tempdir().unwrap();
    let path = make(tmp.path(), "r.zip", FILES, &[]);
    let fs = open_local(&Registry::with_local(), &path, tmp.path())
        .await
        .unwrap();
    let errors = [
        fs.create_dir("/new").await.err(),
        fs.remove_file("/top.txt").await.err(),
        fs.remove_dir("/docs").await.err(),
        fs.rename("/top.txt", "/x.txt").await.err(),
        fs.open_write("/top.txt").await.err(),
        fs.trash("/top.txt").await.err(),
        fs.set_mode("/top.txt", 0o600).await.err(),
    ];
    for e in errors {
        let e = e.expect("write refused");
        assert_eq!(e.kind(), "permissionDenied");
        assert!(e.to_string().contains("read-only"), "{e}");
    }
}

/// VFS-ARC-003: empty archives open as empty folders.
#[tokio::test]
async fn empty_archives_are_empty_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    for name in FORMATS {
        let path = make(tmp.path(), &format!("empty-{name}"), &[], &[]);
        let fs = open_local(&registry, &path, tmp.path())
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(fs.list("/").await.unwrap().is_empty(), "{name}");
    }
}

/// VFS-ARC-004: a damaged or fake archive gives a clear error, not a listing.
#[tokio::test]
async fn corrupt_archives_fail_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    // Not an archive at all, under every name.
    for name in FORMATS {
        let path = tmp.path().join(format!("fake-{name}"));
        std::fs::write(
            &path,
            b"this is not an archive, just some text that goes on",
        )
        .unwrap();
        let e = open_local(&registry, &path, tmp.path()).await.err();
        let e = e.unwrap_or_else(|| panic!("{name} opened"));
        assert!(
            matches!(e, Error::Invalid(_) | Error::Unsupported(_)),
            "{name}: {e}"
        );
    }
    // A real archive cut in half.
    for name in ["cut.zip", "cut.7z", "cut.tgz", "cut.rar"] {
        let big: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let path = make(tmp.path(), name, &[("big.bin", &big)], &[]);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        let opened = open_local(&registry, &path, tmp.path()).await;
        match opened {
            Err(e) => assert!(matches!(e, Error::Invalid(_)), "{name}: {e}"),
            // A tar whose end is missing may list; its file must not read.
            Ok(fs) => assert!(read_all(fs.as_ref(), "/big.bin").await.is_err(), "{name}"),
        }
    }
}

/// VFS-ARC-005: `../` and absolute entry names stay inside the archive,
/// and copying them out never writes outside the destination.
#[tokio::test]
async fn traversal_names_stay_inside() {
    let tmp = tempfile::tempdir().unwrap();
    let evil: &[(&str, &[u8])] = &[
        ("../evil.txt", b"one"),
        ("/abs.txt", b"two"),
        ("a/../../../up.txt", b"three"),
    ];
    let registry = Arc::new(Registry::with_local());
    let queue = dualpal_testkit::queue(registry.clone());
    for name in ["evil.zip", "evil.tar", "evil.rar"] {
        let path = make(tmp.path(), name, evil, &[]);
        let fs = open_local(&registry, &path, &tmp.path().join("scratch"))
            .await
            .unwrap();
        assert_eq!(
            names(&fs.list("/").await.unwrap()),
            ["abs.txt", "evil.txt", "up.txt"]
        );
        assert_eq!(read_all(fs.as_ref(), "/evil.txt").await.unwrap(), b"one");

        // Extract into out/inner: nothing may land in out/.
        let out = tmp.path().join(format!("out-{name}"));
        let inner = out.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        registry.register(fs.clone());
        let info = dualpal_testkit::queue::run(
            &queue,
            Operation::Copy {
                sources: vec![Location::new(fs.id(), "/")],
                destination: Location::new(LocalFs::ID, inner.to_string_lossy()),
                conflict: ConflictPolicy::Fail,
            },
        )
        .await;
        assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
        registry.unregister(fs.id());
        let mut top: Vec<_> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        top.sort();
        assert_eq!(top, ["inner"]);
        assert_eq!(std::fs::read(inner.join("evil/up.txt")).unwrap(), b"three");
        assert!(!tmp.path().join("evil.txt").exists());
    }
}

/// Flip the "encrypted" bit of every central directory record.
fn mark_encrypted(path: &Path) {
    let mut b = std::fs::read(path).unwrap();
    let mut i = 0;
    while i + 4 <= b.len() {
        if &b[i..i + 4] == b"PK\x01\x02" {
            b[i + 8] |= 1;
        }
        i += 1;
    }
    std::fs::write(path, b).unwrap();
}

/// VFS-ARC-006: password-protected archives ask for a password.
#[tokio::test]
async fn encrypted_archives_are_named_as_such() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    let zip = make(tmp.path(), "locked.zip", FILES, &[]);
    mark_encrypted(&zip);
    let e = open_local(&registry, &zip, tmp.path()).await.err().unwrap();
    assert_eq!(e.kind(), "passwordRequired");
    assert!(e.to_string().contains(ENCRYPTED), "{e}");

    for encrypt_header in [true, false] {
        use sevenz_rust2::{encoder_options::AesEncoderOptions, ArchiveEntry, ArchiveWriter};
        use sevenz_rust2::{EncoderMethod, Password};
        let path = tmp.path().join(format!("locked-{encrypt_header}.7z"));
        let mut w = ArchiveWriter::new(std::fs::File::create(&path).unwrap()).unwrap();
        w.set_content_methods(vec![
            AesEncoderOptions::new(Password::from("secret")).into(),
            EncoderMethod::LZMA2.into(),
        ]);
        w.set_encrypt_header(encrypt_header);
        w.push_archive_entry(ArchiveEntry::new_file("x.txt"), Some(&b"hidden text"[..]))
            .unwrap();
        w.finish().unwrap();
        let e = open_local(&registry, &path, tmp.path())
            .await
            .err()
            .unwrap();
        assert_eq!(e.kind(), "passwordRequired", "header {encrypt_header}");
        assert!(
            e.to_string().contains(ENCRYPTED),
            "header {encrypt_header}: {e}"
        );
    }
}

/// VFS-ARC-007: zip entries sharing their data (an overlapping zip bomb)
/// are refused.
#[tokio::test]
async fn overlapping_zip_entries_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let path = make(
        tmp.path(),
        "bomb.zip",
        &[("a.txt", b"aaaa"), ("b.txt", b"bbbb")],
        &[],
    );
    // Point the second central record at the first local header.
    let mut b = std::fs::read(&path).unwrap();
    let records: Vec<usize> = (0..b.len() - 4)
        .filter(|&i| &b[i..i + 4] == b"PK\x01\x02")
        .collect();
    let first = b[records[0] + 42..records[0] + 46].to_vec();
    b[records[1] + 42..records[1] + 46].copy_from_slice(&first);
    std::fs::write(&path, b).unwrap();
    let e = open_local(&Registry::with_local(), &path, tmp.path())
        .await
        .err()
        .unwrap();
    assert!(e.to_string().contains("zip bomb"), "{e}");
}

/// VFS-ARC-007: an entry whose data, which starts after a long name in its
/// local header, runs into the next entry's header is refused too.
#[tokio::test]
async fn overlap_after_a_long_local_name_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .last_modified_time(zip::DateTime::default());
    let zip_with = |files: &[(&str, &[u8])]| {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    };
    // b.txt's local header and data, as the writer lays them out.
    let alone = zip_with(&[("b.txt", b"bbbb")]);
    let quoted = alone[..30 + 5 + 4].to_vec();
    assert_eq!(&quoted[..4], b"PK\x03\x04");
    // a.txt has a long name and holds that header as its data.
    let long = format!("{}.txt", "a".repeat(200));
    let mut b = zip_with(&[(&long, &quoted), ("b.txt", b"bbbb")]);
    let a_data = (30 + long.len()) as u32;
    // Point b.txt's central record into a.txt's data.
    let records: Vec<usize> = (0..b.len() - 4)
        .filter(|&i| &b[i..i + 4] == b"PK\x01\x02")
        .collect();
    b[records[1] + 42..records[1] + 46].copy_from_slice(&a_data.to_le_bytes());
    let path = tmp.path().join("long.zip");
    std::fs::write(&path, b).unwrap();
    let e = open_local(&Registry::with_local(), &path, tmp.path())
        .await
        .err()
        .expect("opened");
    assert!(e.to_string().contains("zip bomb"), "{e}");
}

/// VFS-ARC-008: copying out of an archive goes through the queue with
/// progress, and copying the archive's top makes a folder named after it.
#[tokio::test]
async fn extract_through_the_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Arc::new(Registry::with_local());
    let queue = dualpal_testkit::queue(registry.clone());
    let archives = Archives::new(registry.clone(), queue.clone(), tmp.path().join("scratch"));
    for name in FORMATS {
        let path = make(tmp.path(), name, FILES, &[]);
        let loc = Location::new(LocalFs::ID, path.to_string_lossy());
        let fs = archives
            .open(&loc, &CancellationToken::new(), no_progress())
            .await
            .unwrap();
        let out = tmp.path().join(format!("out-{name}"));
        std::fs::create_dir(&out).unwrap();
        let info = dualpal_testkit::queue::run(
            &queue,
            Operation::Copy {
                sources: vec![Location::new(fs.id(), "/")],
                destination: Location::new(LocalFs::ID, out.to_string_lossy()),
                conflict: ConflictPolicy::Fail,
            },
        )
        .await;
        assert_eq!(
            info.status,
            OperationStatus::Completed,
            "{name}: {:?}",
            info.error
        );
        assert_eq!(info.progress.files_done, FILES.len() as u64);
        assert_eq!(
            info.progress.bytes_done,
            FILES.iter().map(|(_, d)| d.len() as u64).sum::<u64>()
        );
        for (file, data) in FILES {
            assert_eq!(
                std::fs::read(out.join("t").join(file)).unwrap(),
                *data,
                "{name} {file}"
            );
        }
        // Moving out of an archive copies and then fails to delete.
        let moved = dualpal_testkit::queue::run(
            &queue,
            Operation::Move {
                sources: vec![Location::new(fs.id(), "/top.txt")],
                destination: Location::new(LocalFs::ID, out.to_string_lossy()),
                conflict: ConflictPolicy::Fail,
            },
        )
        .await;
        assert_eq!(moved.status, OperationStatus::Failed);
        assert!(fs.stat("/top.txt").await.is_ok());
        archives.close(fs.id());
    }
    assert!(archives.ids().is_empty());
}

/// VFS-ARC-009: an archive on a server is downloaded to the scratch folder,
/// and the scratch folder goes once the archive is closed and unused.
#[tokio::test]
async fn archives_on_servers_are_downloaded_and_cleaned_up() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Arc::new(Registry::with_local());
    let server = MemFs::new("mem");
    let local = make(tmp.path(), "remote.tgz", FILES, &[]);
    server.seed_dir("/pub");
    server.seed_file("/pub/remote.tgz", std::fs::read(&local).unwrap());
    registry.register(Arc::new(server));
    let queue = dualpal_testkit::queue(registry.clone());
    let scratch = tmp.path().join("scratch");
    let archives = Archives::new(registry.clone(), queue, scratch.clone());

    let phases = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = phases.clone();
    let progress: ProgressFn = Arc::new(move |p| seen.lock().unwrap().push(p.phase));
    let fs = archives
        .open(
            &Location::new("mem", "/pub/remote.tgz"),
            &CancellationToken::new(),
            progress,
        )
        .await
        .unwrap();
    assert_eq!(fs.source(), &Location::new("mem", "/pub/remote.tgz"));
    assert_eq!(fs.display_name(), "remote.tgz");
    assert!(registry.get(fs.id()).is_ok());
    let phases = phases.lock().unwrap().clone();
    assert!(
        phases.contains(&"download") && phases.contains(&"unpack"),
        "{phases:?}"
    );
    assert_eq!(
        read_all(fs.as_ref(), "/docs/a.txt").await.unwrap(),
        b"alpha"
    );
    assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 1);

    // A reader still open keeps the files; dropping everything removes them.
    let reader = fs.open_read("/docs/deep/b.txt").await.unwrap();
    let id = fs.id().to_string();
    archives.close(&id);
    assert!(registry.get(&id).is_err());
    drop(fs);
    let mut reader = reader;
    let mut text = Vec::new();
    reader.read_to_end(&mut text).await.unwrap();
    assert_eq!(text, b"bravo bravo");
    drop(reader);
    dualpal_testkit::eventually(
        "scratch folder removed",
        std::time::Duration::from_secs(5),
        || {
            std::fs::read_dir(&scratch)
                .map(|d| d.count() == 0)
                .unwrap_or(true)
        },
    )
    .await;

    // Cancelling while opening stops it.
    let cancel = CancellationToken::new();
    cancel.cancel();
    let e = archives
        .open(
            &Location::new("mem", "/pub/remote.tgz"),
            &cancel,
            no_progress(),
        )
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{e}");
    archives.close_all();
    assert!(!scratch.exists());
}

/// VFS-ARC-010: an archive an operation still uses stays open until the
/// operation ends.
#[tokio::test]
async fn close_waits_for_operations() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Arc::new(Registry::with_local());
    // One slot, taken by a slow copy, so the extraction waits in the queue.
    let queue = dualpal_testkit::queue_with(
        registry.clone(),
        Arc::new(dualpal_core::ActivityLog::in_memory(10)),
        1,
    );
    let archives = Archives::new(registry.clone(), queue.clone(), tmp.path().join("scratch"));
    let path = make(tmp.path(), "w.zip", FILES, &[]);
    let fs = archives
        .open(
            &Location::new(LocalFs::ID, path.to_string_lossy()),
            &CancellationToken::new(),
            no_progress(),
        )
        .await
        .unwrap();
    let out = tmp.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let id = queue.enqueue(Operation::Copy {
        sources: vec![Location::new(fs.id(), "/docs")],
        destination: Location::new(LocalFs::ID, out.to_string_lossy()),
        conflict: ConflictPolicy::Fail,
    });
    archives.close(fs.id());
    let info = queue.wait(id).await.unwrap();
    assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
    assert_eq!(std::fs::read(out.join("docs/a.txt")).unwrap(), b"alpha");
    archives.reap();
    assert!(registry.get(fs.id()).is_err());
    assert!(archives.ids().is_empty());
}

/// VFS-ARC-010: an extraction that stopped on an existing file keeps its
/// archive open after it is closed, so "Replace existing" can run, until
/// the finished operations are cleared.
#[tokio::test]
async fn failed_extraction_can_be_retried_after_close() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Arc::new(Registry::with_local());
    let queue = dualpal_testkit::queue(registry.clone());
    let archives = Archives::new(registry.clone(), queue.clone(), tmp.path().join("scratch"));
    let path = make(tmp.path(), "pack.zip", FILES, &[]);
    let fs = archives
        .open(
            &Location::new(LocalFs::ID, path.to_string_lossy()),
            &CancellationToken::new(),
            no_progress(),
        )
        .await
        .unwrap();
    let id = fs.id().to_string();
    drop(fs);
    let out = tmp.path().join("out");
    std::fs::create_dir_all(out.join("pack")).unwrap();
    std::fs::write(out.join("pack/top.txt"), b"old").unwrap();
    let copy = |conflict| Operation::Copy {
        sources: vec![Location::new(&id, "/")],
        destination: Location::new(LocalFs::ID, out.to_string_lossy()),
        conflict,
    };
    let op = queue.enqueue(copy(ConflictPolicy::Fail));
    // Extract Here lets go of the archive right after queueing.
    archives.close(&id);
    let info = queue.wait(op).await.unwrap();
    assert_eq!(info.status, OperationStatus::Failed);
    assert_eq!(info.error.unwrap().kind, "alreadyExists");
    archives.reap();
    assert!(registry.get(&id).is_ok(), "closed before the retry");

    let info = dualpal_testkit::queue::run(&queue, copy(ConflictPolicy::Overwrite)).await;
    assert_eq!(info.status, OperationStatus::Completed, "{:?}", info.error);
    assert_eq!(
        std::fs::read(out.join("pack/top.txt")).unwrap(),
        b"top level"
    );
    archives.reap();
    assert!(registry.get(&id).is_ok());

    queue.clear_finished();
    archives.reap();
    assert!(registry.get(&id).is_err());
    assert!(archives.ids().is_empty());
}

/// VFS-ARC-011: folder sizes and name search work inside an archive.
#[tokio::test]
async fn folder_size_and_find_work_inside() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Arc::new(Registry::with_local());
    let path = make(tmp.path(), "s.7z", FILES, &[]);
    let fs = open_local(&registry, &path, tmp.path()).await.unwrap();
    registry.register(fs.clone());
    let size = dualpal_core::folder_size::calculate(
        &registry,
        &Location::new(fs.id(), "/docs"),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!((size.bytes, size.files, size.folders), (16, 3, 1));
    let found = dualpal_core::search::find_by_name(
        &registry,
        &Location::new(fs.id(), "/"),
        "b.txt",
        dualpal_core::search::SearchOptions::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].path, "/docs/deep/b.txt");
}

/// VFS-ARC-012: a single compressed file (.gz, .bz2, .xz, .zst) opens as a
/// folder holding that file; one that holds a tar shows the tar's tree.
#[tokio::test]
async fn single_compressed_files_open_as_one_file() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    let text: Vec<u8> = b"line of a log file\n".repeat(5000);
    for how in ["gz", "bz2", "xz", "zst"] {
        let path = tmp.path().join(format!("server.log.{how}"));
        std::fs::write(&path, compress(how, &text)).unwrap();
        let fs = open_local(&registry, &path, &tmp.path().join("scratch"))
            .await
            .unwrap_or_else(|e| panic!("{how}: {e}"));
        let list = fs.list("/").await.unwrap();
        assert_eq!(names(&list), ["server.log"], "{how}");
        assert_eq!(list[0].kind, EntryKind::File, "{how}");
        assert_eq!(list[0].size, text.len() as u64, "{how}");
        assert!(list[0].modified_ms.is_some(), "{how}");
        assert_eq!(
            read_all(fs.as_ref(), "/server.log").await.unwrap(),
            text,
            "{how}"
        );
        assert_eq!(fs.file_name("/").as_deref(), Some("server.log"), "{how}");

        // A tar compressed under a plain name is still shown as a tar.
        let path = tmp.path().join(format!("backup.{how}"));
        std::fs::write(&path, compress(how, &tar_bytes(FILES, &["docs/"]))).unwrap();
        let fs = open_local(&registry, &path, &tmp.path().join("scratch"))
            .await
            .unwrap_or_else(|e| panic!("backup.{how}: {e}"));
        assert_eq!(
            names(&fs.list("/").await.unwrap()),
            ["docs", "top.txt"],
            "{how}"
        );
        assert_eq!(
            read_all(fs.as_ref(), "/docs/a.txt").await.unwrap(),
            b"alpha"
        );
    }

    // Concatenated zstd frames (as `cat a.zst b.zst` makes) read as one.
    let mut two = compress("zst", b"first ");
    two.extend(compress("zst", b"second"));
    let path = tmp.path().join("joined.txt.zst");
    std::fs::write(&path, two).unwrap();
    let fs = open_local(&registry, &path, &tmp.path().join("scratch"))
        .await
        .unwrap();
    assert_eq!(
        read_all(fs.as_ref(), "/joined.txt").await.unwrap(),
        b"first second"
    );

    // An empty file compressed is an empty file.
    let path = tmp.path().join("empty.txt.gz");
    std::fs::write(&path, compress("gz", b"")).unwrap();
    let fs = open_local(&registry, &path, &tmp.path().join("scratch"))
        .await
        .unwrap();
    assert_eq!(fs.stat("/empty.txt").await.unwrap().size, 0);
    assert_eq!(read_all(fs.as_ref(), "/empty.txt").await.unwrap(), b"");
}

/// VFS-ARC-013: RAR archives (read through UnRAR): times are kept, an
/// encrypted entry is named as such, and damaged data fails the read.
#[tokio::test]
async fn rar_details() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();

    let path = make(tmp.path(), "t.rar", FILES, &["docs/"]);
    let fs = open_local(&registry, &path, &tmp.path().join("scratch"))
        .await
        .unwrap();
    // 2020-09-13 12:26:40, stored as a local DOS time: within a day of it.
    let ms = fs.stat("/top.txt").await.unwrap().modified_ms.unwrap();
    assert!((ms - 1_600_000_000_000).abs() <= 86_400_000, "{ms}");

    // An encrypted entry.
    let mut bytes = b"Rar!\x1a\x07\x00".to_vec();
    bytes.extend(rar_block(0x73, 0, &[0; 6]));
    bytes.extend(rar_file("secret.txt", b"hidden", false, true, 6));
    bytes.extend(rar_block(0x7B, 0x4000, &[]));
    let path = tmp.path().join("locked.rar");
    std::fs::write(&path, bytes).unwrap();
    match open_local(&registry, &path, &tmp.path().join("scratch")).await {
        Err(Error::PasswordRequired(m)) => assert_eq!(m, ENCRYPTED),
        other => panic!("{:?}", other.map(|_| ())),
    }

    // A flipped data byte: the CRC check fails the read, not the listing.
    let mut bytes = rar_bytes(&[("a.txt", b"alpha bravo")], &[]);
    let at = bytes.windows(5).position(|w| w == b"alpha").unwrap();
    bytes[at] = b'A';
    let path = tmp.path().join("flipped.rar");
    std::fs::write(&path, bytes).unwrap();
    let fs = open_local(&registry, &path, &tmp.path().join("scratch"))
        .await
        .unwrap();
    assert_eq!(names(&fs.list("/").await.unwrap()), ["a.txt"]);
    assert!(read_all(fs.as_ref(), "/a.txt").await.is_err());
}

// ---- passwords ---------------------------------------------------------------

/// A zip of `files`, each encrypted with AES and `password`.
fn make_zip_aes(path: &Path, files: &[(&str, &[u8])], password: &str) {
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .with_aes_encryption(zip::AesMode::Aes256, password);
    for (name, data) in files {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap();
}

/// A 7z of `files`, encrypted with AES and `password`; `encrypt_header`
/// also hides the file names.
fn make_7z_aes(path: &Path, files: &[(&str, &[u8])], password: &str, encrypt_header: bool) {
    use sevenz_rust2::{encoder_options::AesEncoderOptions, ArchiveEntry, ArchiveWriter};
    use sevenz_rust2::{EncoderMethod, Password};
    let mut w = ArchiveWriter::new(std::fs::File::create(path).unwrap()).unwrap();
    w.set_content_methods(vec![
        AesEncoderOptions::new(Password::from(password)).into(),
        EncoderMethod::LZMA2.into(),
    ]);
    w.set_encrypt_header(encrypt_header);
    for (name, data) in files {
        w.push_archive_entry(ArchiveEntry::new_file(name), Some(*data))
            .unwrap();
    }
    w.finish().unwrap();
}

/// Lists and reads back the files of [`FILES`] through `fs`.
async fn check_contents(fs: &dyn FileSystem) {
    assert_eq!(names(&fs.list("/").await.unwrap()), ["docs", "top.txt"]);
    assert_eq!(
        read_all(fs, "/docs/deep/b.txt").await.unwrap(),
        b"bravo bravo"
    );
    assert_eq!(read_all(fs, "/top.txt").await.unwrap(), b"top level");
}

/// Asserts that `r` failed with `kind`, and that the error never shows the
/// password `secret` that it was given.
fn assert_error_kind<T>(r: dualpal_core::Result<T>, kind: &str) {
    match r {
        Ok(_) => panic!("expected {kind}, but the archive opened"),
        Err(e) => {
            assert_eq!(e.kind(), kind, "{e}");
            assert!(!e.to_string().contains("hunter2"), "{e}");
        }
    }
}

/// A password-protected zip: no password and a wrong one are refused by
/// kind, the right one lists and reads the files.
#[tokio::test]
async fn zip_password_opens_and_wrong_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    let path = tmp.path().join("locked.zip");
    make_zip_aes(&path, FILES, "secret");
    let scratch = tmp.path().join("scratch");

    assert_error_kind(
        open_with(&registry, &path, &scratch, None).await,
        "passwordRequired",
    );
    assert_error_kind(
        open_with(&registry, &path, &scratch, Some("hunter2")).await,
        "wrongPassword",
    );
    let fs = open_with(&registry, &path, &scratch, Some("secret"))
        .await
        .unwrap();
    check_contents(fs.as_ref()).await;
    // The archive can be copied out of, as any other.
    assert_eq!(fs.stat("/docs/a.txt").await.unwrap().size, 5);
}

/// Wrong and missing passwords for 7z, with the header encrypted (the
/// names are hidden too) and not: the right password lists and reads.
#[tokio::test]
async fn sevenz_password_opens_and_wrong_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    for encrypt_header in [true, false] {
        let path = tmp.path().join(format!("locked-{encrypt_header}.7z"));
        make_7z_aes(&path, FILES, "secret", encrypt_header);
        let scratch = tmp.path().join(format!("scratch-{encrypt_header}"));
        let at = format!("header {encrypt_header}");

        assert_error_kind(
            open_with(&registry, &path, &scratch, None).await,
            "passwordRequired",
        );
        assert_error_kind(
            open_with(&registry, &path, &scratch, Some("hunter2")).await,
            "wrongPassword",
        );
        let fs = open_with(&registry, &path, &scratch, Some("secret"))
            .await
            .unwrap_or_else(|e| panic!("{at}: {e}"));
        check_contents(fs.as_ref()).await;
    }
}

/// A RAR whose file is marked encrypted. No RAR writer is available and
/// there is no encrypted RAR fixture, so only the plumbing is checked:
/// without a password the archive is refused by kind, and with one it
/// lists. The file's bytes are stored, not encrypted, so nothing here
/// checks decryption or a wrong password.
#[tokio::test]
async fn rar_password_is_asked_for_and_passed_on() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    let mut bytes = b"Rar!\x1a\x07\x00".to_vec();
    bytes.extend(rar_block(0x73, 0, &[0; 6]));
    bytes.extend(rar_file("secret.txt", b"hidden", false, true, 6));
    bytes.extend(rar_block(0x7B, 0x4000, &[]));
    let path = tmp.path().join("locked.rar");
    std::fs::write(&path, bytes).unwrap();
    let scratch = tmp.path().join("scratch");

    assert_error_kind(
        open_with(&registry, &path, &scratch, None).await,
        "passwordRequired",
    );
    let fs = open_with(&registry, &path, &scratch, Some("secret"))
        .await
        .unwrap();
    assert_eq!(names(&fs.list("/").await.unwrap()), ["secret.txt"]);
}

/// A password given for an archive with no encrypted files is not needed
/// and is ignored; the registry path ([`Archives`]) passes it on too.
#[tokio::test]
async fn passwords_reach_the_registry_and_plain_archives_ignore_them() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Arc::new(Registry::with_local());
    let plain = make(tmp.path(), "plain.zip", FILES, &[]);
    let fs = open_with(&registry, &plain, &tmp.path().join("s1"), Some("x"))
        .await
        .unwrap();
    check_contents(fs.as_ref()).await;

    let locked = tmp.path().join("locked.zip");
    make_zip_aes(&locked, FILES, "secret");
    let queue = dualpal_testkit::queue(registry.clone());
    let archives = Archives::new(registry.clone(), queue, tmp.path().join("scratch"));
    let loc = Location::new(LocalFs::ID, locked.to_string_lossy());
    let cancel = CancellationToken::new();
    assert_error_kind(
        archives.open(&loc, &cancel, no_progress()).await,
        "passwordRequired",
    );
    let fs = archives
        .open_with_password(&loc, &cancel, no_progress(), Some("secret".into()))
        .await
        .unwrap();
    check_contents(fs.as_ref()).await;
}

/// A zip of `files`, each encrypted with the legacy ZipCrypto of `password`.
fn make_zip_crypto(path: &Path, files: &[(&str, &[u8])], password: &str) {
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .with_deprecated_encryption(password.as_bytes())
        .unwrap();
    for (name, data) in files {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap();
}

/// A zip with a plain entry and an AES-encrypted one, both with data.
fn make_zip_mixed(path: &Path, password: &str) {
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let plain = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let locked = plain.with_aes_encryption(zip::AesMode::Aes256, password);
    w.start_file("plain.txt", plain).unwrap();
    w.write_all(b"plain text").unwrap();
    w.start_file("locked.txt", locked).unwrap();
    w.write_all(b"locked text").unwrap();
    w.finish().unwrap();
}

/// A zip of ZipCrypto entries: no password is refused by kind, a wrong one
/// too, and the right one lists and reads the files.
#[tokio::test]
async fn zip_crypto_password_opens_and_wrong_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    let path = tmp.path().join("legacy.zip");
    make_zip_crypto(&path, FILES, "secret");
    let scratch = tmp.path().join("scratch");

    assert_error_kind(
        open_with(&registry, &path, &scratch, None).await,
        "passwordRequired",
    );
    assert_error_kind(
        open_with(&registry, &path, &scratch, Some("hunter2")).await,
        "wrongPassword",
    );
    let fs = open_with(&registry, &path, &scratch, Some("secret"))
        .await
        .unwrap();
    check_contents(fs.as_ref()).await;
}

/// A zip mixing a plain and an encrypted entry: the password lists both
/// and reads both, and the plain entry is not garbled by the password.
#[tokio::test]
async fn zip_mixing_plain_and_encrypted_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    let path = tmp.path().join("mixed.zip");
    make_zip_mixed(&path, "secret");
    let scratch = tmp.path().join("scratch");

    assert_error_kind(
        open_with(&registry, &path, &scratch, None).await,
        "passwordRequired",
    );
    assert_error_kind(
        open_with(&registry, &path, &scratch, Some("hunter2")).await,
        "wrongPassword",
    );
    let fs = open_with(&registry, &path, &scratch, Some("secret"))
        .await
        .unwrap();
    assert_eq!(
        names(&fs.list("/").await.unwrap()),
        ["locked.txt", "plain.txt"]
    );
    assert_eq!(
        read_all(fs.as_ref(), "/plain.txt").await.unwrap(),
        b"plain text"
    );
    assert_eq!(
        read_all(fs.as_ref(), "/locked.txt").await.unwrap(),
        b"locked text"
    );
}

/// A password retry for a download on a server reuses the download: one
/// scratch folder holds it through a wrong attempt and the right one.
#[tokio::test]
async fn password_retry_reuses_the_download() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Arc::new(Registry::with_local());
    let server = MemFs::new("mem");
    let local = tmp.path().join("locked.zip");
    make_zip_aes(&local, FILES, "secret");
    server.seed_dir("/pub");
    server.seed_file("/pub/locked.zip", std::fs::read(&local).unwrap());
    registry.register(Arc::new(server));
    let queue = dualpal_testkit::queue(registry.clone());
    let scratch = tmp.path().join("scratch");
    let archives = Archives::new(registry.clone(), queue, scratch.clone());
    let loc = Location::new("mem", "/pub/locked.zip");
    let cancel = CancellationToken::new();
    let folders = || std::fs::read_dir(&scratch).unwrap().count();

    let download = archives
        .download(&loc, &cancel, no_progress())
        .await
        .unwrap();
    assert_eq!(folders(), 1);
    assert_error_kind(
        archives
            .open_download(&download, &cancel, no_progress(), None)
            .await,
        "passwordRequired",
    );
    assert_error_kind(
        archives
            .open_download(&download, &cancel, no_progress(), Some("hunter2".into()))
            .await,
        "wrongPassword",
    );
    assert_eq!(folders(), 1, "a retry downloads again");
    let fs = archives
        .open_download(&download, &cancel, no_progress(), Some("secret".into()))
        .await
        .unwrap();
    check_contents(fs.as_ref()).await;
}

/// The 7z password check stops when the open is cancelled.
#[tokio::test]
async fn sevenz_password_check_honours_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = Registry::with_local();
    let path = tmp.path().join("locked.7z");
    make_7z_aes(&path, FILES, "secret", false);
    let loc = Location::new(LocalFs::ID, path.to_string_lossy());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let r = open_archive(
        &registry,
        &loc,
        "archive:cancel".into(),
        &tmp.path().join("scratch"),
        &cancel,
        no_progress(),
        Some("secret".into()),
    )
    .await;
    assert_error_kind(r, "cancelled");
}
