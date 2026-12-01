//! Executors for each [`Operation`] kind.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::limit::chunk_for;
use super::{
    ArchiveFormat, ConflictPolicy, Control, FailedItem, Inner, ItemPair, Operation,
    OperationStatus, Progress, TransferOptions, LIMIT_GLOBAL,
};
use crate::compare::{self, Side};
use crate::error::{Error, Result};
use crate::rename::RenameItem;
use crate::sync::{SnapPair, SyncAction, SyncDone, SyncStep};
use crate::vfs::{part_path, rename_over};
use crate::vfs::{Entry, EntryKind, FileSystem, LocalFs, Location, Writer};

const CHUNK: usize = 256 * 1024;
/// Minimum time between progress broadcasts, so a fast copy of many small
/// files does not flood the UI.
const EMIT_INTERVAL: Duration = Duration::from_millis(100);

type Fs = Arc<dyn FileSystem>;

/// One step of a copy/move plan.
struct Item {
    src_fs: Fs,
    src: String,
    dst: String,
    dir: bool,
    size: u64,
    modified_ms: Option<i64>,
    /// Unix permission bits of the source, when its backend reports them.
    mode: Option<u32>,
}

struct Job {
    inner: Arc<Inner>,
    id: Uuid,
    cancel: CancellationToken,
    // Locks rather than plain fields, so that several files can be copied at
    // once. Never held across an await.
    progress: Mutex<Progress>,
    last_emit: Mutex<Instant>,
    ctl: Arc<Control>,
    options: TransferOptions,
    /// A restored operation carrying on from an earlier run of the app.
    resumed: bool,
    /// The queue slot, given up while paused. An async lock, so that only one
    /// of several copying workers gives it up and takes it back.
    permit: tokio::sync::Mutex<Option<OwnedSemaphorePermit>>,
}

/// What the queue hands a job besides the operation.
pub(super) struct JobParts {
    pub ctl: Arc<Control>,
    pub resumed: bool,
    pub permit: OwnedSemaphorePermit,
}

pub(super) async fn run(
    inner: Arc<Inner>,
    id: Uuid,
    cancel: CancellationToken,
    op: Operation,
    parts: JobParts,
) -> Result<()> {
    let options = inner
        .slots
        .lock()
        .unwrap()
        .get(&id)
        .map(|s| s.info.options.clone())
        .unwrap_or_default();
    let mut job = Job {
        inner,
        id,
        cancel,
        progress: Mutex::new(Progress::default()),
        last_emit: Mutex::new(Instant::now()),
        ctl: parts.ctl,
        options,
        resumed: parts.resumed,
        permit: tokio::sync::Mutex::new(Some(parts.permit)),
    };
    let result = match op {
        Operation::Copy {
            sources,
            destination,
            conflict,
        } => job.transfer(sources, destination, conflict, false).await,
        Operation::Move {
            sources,
            destination,
            conflict,
        } => job.transfer(sources, destination, conflict, true).await,
        Operation::Trash { targets } => job.trash(targets).await,
        Operation::Delete { targets } => job.delete(targets).await,
        Operation::Compress {
            sources,
            destination,
            format,
        } => job.compress(sources, destination, format).await,
        Operation::SetMode { location, mode } => job.set_mode(location, mode).await,
        Operation::CreateDir { location } => job.create_dir(location).await,
        Operation::Rename { location, new_name } => job.rename(location, new_name).await,
        Operation::BatchRename { items } => job.batch_rename(items).await,
        Operation::Sync { left, right, steps } => job.sync(left, right, steps).await,
        Operation::CopyItems {
            items,
            is_move,
            conflict,
        } => job.transfer_items(items, conflict, is_move).await,
    };
    job.emit(true);
    result
}

impl Job {
    fn fs(&self, id: &str) -> Result<Fs> {
        self.inner.registry.get(id)
    }

