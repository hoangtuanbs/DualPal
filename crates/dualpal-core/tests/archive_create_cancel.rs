//! A cancelled 7z or tar.gz compress leaves no temporary file behind. This
//! file holds a single test: it points `TMPDIR` at a private directory to
//! watch the encoder's temporary file, and nothing else may write there.

use std::sync::Arc;
use std::time::Duration;

use dualpal_core::{
    ActivityLog, ArchiveFormat, Location, Operation, OperationQueue, OperationStatus, Registry,
};

fn loc(p: &std::path::Path) -> Location {
    Location::new("local", p.to_string_lossy())
}

/// Pseudo-random bytes, so the encoder has real work to do.
fn noise(n: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

/// Cancelled mid-encode, both formats leave neither an archive nor a
/// temporary file behind.
#[tokio::test]
async fn cancelled_archive_leaves_no_temporary_file() {
    let tmp = tempfile::tempdir().unwrap();
    let scratch = tmp.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    std::env::set_var("TMPDIR", &scratch);

    let big = tmp.path().join("big.bin");
    std::fs::write(&big, noise(32 * 1024 * 1024)).unwrap();

    for (format, ext) in [
        (ArchiveFormat::TarGz, "tar.gz"),
        (ArchiveFormat::SevenZ, "7z"),
    ] {
        let out = tmp.path().join(format!("cancelled.{ext}"));
        let q = OperationQueue::new(
            Arc::new(Registry::with_local()),
            Arc::new(ActivityLog::in_memory(1000)),
            2,
        );
        let mut rx = q.subscribe();
        let id = q.enqueue(Operation::Compress {
            sources: vec![loc(&big)],
            destination: loc(&out),
            format,
        });
        // Cancel once the encoder has read some of the source.
        while let Ok(info) = rx.recv().await {
            if info.id == id
                && info.status == OperationStatus::Running
                && info.progress.bytes_done > 0
            {
                assert!(q.cancel(id));
                break;
            }
        }
        let info = tokio::time::timeout(Duration::from_secs(60), q.wait(id))
            .await
            .expect("the cancel is prompt")
            .expect("operation known");
        assert_eq!(info.status, OperationStatus::Cancelled, "{ext}");
        assert!(!out.exists(), "{ext}: no archive is left behind");
        assert_eq!(
            std::fs::read_dir(&scratch).unwrap().count(),
            0,
            "{ext}: no temporary file is left behind"
        );
    }
}