    fn check(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    fn paused(&self) -> bool {
        self.ctl.paused() || self.inner.queue_paused()
    }

    /// Check for cancellation, and while the operation or the queue is
    /// paused, give up the slot and wait.
    async fn gate(&self) -> Result<()> {
        self.check()?;
        if !self.paused() {
            return Ok(());
        }
        let mut permit = self.permit.lock().await;
        if !self.paused() {
            return self.check();
        }
        self.emit(true);
        self.inner
            .update(self.id, |i| i.status = OperationStatus::Paused);
        permit.take();
        let mut op_rx = self.ctl.pause.subscribe();
        let mut q_rx = self.inner.queue_pause.subscribe();
        loop {
            if !*op_rx.borrow_and_update() && !*q_rx.borrow_and_update() {
                break;
            }
            tokio::select! {
                _ = op_rx.changed() => {}
                _ = q_rx.changed() => {}
                _ = self.cancel.cancelled() => return Err(Error::Cancelled),
            }
        }
        self.inner
            .update(self.id, |i| i.status = OperationStatus::Queued);
        let p = tokio::select! {
            p = self.inner.permits.clone().acquire_owned() => p.expect("semaphore never closed"),
            _ = self.cancel.cancelled() => return Err(Error::Cancelled),
        };
        *permit = Some(p);
        self.inner
            .update(self.id, |i| i.status = OperationStatus::Running);
        Ok(())
    }

    /// Bytes per second this operation may send now, 0 for no limit.
    fn rate(&self) -> u64 {
        match self.ctl.limit.load(Ordering::SeqCst) {
            LIMIT_GLOBAL => self.inner.limiter.rate(),
            n => n,
        }
    }

    /// Wait as long as the bandwidth limit asks before sending `n` bytes.
    async fn throttle(&self, n: u64, stop: &CancellationToken) -> Result<()> {
        let wait = match self.ctl.limit.load(Ordering::SeqCst) {
            LIMIT_GLOBAL => self.inner.limiter.reserve(n),
            0 => Duration::ZERO,
            _ => self.ctl.bucket.reserve(n),
        };
        if wait.is_zero() {
            return Ok(());
        }
        tokio::select! {
            _ = tokio::time::sleep(wait) => Ok(()),
            _ = stop.cancelled() => Err(Error::Cancelled),
        }
    }

    /// Note an item that failed and was skipped ("don't stop on errors").
    fn fail(&self, source: Location, target: Location, e: &Error) {
        self.inner.add_failure(
            self.id,
            FailedItem {
                source,
                target,
                error: e.into(),
            },
        );
    }

    fn prog(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap()
    }

    fn emit(&self, force: bool) {
        {
            let mut last = self.last_emit.lock().unwrap();
            if !force && last.elapsed() < EMIT_INTERVAL {
                return;
            }
            *last = Instant::now();
        }
        let p = self.prog().clone();
        self.inner.update(self.id, |i| i.progress = p);
    }

    fn set_current(&self, path: &str) {
        self.prog().current = Some(path.to_string());
        self.emit(false);
    }

    // ---- copy / move -------------------------------------------------------

    async fn transfer(
        &mut self,
        sources: Vec<Location>,
        dest: Location,
        conflict: ConflictPolicy,
        is_move: bool,
    ) -> Result<()> {
        let dst_fs = self.fs(&dest.fs)?;
        if !dst_fs.stat(&dest.path).await?.is_dir() {
            return Err(Error::Invalid(format!(
                "destination is not a folder: {}",
                dest.path
            )));
        }
        let mut pairs = Vec::new();
        for src in sources {
            self.check()?;
            let target = self.fs(&src.fs).and_then(|src_fs| {
                let name = src_fs
                    .file_name(&src.path)
                    .ok_or_else(|| Error::Invalid(format!("cannot copy {}", src.path)))?;
                check_name(&dst_fs, &name)?;
                Ok(dst_fs.join(&dest.path, &name))
            });
            match target {
                Ok(t) => pairs.push(ItemPair {
                    source: src,
                    target: Location::new(dest.fs.clone(), t),
                }),
                Err(e) if self.options.keep_going => self.fail(src, dest.clone(), &e),
                Err(e) => return Err(e),
            }
        }
        self.transfer_pairs(&dst_fs, pairs, conflict, is_move, false)
            .await
    }

    /// Copy or move each item to its own target (retrying failed items).
    async fn transfer_items(
        &mut self,
        items: Vec<ItemPair>,
        conflict: ConflictPolicy,
        is_move: bool,
    ) -> Result<()> {
        let Some(first) = items.first() else {
            return Ok(());
        };
        if items.iter().any(|i| i.target.fs != first.target.fs) {
            return Err(Error::Invalid(
                "all targets must be on one file system".into(),
            ));
        }
        let dst_fs = self.fs(&first.target.fs)?;
        self.transfer_pairs(&dst_fs, items, conflict, is_move, true)
            .await
    }

    async fn transfer_pairs(
        &mut self,
        dst_fs: &Fs,
        pairs: Vec<ItemPair>,
        conflict: ConflictPolicy,
        is_move: bool,
        make_parents: bool,
    ) -> Result<()> {
        let mut plan = Vec::new();
        // Source roots of a cross-device move, removed once their contents are copied.
        let mut move_roots: Vec<(Fs, String)> = Vec::new();

        for pair in &pairs {
            self.check()?;
            let planned = self
                .plan_source(
                    dst_fs,
                    pair,
                    (conflict, is_move, make_parents),
                    &mut plan,
                    &mut move_roots,
                )
                .await;
            match planned {
                Ok(()) => {}
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(e) if self.options.keep_going => {
                    self.fail(pair.source.clone(), pair.target.clone(), &e)
                }
                Err(e) => return Err(e),
            }
        }

        for item in &plan {
            if !item.dir {
                self.prog().files_total += 1;
                self.prog().bytes_total += item.size;
            }
        }
        self.emit(true);

        self.copy_all(&plan, dst_fs, conflict, is_move).await?;

        // Remove now-empty source folders of a move, deepest first. Folders
        // that still hold skipped files stay where they are.
        if is_move {
            for item in plan.iter().rev().filter(|i| i.dir) {
                let _ = item.src_fs.remove_dir(&item.src).await;
            }
            for (fs, root) in move_roots {
                if !fs.exists(&root).await.unwrap_or(true) {
                    continue;
                }
                if !fs.stat(&root).await?.is_dir() {
                    continue;
                }
                let _ = fs.remove_dir(&root).await;
            }
        }
        Ok(())
    }

    /// Check one source of a copy or move and add what it takes to `plan`,
    /// or move it at once when a rename does.
    async fn plan_source(
        &mut self,
        dst_fs: &Fs,
        pair: &ItemPair,
        (conflict, is_move, make_parents): (ConflictPolicy, bool, bool),
        plan: &mut Vec<Item>,
        move_roots: &mut Vec<(Fs, String)>,
    ) -> Result<()> {
        let src = &pair.source;
        let target = pair.target.path.clone();
        let src_fs = self.fs(&src.fs)?;
        let entry = match src_fs.stat(&src.path).await {
            Ok(e) => e,
            // Moved already, before the app was closed.
            Err(Error::NotFound(_)) if self.resumed && is_move => return Ok(()),
            Err(e) => return Err(e),
        };
        let same_fs = src.fs == pair.target.fs;

        if same_fs && target == src.path {
            if is_move {
                return Ok(()); // moving an item into the folder it is already in
            }
            return Err(Error::Invalid(format!(
                "source and destination are the same: {}",
                src.path
            )));
        }
        if same_fs && entry.is_dir() && dst_fs.is_within(&target, &src.path) {
            return Err(Error::Invalid(format!(
                "cannot put a folder inside itself: {}",
                src.path
            )));
        }
        if make_parents {
            if let Some(parent) = dst_fs.parent(&target) {
                make_dirs(dst_fs, &parent).await?;
            }
        }

        if is_move && same_fs {
            let exists = dst_fs.exists(&target).await?;
            if exists && conflict == ConflictPolicy::Fail {
                return Err(Error::AlreadyExists(target));
            }
            if exists && conflict == ConflictPolicy::Skip {
                self.prog().skipped += 1;
                return Ok(());
            }
            // Fast path: a rename. Falls back to copy + delete when it
            // fails (e.g. across volumes) or the target must be merged.
            if !exists && src_fs.rename(&src.path, &target).await.is_ok() {
                self.prog().files_total += 1;
                self.prog().files_done += 1;
                self.set_current(&src.path);
                return Ok(());
            }
        }

        self.plan(&src_fs, dst_fs, entry, target, plan).await?;
        if is_move {
            move_roots.push((src_fs, src.path.clone()));
        }
        Ok(())
    }

    /// Walk `entry` and append the folders (before their contents) and files
    /// to copy into `out`.
    async fn plan(
        &mut self,
        src_fs: &Fs,
        dst_fs: &Fs,
        root: Entry,
        root_dst: String,
        out: &mut Vec<Item>,
    ) -> Result<()> {
        let mut stack = vec![(root, root_dst)];
        while let Some((entry, dst)) = stack.pop() {
            self.check()?;
            match entry.kind {
                // Symlinked folders are not followed, to avoid cycles.
                EntryKind::Dir if !entry.symlink => {
                    let children = match src_fs.list(&entry.path).await {
                        Ok(c) => c,
                        Err(e) if self.options.keep_going && !matches!(e, Error::Cancelled) => {
                            self.fail(
                                Location::new(src_fs.id(), &entry.path),
                                Location::new(dst_fs.id(), &dst),
                                &e,
                            );
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    out.push(Item {
                        src_fs: src_fs.clone(),
                        src: entry.path,
                        dst: dst.clone(),
                        dir: true,
                        size: 0,
                        modified_ms: entry.modified_ms,
                        mode: entry.mode,
                    });
                    for child in children.into_iter().rev() {
                        let child_dst = dst_fs.join(&dst, &child.name);
                        if let Err(e) = check_name(dst_fs, &child.name) {
                            if !self.options.keep_going {
                                return Err(e);
                            }
                            self.fail(
                                Location::new(src_fs.id(), &child.path),
                                Location::new(dst_fs.id(), &child_dst),
                                &e,
                            );
                            continue;
                        }
                        stack.push((child, child_dst));
                    }
                }
                EntryKind::File => out.push(Item {
                    src_fs: src_fs.clone(),
                    src: entry.path,
                    dst,
                    dir: false,
                    size: entry.size,
                    modified_ms: entry.modified_ms,
                    mode: entry.mode,
                }),
                _ => self.prog().skipped += 1,
            }
        }
        Ok(())
    }

    /// Create the folders of `plan`, then copy its files, several at a time
    /// when either side is remote storage. A move removes each source file
    /// once its copy is complete.
    async fn copy_all(
        &self,
        plan: &[Item],
        dst_fs: &Fs,
        conflict: ConflictPolicy,
        is_move: bool,
    ) -> Result<()> {
        // Folders that could not be created, with all they hold ("don't
        // stop on errors" only).
        let mut broken: Vec<&str> = Vec::new();
        let in_broken = |broken: &[&str], p: &str| broken.iter().any(|b| dst_fs.is_within(p, b));
        for item in plan.iter().filter(|i| i.dir) {
            self.gate().await?;
            if in_broken(&broken, &item.dst) {
                continue;
            }
            self.set_current(&item.src);
            if let Err(e) = make_dir(dst_fs, &item.dst).await {
                if !self.options.keep_going || matches!(e, Error::Cancelled) {
                    return Err(e);
                }
                self.fail(
                    Location::new(item.src_fs.id(), &item.src),
                    Location::new(dst_fs.id(), &item.dst),
                    &e,
                );
                broken.push(&item.dst);
            }
        }
        let files: Vec<&Item> = plan
            .iter()
            .filter(|i| !i.dir)
            .filter(|i| {
                let keep = !in_broken(&broken, &i.dst);
                if !keep {
                    let mut p = self.prog();
                    p.files_total -= 1;
                    p.bytes_total -= i.size;
                }
                keep
            })
            .collect();
        let workers = files
            .iter()
            .map(|i| i.src_fs.parallel_transfers())
            .max()
            .unwrap_or(1)
            .max(dst_fs.parallel_transfers())
            .max(1);
        // Two files whose names differ only in case land on the same file on
        // most Mac and Windows disks; copy those one at a time, so that the
        // conflict rule decides between them.
        let mut seen = std::collections::HashSet::new();
        let workers = if files.iter().all(|i| seen.insert(i.dst.to_lowercase())) {
            workers
        } else {
            1
        };
        // Stops the other copies when one fails.
        let stop = self.cancel.child_token();
        let queue = Mutex::new(files.into_iter());
        let mut tasks = Vec::with_capacity(workers);
        for _ in 0..workers {
            tasks.push(self.copy_worker(&queue, dst_fs, conflict, is_move, &stop));
        }
        let results: Vec<Result<()>> = futures_util::future::join_all(tasks).await;
        self.check()?;
        // Report the failure that stopped the others, not their "cancelled".
        let mut errors = results.into_iter().filter_map(|r| r.err());
        let first = errors.next();
        match errors.find(|e| !matches!(e, Error::Cancelled)).or(first) {
            Some(Error::Cancelled) | None => Ok(()),
            Some(e) => Err(e),
        }
    }

    /// Copy files from `queue` until it is empty or a copy fails.
    async fn copy_worker(
        &self,
        queue: &Mutex<std::vec::IntoIter<&Item>>,
        dst_fs: &Fs,
        conflict: ConflictPolicy,
        is_move: bool,
        stop: &CancellationToken,
    ) -> Result<()> {
        loop {
            if let Err(e) = self.gate().await {
                stop.cancel();
                return Err(e);
            }
            let Some(item) = queue.lock().unwrap().next() else {
                return Ok(());
            };
            let result = async {
                if self.copy_file(item, dst_fs, conflict, stop).await? && is_move {
                    item.src_fs.remove_file(&item.src).await?;
                }
                Ok(())
            }
            .await;
            match result {
                Ok(()) => {}
                Err(e) if self.options.keep_going && !matches!(e, Error::Cancelled) => self.fail(
                    Location::new(item.src_fs.id(), &item.src),
                    Location::new(dst_fs.id(), &item.dst),
                    &e,
                ),
                Err(e) => {
                    stop.cancel();
                    return Err(e);
                }
            }
        }
    }

    /// Copy one file. It is written under a temporary name and renamed into
    /// place once complete, so the target never holds half a file. A copy to
    /// or from remote storage that fails midway is retried a few times,
    /// carrying on from where it stopped when the target allows it.
    ///
    /// Returns true if the file was copied, false if it was skipped.
    async fn copy_file(
        &self,
        item: &Item,
        dst_fs: &Fs,
        conflict: ConflictPolicy,
        stop: &CancellationToken,
    ) -> Result<bool> {
        if stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.set_current(&item.src);
        let existing = match dst_fs.stat(&item.dst).await {
            Ok(e) => Some(e),
            Err(Error::NotFound(_)) => None,
            Err(e) => return Err(e),
        };
        // Carrying on after a restart: a file that was copied before the
        // app closed is done.
        if self.resumed && existing.as_ref().is_some_and(|e| same_file(item, e)) {
            let mut p = self.prog();
            p.files_done += 1;
            p.bytes_done += item.size;
            return Ok(true);
        }
        if existing.is_some() {
            match conflict {
                ConflictPolicy::Fail => return Err(Error::AlreadyExists(item.dst.clone())),
                ConflictPolicy::Skip => {
                    let mut p = self.prog();
                    p.skipped += 1;
                    p.bytes_done += item.size;
                    return Ok(false);
                }
                ConflictPolicy::Overwrite => {}
            }
        }
        let atomic = dst_fs.atomic_writes();
        // A temporary file left by an earlier run, to carry on with.
        let saved = if self.resumed && !atomic {
            self.inner.store.part(self.id, &item.dst)
        } else {
            None
        };
        let part = if atomic {
            item.dst.clone()
        } else {
            saved
                .clone()
                .unwrap_or_else(|| part_path(dst_fs.as_ref(), &item.dst))
        };
        if !atomic {
            self.inner.store.set_part(self.id, &item.dst, Some(&part));
        }
        let retry = item.src_fs.id() != LocalFs::ID || dst_fs.id() != LocalFs::ID;
        let mut offset = 0; // bytes of this file already in place
        let mut attempt = 0;
        let mut created = false; // whether `part` is ours to remove
        if saved.is_some() && dst_fs.exists(&part).await.unwrap_or(false) {
            created = true;
            offset = resume_offset(dst_fs, &part, item.size).await;
            self.prog().bytes_done += offset;
        }
        let result = loop {
            let mut sent = offset;
            let tried = self
                .copy_attempt(item, dst_fs, &part, offset, (&mut sent, &mut created), stop)
                .await;
            let e = match tried {
                Ok(()) => break Ok(()),
                Err(e) => e,
            };
            // Take back the progress of bytes that will be sent again.
            let moved = sent > offset;
            let resume = if retry && attempt < RETRY_DELAYS.len() && is_transient(&e, moved) {
                let delay = RETRY_DELAYS[attempt];
                attempt += 1;
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = stop.cancelled() => {}
                }
                if stop.is_cancelled() {
                    None
                } else {
                    Some(resume_offset(dst_fs, &part, item.size).await)
                }
            } else {
                None
            };
            self.prog().bytes_done -= sent - resume.unwrap_or(sent).min(sent);
            match resume {
                Some(next) => offset = next,
                None => {
                    break Err(if stop.is_cancelled() {
                        Error::Cancelled
                    } else {
                        e
                    })
                }
            }
        };
        let mut checked_bad = false;
        let result = match result {
            Ok(()) if self.options.verify => {
                let r = self.verify(item, dst_fs, &part, stop).await;
                checked_bad = r.is_err();
                r
            }
            other => other,
        };
        if let Err(e) = result {
            // Don't leave a partial file. An upload that only appears once
            // complete has left nothing, and the file at `part` is the
            // original there, unless it is a copy that failed its check.
            if created && (!atomic || checked_bad) {
                let _ = dst_fs.remove_file(&part).await;
            }
            self.inner.store.set_part(self.id, &item.dst, None);
            return Err(e);
        }
        // A file that replaces another gets the old one's permissions, as
        // writing into it would have kept them. A new file gets the
        // source's permission bits where the target keeps modes.
        let mode = match &existing {
            Some(e) => e.mode.filter(|_| part != item.dst).map(|m| m & 0o7777),
            None => item
                .mode
                .filter(|_| dst_fs.copies_modes())
                .map(|m| m & 0o777),
        };
        if let Some(mode) = mode {
            let _ = dst_fs.set_mode(&part, mode).await;
        }
        if part != item.dst {
            // Only a file is moved aside; a folder in the way is never
            // replaced by a rename.
            let renamed = match existing {
                Some(e) if !e.is_dir() => rename_over(dst_fs.as_ref(), &part, &item.dst).await,
                _ => dst_fs.rename(&part, &item.dst).await,
            };
            if renamed.is_err() {
                let _ = dst_fs.remove_file(&part).await;
            }
            self.inner.store.set_part(self.id, &item.dst, None);
            renamed?;
        }
        if let Some(ms) = item.modified_ms {
            let _ = dst_fs.set_modified(&item.dst, ms).await;
        }
        self.prog().files_done += 1;
        self.emit(false);
        Ok(true)
    }

    /// Copy `item` into `part` from `offset` on, adding each byte written to
    /// `sent` and to the progress, and setting `created` once `part` may exist.
    async fn copy_attempt(
        &self,
        item: &Item,
        dst_fs: &Fs,
        part: &str,
        offset: u64,
        (sent, created): (&mut u64, &mut bool),
        stop: &CancellationToken,
    ) -> Result<()> {
        let (mut reader, mut writer) = if offset > 0 {
            (
                item.src_fs.open_read_at(&item.src, offset).await?,
                dst_fs.open_write_at(part, offset).await?,
            )
        } else {
            let reader = item.src_fs.open_read(&item.src).await?;
            let writer = dst_fs.open_write(part).await;
            // Even a failed open may have created the file.
            *created = true;
            (reader, writer?)
        };
        let mut buf = vec![0u8; CHUNK];
        loop {
            if stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
            self.gate().await?;
            let len = chunk_for(self.rate(), CHUNK);
            let n = reader
                .read(&mut buf[..len])
                .await
                .map_err(|e| Error::io(&item.src, e))?;
            if n == 0 {
                break;
            }
            self.throttle(n as u64, stop).await?;
            writer
                .write_all(&buf[..n])
                .await
                .map_err(|e| Error::io(part, e))?;
            *sent += n as u64;
            self.prog().bytes_done += n as u64;
            self.emit(false);
        }
        writer.flush().await.map_err(|e| Error::io(part, e))?;
        writer.shutdown().await.map_err(|e| Error::io(part, e))
    }

    /// Check the copy at `written` against its source: by checksum where
    /// both sides can be read back cheaply, else by size.
    async fn verify(
        &self,
        item: &Item,
        dst_fs: &Fs,
        written: &str,
        stop: &CancellationToken,
    ) -> Result<()> {
        let same = if item.src_fs.checksum_reads() && dst_fs.checksum_reads() {
            let a = hash_file(&item.src_fs, &item.src, stop).await?;
            let b = hash_file(dst_fs, written, stop).await?;
            a == b
        } else {
            dst_fs.stat(written).await?.size == item.size
        };
        if same {
            Ok(())
        } else {
            Err(Error::Io {
                path: item.dst.clone(),
                source: std::io::Error::other("the copy does not match the original"),
            })
        }
    }

    // ---- trash -------------------------------------------------------------

    async fn trash(&mut self, targets: Vec<Location>) -> Result<()> {
        self.prog().files_total = targets.len() as u64;
        self.emit(true);
        for t in &targets {
            self.gate().await?;
            self.set_current(&t.path);
            self.fs(&t.fs)?.trash(&t.path).await?;
            self.prog().files_done += 1;
        }
        Ok(())
    }

    // ---- delete ------------------------------------------------------------

    /// Delete every target. An item that cannot be removed does not stop
    /// the others; the folders holding it are left, and every failure is
    /// reported at the end.
    async fn delete(&mut self, targets: Vec<Location>) -> Result<()> {
        let mut failed: Vec<Error> = Vec::new();
        // (fs, path, is_real_dir, index of the folder it was listed from) in
        // pre-order; deleted in reverse so that folder contents go before
        // the folder itself.
        let mut items: Vec<(Fs, String, bool, Option<usize>)> = Vec::new();
        // Folders that still hold something that could not be removed, so
        // they stay too. Marked through the parent index, so each check is
        // one lookup however many removals fail.
        let mut held: Vec<bool> = Vec::new();
        for t in &targets {
            let fs = self.fs(&t.fs)?;
            let root = match fs.stat(&t.path).await {
                Ok(root) => root,
                Err(e) => {
                    failed.push(e);
                    continue;
                }
            };
            let mut stack = vec![(root, None)];
            while let Some((e, parent)) = stack.pop() {
                self.check()?;
                let index = items.len();
                let real_dir = e.is_dir() && !e.symlink;
                let mut unlisted = false;
                if real_dir {
                    match fs.list(&e.path).await {
                        Ok(children) => {
                            stack.extend(children.into_iter().map(|c| (c, Some(index))))
                        }
                        Err(err) => {
                            failed.push(err);
                            unlisted = true;
                        }
                    }
                }
                items.push((fs.clone(), e.path, real_dir, parent));
                held.push(unlisted);
            }
        }
        self.prog().files_total = items.len() as u64;
        self.emit(true);
        for (index, (fs, path, dir, parent)) in items.into_iter().enumerate().rev() {
            self.gate().await?;
            let keep = if dir && held[index] {
                true
            } else {
                self.set_current(&path);
                let removed = if dir {
                    fs.remove_dir(&path).await
                } else {
                    fs.remove_file(&path).await
                };
                match removed {
                    Ok(()) => {
                        self.prog().files_done += 1;
                        false
                    }
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    Err(e) => {
                        failed.push(e);
                        true
                    }
                }
            };
            if let (true, Some(p)) = (keep, parent) {
                held[p] = true;
            }
        }
        Error::combine(failed).map_or(Ok(()), Err)
    }

    // ---- compress -----------------------------------------------------------

    async fn compress(
        &mut self,
        sources: Vec<Location>,
        dest: Location,
        format: ArchiveFormat,
    ) -> Result<()> {
        let dst_fs = self.fs(&dest.fs)?;
        if dst_fs.exists(&dest.path).await? {
            return Err(Error::AlreadyExists(dest.path.clone()));
        }

        // (source fs, source entry, path inside the archive)
        let mut items: Vec<(Fs, Entry, String)> = Vec::new();
        for src in &sources {
            let fs = self.fs(&src.fs)?;
            let root = fs.stat(&src.path).await?;
            let mut stack = vec![(root.clone(), root.name.clone())];
            while let Some((e, name)) = stack.pop() {
                self.check()?;
                match e.kind {
                    EntryKind::Dir if !e.symlink => {
                        for c in fs.list(&e.path).await?.into_iter().rev() {
                            let child = format!("{name}/{}", c.name);
                            stack.push((c, child));
                        }
                        items.push((fs.clone(), e, format!("{name}/")));
                    }
                    EntryKind::File => items.push((fs.clone(), e, name)),
                    _ => self.prog().skipped += 1,
                }
            }
        }
        for (_, e, _) in &items {
            if e.kind == EntryKind::File {
                self.prog().files_total += 1;
                self.prog().bytes_total += e.size;
            }
        }
        self.emit(true);

        // The archive is written under a temporary name and only takes its
        // name once complete, so a cut-off write never looks like an archive.
        let part = if dst_fs.atomic_writes() {
            dest.path.clone()
        } else {
            part_path(dst_fs.as_ref(), &dest.path)
        };
        let result: Result<()> = async {
            match format {
                ArchiveFormat::Zip => {
                    let writer = dst_fs.open_write(&part).await?;
                    self.write_zip(writer, &items, &dest.path).await?;
                }
                _ => {
                    self.write_archive(dst_fs.as_ref(), &part, format, items, &dest.path)
                        .await?
                }
            }
            if part != dest.path {
                dst_fs.rename(&part, &dest.path).await?;
            }
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = dst_fs.remove_file(&part).await; // don't leave a broken archive
        }
        result
    }

    /// Writes the ZIP archive for `compress`, streaming into `writer`.
    async fn write_zip(
        &self,
        writer: Writer,
        items: &[(Fs, Entry, String)],
        dest: &str,
    ) -> Result<()> {
        use async_zip::base::write::ZipFileWriter;
        use async_zip::{Compression, ZipEntryBuilder};
        use futures_lite::io::AsyncWriteExt as _;

        let zip_err = |e: async_zip::error::ZipError| Error::Io {
            path: dest.to_string(),
            source: std::io::Error::other(e),
        };
        let mut zip = ZipFileWriter::with_tokio(writer);
        for (fs, e, name) in items {
            self.check()?;
            self.set_current(&e.path);
            let mut builder = ZipEntryBuilder::new(
                name.clone().into(),
                if e.is_dir() {
                    Compression::Stored
                } else {
                    Compression::Deflate
                },
            );
            if let Some(ms) = e.modified_ms {
                builder = builder.last_modification_date(zip_date(ms));
            }
            if let Some(mode) = e.mode {
                builder = builder.unix_permissions(mode as u16);
            }
            if e.is_dir() {
                zip.write_entry_whole(builder, &[]).await.map_err(zip_err)?;
                continue;
            }
            let mut reader = fs.open_read(&e.path).await?;
            let mut entry = zip.write_entry_stream(builder).await.map_err(zip_err)?;
            let mut buf = vec![0u8; CHUNK];
            loop {
                self.check()?;
                let n = reader
                    .read(&mut buf)
                    .await
                    .map_err(|err| Error::io(&e.path, err))?;
                if n == 0 {
                    break;
                }
                entry
                    .write_all(&buf[..n])
                    .await
                    .map_err(|err| Error::io(dest, err))?;
                self.prog().bytes_done += n as u64;
                self.emit(false);
            }
            entry.close().await.map_err(zip_err)?;
            self.prog().files_done += 1;
        }
        let mut inner = zip.close().await.map_err(zip_err)?.into_inner();
        inner.shutdown().await.map_err(|err| Error::io(dest, err))?;
        Ok(())
    }

    /// Writes a tar.gz or 7z archive for `compress`. The encoders read and
    /// write synchronously, so they run on a blocking thread, which reads the
    /// sources through the runtime and writes a private local temporary file.
    /// Only once that is complete is `part` opened on the destination, and the
    /// temporary file is copied into it.
    async fn write_archive(
        &self,
        dst_fs: &dyn FileSystem,
        part: &str,
        format: ArchiveFormat,
        items: Vec<(Fs, Entry, String)>,
        dest: &str,
    ) -> Result<()> {
        let tmp = std::env::temp_dir().join(format!("dualpal-{}.archive", Uuid::new_v4()));
        let file = create_private(&tmp).map_err(|err| Error::io(dest, err))?;
        let bytes = Arc::new(AtomicU64::new(0));
        let files = Arc::new(AtomicU64::new(0));
        let job = EncodeJob {
            items,
            format,
            dest: dest.to_string(),
            handle: tokio::runtime::Handle::current(),
            cancel: self.cancel.clone(),
            bytes: bytes.clone(),
            files: files.clone(),
        };
        let mut task = tokio::task::spawn_blocking(move || encode(job, file));
        let encoded = loop {
            tokio::select! {
                joined = &mut task => break joined,
                _ = tokio::time::sleep(EMIT_INTERVAL) => {
                    self.prog().bytes_done = bytes.load(Ordering::Relaxed);
                    self.prog().files_done = files.load(Ordering::Relaxed);
                    self.emit(false);
                }
            }
        };
        let result: Result<()> = async {
            encoded.map_err(|e| Error::Io {
                path: dest.to_string(),
                source: std::io::Error::other(e),
            })??;
            self.prog().files_done = files.load(Ordering::Relaxed);
            let mut local = tokio::fs::File::open(&tmp)
                .await
                .map_err(|err| Error::io(dest, err))?;
            let len = local
                .metadata()
                .await
                .map_err(|err| Error::io(dest, err))?
                .len();
            // The copy reports the temporary file's bytes against the total
            // of the sources, so the bar moves and reaches 100% only once
            // the archive is in place.
            let total = self.prog().bytes_total;
            self.prog().bytes_done = 0;
            let mut writer = dst_fs.open_write(part).await?;
            let mut buf = vec![0u8; CHUNK];
            let mut copied = 0u64;
            loop {
                self.check()?;
                let n = local
                    .read(&mut buf)
                    .await
                    .map_err(|err| Error::io(dest, err))?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..n])
                    .await
                    .map_err(|err| Error::io(dest, err))?;
                copied += n as u64;
                if len > 0 {
                    self.prog().bytes_done = (total as u128 * copied as u128 / len as u128) as u64;
                }
                self.emit(false);
            }
            writer
                .shutdown()
                .await
                .map_err(|err| Error::io(dest, err))?;
            self.prog().bytes_done = total;
            self.emit(true);
            Ok(())
        }
        .await;
        let _ = std::fs::remove_file(&tmp);
        result
    }

    async fn set_mode(&mut self, loc: Location, mode: u32) -> Result<()> {
        self.prog().files_total = 1;
        self.set_current(&loc.path);
        self.fs(&loc.fs)?.set_mode(&loc.path, mode).await?;
        self.prog().files_done = 1;
        Ok(())
    }

    // ---- single-item operations ---------------------------------------------

    async fn create_dir(&mut self, loc: Location) -> Result<()> {
        let fs = self.fs(&loc.fs)?;
        self.prog().files_total = 1;
        self.set_current(&loc.path);
        fs.create_dir(&loc.path).await?;
        self.prog().files_done = 1;
        Ok(())
    }

    async fn rename(&mut self, loc: Location, new_name: String) -> Result<()> {
        if crate::rename::name_problem(&new_name).is_some() {
            return Err(Error::Invalid(format!("invalid name: {new_name:?}")));
        }
        let fs = self.fs(&loc.fs)?;
        check_name(&fs, &new_name)?;
        let parent = fs
            .parent(&loc.path)
            .ok_or_else(|| Error::Invalid(format!("cannot rename {}", loc.path)))?;
        let target = fs.join(&parent, &new_name);
        // A case-only rename on a case-insensitive disk sees the target as
        // existing (it is the same file), so allow that case through.
        let case_only = target.to_lowercase() == loc.path.to_lowercase();
        if !case_only && fs.exists(&target).await? {
            return Err(Error::AlreadyExists(target));
        }
        self.prog().files_total = 1;
        self.set_current(&loc.path);
        fs.rename(&loc.path, &target).await?;
        self.prog().files_done = 1;
        Ok(())
    }
}

/// Waits before each new try of a copy that failed midway.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
];

/// Written bytes this close to the end of a cut-off file are sent again:
/// SFTP writes are acknowledged out of order, so the last ones in flight
/// may have left gaps.
const RESUME_MARGIN: u64 = 4 * 1024 * 1024;

/// A dropped connection, or a read or write failing partway through a file,
/// which may work if tried again. A file that cannot even be opened, or a
/// missing file or denied permission, will not.
fn is_transient(e: &Error, moved: bool) -> bool {
    match e {
        Error::Connection(_) => true,
        Error::Io { .. } => moved,
        _ => false,
    }
}

/// Where to carry on with a copy into `part` that was cut off: just before
/// its end, or 0 to start over when the target cannot be written midway.
async fn resume_offset(dst_fs: &Fs, part: &str, size: u64) -> u64 {
    match dst_fs.stat(part).await {
        Ok(e) if dst_fs.resumable_writes() && !dst_fs.atomic_writes() && e.size <= size => {
            let keep = e.size.saturating_sub(RESUME_MARGIN);
            keep - keep % CHUNK as u64
        }
        _ => 0,
    }
}

/// True if `existing` is the finished copy of `item`: copies take their
/// source's size and modified time.
fn same_file(item: &Item, existing: &Entry) -> bool {
    existing.kind == EntryKind::File
        && existing.size == item.size
        && item.modified_ms.is_some()
        && existing.modified_ms == item.modified_ms
}

/// SHA-256 of a whole file, read as a stream.
async fn hash_file(fs: &Fs, path: &str, stop: &CancellationToken) -> Result<Vec<u8>> {
    let mut r = fs.open_read(path).await?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        if stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let n = r.read(&mut buf).await.map_err(|e| Error::io(path, e))?;
        if n == 0 {
            return Ok(h.finalize().to_vec());
        }
        h.update(&buf[..n]);
    }
}

/// Create `path` and any missing folders above it.
async fn make_dirs(fs: &Fs, path: &str) -> Result<()> {
    let mut missing = Vec::new();
    let mut p = path.to_string();
    loop {
        match fs.stat(&p).await {
            Ok(e) if e.is_dir() => break,
            Ok(_) => return Err(Error::AlreadyExists(p)),
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        let parent = fs.parent(&p);
        missing.push(p);
        match parent {
            Some(up) if !missing.contains(&up) => p = up,
            _ => break,
        }
    }
    for dir in missing.iter().rev() {
        make_dir(fs, dir).await?;
    }
    Ok(())
}

async fn make_dir(fs: &Fs, path: &str) -> Result<()> {
    match fs.create_dir(path).await {
        Ok(()) => Ok(()),
        Err(Error::AlreadyExists(_)) if fs.stat(path).await?.is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Names written to this computer must follow its naming rules, checked
/// before any data moves: a server name must not escape the local folder it
/// is copied into (e.g. `..` or, on Windows, `C:\\Users\\…`), and on Windows
/// must not be a device name such as `con`, end with a dot or a space, or
/// hold a character Windows refuses (see [`crate::vfs::names`]).
fn check_name(dst_fs: &Fs, name: &str) -> Result<()> {
    if dst_fs.id() == LocalFs::ID {
        if let Some(why) = crate::vfs::names::local_name_problem(name) {
            return Err(Error::Invalid(format!(
                "can't use \"{name}\" on this computer: {why}"
            )));
        }
    }
    Ok(())
}

/// What a blocking archive encoder needs: the entries, the format and the
/// runtime to read the sources through.
struct EncodeJob {
    items: Vec<(Fs, Entry, String)>,
    format: ArchiveFormat,
    dest: String,
    handle: tokio::runtime::Handle,
    cancel: CancellationToken,
    bytes: Arc<AtomicU64>,
    files: Arc<AtomicU64>,
}

/// Creates a temporary file that only the current user can read. On Unix it
/// is made with mode 0600 and must not exist yet, so a file another user
/// planted in the shared temporary directory is never written to.
fn create_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Runs on a blocking thread: writes the whole archive to `file`.
fn encode(job: EncodeJob, file: std::fs::File) -> Result<()> {
    let result = match job.format {
        ArchiveFormat::TarGz => write_tar_gz(&job, file),
        ArchiveFormat::SevenZ => write_7z(&job, file),
        ArchiveFormat::Zip => unreachable!("ZIP archives are streamed, not encoded here"),
    };
    match result {
        Err(_) if job.cancel.is_cancelled() => Err(Error::Cancelled),
        other => other,
    }
}

impl EncodeJob {
    fn check(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    fn io_err(&self, e: std::io::Error) -> Error {
        Error::io(&self.dest, e)
    }

    /// Opens a source file for reading from the blocking thread.
    fn open(&self, fs: &Fs, e: &Entry) -> Result<SourceReader> {
        let reader = self.handle.block_on(fs.open_read(&e.path))?;
        Ok(SourceReader {
            reader,
            handle: self.handle.clone(),
            cancel: self.cancel.clone(),
            bytes: self.bytes.clone(),
        })
    }
}

/// A synchronous `Read` over an async source file.
struct SourceReader {
    reader: crate::vfs::Reader,
    handle: tokio::runtime::Handle,
    cancel: CancellationToken,
    bytes: Arc<AtomicU64>,
}

impl std::io::Read for SourceReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.handle.block_on(self.reader.read(buf))?;
        self.bytes.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Reads exactly the `size` bytes a file was listed with. The header written
/// for the entry carries that size, so a file that changed since it was
/// listed (more data, or less) must fail the job instead of producing an
/// archive that disagrees with its own headers.
struct ExactSource<'a> {
    inner: &'a mut SourceReader,
    left: u64,
    changed: bool,
}

impl<'a> ExactSource<'a> {
    fn new(inner: &'a mut SourceReader, size: u64) -> Self {
        Self {
            inner,
            left: size,
            changed: false,
        }
    }

    fn changed(&mut self) -> std::io::Error {
        self.changed = true;
        std::io::Error::other("the file changed while it was being archived")
    }

    /// Checks, once the encoder is done with the entry, that the whole listed
    /// size was read and that no data follows it.
    fn check_end(&mut self, path: &str) -> Result<()> {
        if self.left != 0 {
            self.changed = true;
            return Err(Error::Io {
                path: path.to_string(),
                source: std::io::Error::other("the file changed while it was being archived"),
            });
        }
        let mut probe = [0u8; 1];
        let n = std::io::Read::read(self.inner, &mut probe).map_err(|err| Error::io(path, err))?;
        if n != 0 {
            self.changed = true;
            return Err(Error::Io {
                path: path.to_string(),
                source: std::io::Error::other("the file changed while it was being archived"),
            });
        }
        Ok(())
    }
}

impl std::io::Read for ExactSource<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            // Past the listed size: any further data means the file grew.
            let mut probe = [0u8; 1];
            return if std::io::Read::read(self.inner, &mut probe)? == 0 {
                Ok(0)
            } else {
                Err(self.changed())
            };
        }
        let max = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = std::io::Read::read(self.inner, &mut buf[..max])?;
        if n == 0 {
            // The file ended before the listed size: it shrank.
            return Err(self.changed());
        }
        self.left -= n as u64;
        Ok(n)
    }
}

fn write_tar_gz(job: &EncodeJob, file: std::fs::File) -> Result<()> {
    use std::io::Write as _;

    let gz = flate2::write::GzEncoder::new(
        std::io::BufWriter::new(file),
        flate2::Compression::default(),
    );
    let mut tar = tar::Builder::new(gz);
    for (fs, e, name) in &job.items {
        job.check()?;
        let mut header = tar::Header::new_gnu();
        header.set_mode(
            e.mode
                .map_or(if e.is_dir() { 0o755 } else { 0o644 }, |m| m & 0o7777),
        );
        header.set_mtime(e.modified_ms.map_or(0, |ms| (ms / 1000).max(0) as u64));
        if e.is_dir() {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            tar.append_data(&mut header, name.trim_end_matches('/'), std::io::empty())
                .map_err(|err| job.io_err(err))?;
        } else {
            let mut reader = job.open(fs, e)?;
            let mut source = ExactSource::new(&mut reader, e.size);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(e.size);
            tar.append_data(&mut header, name, &mut source)
                .map_err(|err| {
                    if source.changed {
                        Error::Io {
                            path: e.path.clone(),
                            source: err,
                        }
                    } else {
                        job.io_err(err)
                    }
                })?;
            source.check_end(&e.path)?;
            job.files.fetch_add(1, Ordering::Relaxed);
        }
    }
    tar.finish().map_err(|err| job.io_err(err))?;
    let gz = tar.into_inner().map_err(|err| job.io_err(err))?;
    let mut out = gz.finish().map_err(|err| job.io_err(err))?;
    out.flush().map_err(|err| job.io_err(err))?;
    Ok(())
}

fn write_7z(job: &EncodeJob, file: std::fs::File) -> Result<()> {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter};
    use std::time::{Duration, UNIX_EPOCH};

    let sevenz_err = |e: sevenz_rust2::Error| Error::Io {
        path: job.dest.clone(),
        source: std::io::Error::other(e),
    };
    let mut archive = ArchiveWriter::new(std::io::BufWriter::new(file)).map_err(sevenz_err)?;
    for (fs, e, name) in &job.items {
        job.check()?;
        let mut entry = if e.is_dir() {
            ArchiveEntry::new_directory(name.trim_end_matches('/'))
        } else {
            ArchiveEntry::new_file(name)
        };
        if let Some(ms) = e.modified_ms {
            if let Ok(t) =
                sevenz_rust2::NtTime::try_from(UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64))
            {
                entry.last_modified_date = t;
                entry.has_last_modified_date = true;
            }
        }
        if let Some(mode) = e.mode {
            // The Unix mode in the high 16 bits, as 7-Zip and p7zip store it.
            let dir = if e.is_dir() { 0x10 } else { 0 };
            entry.windows_attributes = ((mode & 0xffff) << 16) | 0x8000 | dir;
            entry.has_windows_attributes = true;
        }
        if e.is_dir() {
            archive
                .push_archive_entry::<std::io::Empty>(entry, None)
                .map_err(sevenz_err)?;
            continue;
        }
        let mut reader = job.open(fs, e)?;
        let mut source = ExactSource::new(&mut reader, e.size);
        // Empty files carry no data stream, as 7-Zip writes them. Such a file
        // must still be checked: if it has data now, it grew.
        if e.size == 0 {
            source.check_end(&e.path)?;
            archive
                .push_archive_entry::<std::io::Empty>(entry, None)
                .map_err(sevenz_err)?;
        } else {
            archive
                .push_archive_entry(entry, Some(&mut source))
                .map_err(|err| {
                    if source.changed {
                        Error::Io {
                            path: e.path.clone(),
                            source: std::io::Error::other(
                                "the file changed while it was being archived",
                            ),
                        }
                    } else {
                        sevenz_err(err)
                    }
                })?;
            source.check_end(&e.path)?;
        }
        job.files.fetch_add(1, Ordering::Relaxed);
    }
    let mut out = archive.finish().map_err(|err| job.io_err(err))?;
    std::io::Write::flush(&mut out).map_err(|err| job.io_err(err))?;
    Ok(())
}

/// ZIP timestamp. The format has no time zone and, by convention, stores
/// local time — which is what unzip tools show.
fn zip_date(ms: i64) -> async_zip::ZipDateTime {
    use chrono::{Datelike, TimeZone, Timelike};
    let t = chrono::Local
        .timestamp_millis_opt(ms)
        .earliest()
        .unwrap_or_default()
        .naive_local();
    async_zip::ZipDateTimeBuilder::new()
        .year(t.year().max(1980))
        .month(t.month())
        .day(t.day())
        .hour(t.hour())
        .minute(t.minute())
        .second(t.second())
        .build()
}

// ---- batch rename ---------------------------------------------------------------

impl Job {
    async fn batch_rename(&mut self, items: Vec<RenameItem>) -> Result<()> {
        // (fs, from, to) for every item whose name changes.
        let mut moves: Vec<(Fs, String, String)> = Vec::new();
        for it in items {
            if let Some(p) = crate::rename::name_problem(&it.new_name) {
                return Err(Error::Invalid(format!("{}: {p}", it.new_name)));
            }
            let fs = self.fs(&it.location.fs)?;
            check_name(&fs, &it.new_name)?;
            let parent = fs
                .parent(&it.location.path)
                .ok_or_else(|| Error::Invalid(format!("cannot rename {}", it.location.path)))?;
            let to = fs.join(&parent, &it.new_name);
            if to != it.location.path {
                moves.push((fs, it.location.path, to));
            }
        }
        // Compare without case: most Mac and Windows disks ignore it.
        let key = |fs: &Fs, p: &str| format!("{}\n{}", fs.id(), p.to_lowercase());
        let sources: std::collections::HashSet<String> =
            moves.iter().map(|(fs, from, _)| key(fs, from)).collect();
        let mut targets = std::collections::HashSet::new();
        let mut swaps = false;
        for (fs, _, to) in &moves {
            if !targets.insert(key(fs, to)) {
                return Err(Error::Invalid(format!("two items would be named {to}")));
            }
            if sources.contains(&key(fs, to)) {
                // Takes the name another item is leaving, or only changes case.
                swaps = true;
            } else if fs.exists(to).await? {
                return Err(Error::AlreadyExists(to.clone()));
            }
        }
        self.prog().files_total = moves.len() as u64;
        self.emit(true);
        if !swaps {
            for (fs, from, to) in &moves {
                self.check()?;
                self.set_current(from);
                fs.rename(from, to).await?;
                self.prog().files_done += 1;
            }
            return Ok(());
        }
        // Names are swapped: move everything to a temporary name first.
        let tag = &Uuid::new_v4().simple().to_string()[..8];
        let mut parked: Vec<(Fs, String, String, String)> = Vec::new();
        let mut result = Ok(());
        for (i, (fs, from, to)) in moves.iter().enumerate() {
            let parent = fs.parent(from).unwrap_or_default();
            let tmp = fs.join(&parent, &format!(".dualpal-rename-{tag}-{i}"));
            self.set_current(from);
            if let Err(e) = fs.rename(from, &tmp).await {
                result = Err(e);
                break;
            }
            parked.push((fs.clone(), from.clone(), tmp, to.clone()));
        }
        let mut placed = 0;
        if result.is_ok() {
            for (fs, _, tmp, to) in &parked {
                if let Err(e) = fs.rename(tmp, to).await {
                    result = Err(e);
                    break;
                }
                placed += 1;
                self.prog().files_done += 1;
                self.emit(false);
            }
        }
        if result.is_err() {
            // Put back what has not reached its new name.
            for (fs, from, tmp, _) in parked.iter().skip(placed) {
                let _ = fs.rename(tmp, from).await;
            }
        }
        result
    }
}

// ---- sync -------------------------------------------------------------------------

impl Job {
    fn sync_done(&self, d: SyncDone) {
        self.inner
            .sync_results
            .lock()
            .unwrap()
            .entry(self.id)
            .or_default()
            .push(d);
    }

    async fn sync(&mut self, left: Location, right: Location, steps: Vec<SyncStep>) -> Result<()> {
        let lfs = self.fs(&left.fs)?;
        let rfs = self.fs(&right.fs)?;
        for s in &steps {
            let t = match s.action {
                SyncAction::CopyToRight => s.left,
                SyncAction::CopyToLeft => s.right,
                _ => None,
            };
            match s.action {
                SyncAction::Skip => {}
                SyncAction::DeleteLeft | SyncAction::DeleteRight => self.prog().files_total += 1,
                _ => {
                    let t = t.unwrap_or_default();
                    self.prog().files_total += t.files;
                    self.prog().bytes_total += t.bytes;
                }
            }
        }
        self.emit(true);
        for s in &steps {
            self.check()?;
            let (lp, rp) = (
                compare::resolve(lfs.as_ref(), &left.path, &s.rel),
                compare::resolve(rfs.as_ref(), &right.path, &s.rel),
            );
            match s.action {
                SyncAction::Skip => {}
                SyncAction::CopyToRight => {
                    self.sync_copy(&lfs, &lp, &rfs, &right.path, &s.rel, true)
                        .await?
                }
                SyncAction::CopyToLeft => {
                    self.sync_copy(&rfs, &rp, &lfs, &left.path, &s.rel, false)
                        .await?
                }
                SyncAction::DeleteLeft | SyncAction::DeleteRight => {
                    let (fs, path) = if s.action == SyncAction::DeleteLeft {
                        (&lfs, &lp)
                    } else {
                        (&rfs, &rp)
                    };
                    self.set_current(path);
                    if fs.exists(path).await? {
                        self.remove_tree(fs, path).await?;
                    }
                    self.prog().files_done += 1;
                    self.sync_done(SyncDone::Deleted { rel: s.rel.clone() });
                }
            }
        }
        Ok(())
    }

    /// Delete a file or a whole folder.
    async fn remove_tree(&mut self, fs: &Fs, path: &str) -> Result<()> {
        let root = fs.stat(path).await?;
        let mut items = Vec::new();
        let mut stack = vec![root];
        while let Some(e) = stack.pop() {
            self.check()?;
            let real_dir = e.is_dir() && !e.symlink;
            if real_dir {
                stack.extend(fs.list(&e.path).await?);
            }
            items.push((e.path, real_dir));
        }
        for (p, dir) in items.into_iter().rev() {
            self.check()?;
            if dir {
                fs.remove_dir(&p).await?;
            } else {
                fs.remove_file(&p).await?;
            }
        }
        Ok(())
    }

    /// Copy the item at `rel` (a file or a whole folder) from `src` to the
    /// same place below `dst_root`, replacing what is there.
    async fn sync_copy(
        &mut self,
        src_fs: &Fs,
        src: &str,
        dst_fs: &Fs,
        dst_root: &str,
        rel: &str,
        to_right: bool,
    ) -> Result<()> {
        let entry = src_fs.stat(src).await?;
        // Create missing parent folders.
        let segs: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
        let mut parent = dst_root.to_string();
        for seg in &segs[..segs.len().saturating_sub(1)] {
            check_name(dst_fs, seg)?;
            parent = dst_fs.join(&parent, seg);
            if let Err(e) = dst_fs.create_dir(&parent).await {
                // Some servers report an existing folder as a generic failure.
                if !dst_fs.stat(&parent).await.is_ok_and(|e| e.is_dir()) {
                    return Err(e);
                }
            }
        }
        let name = segs.last().copied().unwrap_or_default();
        check_name(dst_fs, name)?;
        let dst = dst_fs.join(&parent, name);
        // A file where a folder goes (or the other way round) is replaced.
        if let Ok(existing) = dst_fs.stat(&dst).await {
            if existing.is_dir() != entry.is_dir() {
                self.remove_tree(dst_fs, &dst).await?;
            }
        }
        let mut plan = Vec::new();
        self.plan(src_fs, dst_fs, entry, dst.clone(), &mut plan)
            .await?;
        self.copy_all(&plan, dst_fs, ConflictPolicy::Overwrite, false)
            .await?;
        for item in &plan {
            self.check()?;
            // Record both sides as they are now, for the next sync.
            let suffix = item.dst[dst.len()..].replace('\\', "/");
            let item_rel = format!("{rel}{suffix}");
            let (a, b) = (src_fs.stat(&item.src).await?, dst_fs.stat(&item.dst).await?);
            let (a, b) = (side(&a), side(&b));
            let pair = if to_right {
                SnapPair { l: a, r: b }
            } else {
                SnapPair { l: b, r: a }
            };
            self.sync_done(SyncDone::Copied {
                rel: item_rel,
                pair,
            });
        }
        Ok(())
    }
}

fn side(e: &Entry) -> Side {
    Side {
        dir: e.is_dir(),
        size: if e.is_dir() { 0 } else { e.size },
        modified_ms: e.modified_ms,
    }
}
