//! Operation-owned scratch with a hard aggregate quota and bounded transfers.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// Default maximum live temporary content, shared by every stage of an operation.
pub const SCRATCH_LIMIT: u64 = 1024 * 1024 * 1024;
/// Transfer size, independent of object sizes.
pub const CHUNK: usize = 64 * 1024;

mod command;
mod replay_quota;
pub use command::{CommandOutput, command_output};
pub use replay_quota::available_bytes;
use replay_quota::{ReplayQuota, Volume};

/// Scratch accounting for a single operation. Completed destination files are no longer scratch.
#[derive(Debug)]
pub struct Budget {
    directory: tempfile::TempDir,
    account: Arc<Account>,
    replay: Option<Arc<ReplayQuota>>,
}

#[derive(Debug, Default)]
struct Account {
    live: AtomicU64,
    peak: AtomicU64,
}

static PROCESS_ACCOUNT: OnceLock<Arc<Account>> = OnceLock::new();

/// Obtain the shared quota when an object actually needs disk-backed processing.
pub trait ScratchBudget {
    /// Return the operation's private scratch space, creating it when necessary.
    fn scratch(&self) -> io::Result<&Arc<Budget>>;
}

impl ScratchBudget for Arc<Budget> {
    fn scratch(&self) -> io::Result<&Arc<Budget>> {
        Ok(self)
    }
}

/// Lazy process-temp scratch for buffered reads that usually need no disk writes.
#[derive(Default)]
pub struct DeferredBudget(OnceLock<Arc<Budget>>);

impl ScratchBudget for DeferredBudget {
    fn scratch(&self) -> io::Result<&Arc<Budget>> {
        if let Some(existing) = self.0.get() {
            return Ok(existing);
        }
        let candidate = Budget::new(&std::env::temp_dir())?;
        Ok(self.0.get_or_init(|| candidate))
    }
}

impl Budget {
    /// Make every subsequently created budget in this process share the fixed scratch quota.
    ///
    /// A command-line application should call this before creating budgets or starting workers.
    /// Repeated calls preserve reservations and the peak; they never reset the account. Library
    /// callers which do not opt in retain independent operation-owned budgets. This does not
    /// account for storage created by other processes or outside these budget APIs.
    pub fn share_process_quota() {
        PROCESS_ACCOUNT.get_or_init(|| Arc::new(Account::default()));
    }

    /// Current and peak charged bytes across the process, if process-wide accounting was enabled.
    pub fn process_usage() -> Option<(u64, u64)> {
        PROCESS_ACCOUNT.get().map(|account| account.usage())
    }

    /// Run replay with a capacity-based scratch quota on each filesystem it writes.
    /// Temporary-directory budgets use the repository volume. Explicit destination spools
    /// stay beside their destination. Pass the created budget to streaming workers.
    pub fn with_replay_quota<T>(repository: &Path, operation: impl FnOnce() -> T) -> T {
        ReplayQuota::scope(repository, operation)
    }

    /// Create private scratch on the destination filesystem.
    pub fn new(parent: &Path) -> io::Result<Arc<Self>> {
        let replay = ReplayQuota::current();
        let parent = match &replay {
            Some(replay) if parent == std::env::temp_dir() => replay.repository.as_path(),
            _ => parent,
        };
        let mut builder = tempfile::Builder::new();
        builder.prefix(".brit-checkout-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        Ok(Arc::new(Self {
            directory: builder.tempdir_in(parent)?,
            account: replay
                .as_ref()
                .map(|r| r.account.clone())
                .or_else(|| PROCESS_ACCOUNT.get().cloned())
                .unwrap_or_default(),
            replay,
        }))
    }
    /// Open an empty, automatically removed spool.
    pub fn spool(self: &Arc<Self>) -> io::Result<Spool> {
        self.spool_in(self.directory.path(), "blob-", None)
    }
    /// Open charged temporary content on a destination filesystem. Permissions are
    /// passed to file creation, so the process umask remains authoritative.
    pub fn spool_in(
        self: &Arc<Self>,
        parent: &Path,
        prefix: &str,
        permissions: Option<std::fs::Permissions>,
    ) -> io::Result<Spool> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(prefix);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o666));
        }
        if let Some(permissions) = permissions {
            builder.permissions(permissions);
        }
        let file = builder.tempfile_in(parent)?;
        let volume = self.volume(file.path())?;
        Ok(Spool {
            file: Some(file),
            volume,
            checked_growth: 0,
            budget: self.clone(),
            len: 0,
            position: 0,
        })
    }
    /// Current and peak live bytes, including unpublished destination content.
    pub fn usage(&self) -> (u64, u64) {
        self.account.usage()
    }
    /// Private directory identity for an owner's durable crash-recovery receipt.
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }
    /// Charge already-persisted recovery content while it participates in an operation.
    /// The caller must keep this reservation alive until its next inventory or reclamation.
    pub fn charge(self: &Arc<Self>, bytes: u64) -> io::Result<Charge> {
        let path = self.directory.path();
        let volume = self.volume(path)?;
        self.reserve(bytes, volume.as_deref(), path)?;
        Ok(Charge {
            budget: self.clone(),
            bytes,
            volume,
        })
    }
    fn volume(&self, path: &Path) -> io::Result<Option<Arc<Volume>>> {
        self.replay.as_ref().map(|replay| replay.volume(path)).transpose()
    }
    fn release(&self, bytes: u64, volume: Option<&Volume>) {
        self.account.live.fetch_sub(bytes, Ordering::Relaxed);
        if let Some(volume) = volume {
            volume.release(bytes);
        }
    }
    fn reserve(&self, bytes: u64, volume: Option<&Volume>, path: &Path) -> io::Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        if let Some(volume) = volume {
            volume.reserve(bytes, path)?;
            let live = self.account.live.fetch_add(bytes, Ordering::Relaxed) + bytes;
            self.account.peak.fetch_max(live, Ordering::Relaxed);
            return Ok(());
        }
        let mut live = self.account.live.load(Ordering::Relaxed);
        loop {
            let next = live.checked_add(bytes).filter(|n| *n <= SCRATCH_LIMIT).ok_or_else(|| {
                io::Error::other(ScratchLimit {
                    requested: bytes,
                    live,
                    path: path.to_owned(),
                })
            })?;
            match self
                .account
                .live
                .compare_exchange_weak(live, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => {
                    self.account.peak.fetch_max(next, Ordering::Relaxed);
                    return Ok(());
                }
                Err(current) => live = current,
            }
        }
    }
}

impl Account {
    fn usage(&self) -> (u64, u64) {
        (self.live.load(Ordering::Relaxed), self.peak.load(Ordering::Relaxed))
    }
}
/// A reservation for durable temporary content owned outside a [`Spool`].
pub struct Charge {
    budget: Arc<Budget>,
    bytes: u64,
    volume: Option<Arc<Volume>>,
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.budget.release(self.bytes, self.volume.as_deref());
    }
}
/// A scratch quota refusal, distinct from allocator failure and filesystem errors.
#[derive(Debug)]
pub struct ScratchLimit {
    /// Additional bytes requested by the operation.
    pub requested: u64,
    /// Bytes already charged, including sparse file holes.
    pub live: u64,
    /// Operation-owned directory whose quota was exhausted.
    pub path: std::path::PathBuf,
}
impl std::fmt::Display for ScratchLimit {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "Scratch write requested {} bytes with {} bytes live: hard 1 GiB aggregate scratch budget ({} bytes) at {} exceeded",
            self.requested,
            self.live,
            SCRATCH_LIMIT,
            self.path.display()
        )
    }
}
impl std::error::Error for ScratchLimit {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(const { &gix_error::ClassificationMarker::SCRATCH_LIMIT })
    }
}

/// Immutable bytes backed by an operation-owned file. Mapping is dropped before its file.
pub struct Mapped {
    map: Option<memmap2::Mmap>,
    _spool: Spool,
}
impl Mapped {
    /// Borrow the bytes without allocating another complete copy.
    pub fn as_slice(&self) -> &[u8] {
        self.map.as_deref().unwrap_or_default()
    }
}
impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}
/// A seekable temporary file whose growth is charged before any write.
pub struct Spool {
    file: Option<tempfile::NamedTempFile>,
    budget: Arc<Budget>,
    volume: Option<Arc<Volume>>,
    checked_growth: u64,
    len: u64,
    position: u64,
}

/// A named converter input. Exposing its path permanently relinquishes mapping access.
pub struct NamedInput(Spool);
impl NamedInput {
    /// The private path supplied to an owned converter for this input's lifetime.
    pub fn path(&self) -> &Path {
        self.0.file.as_ref().expect("spool owns its file").path()
    }
}
impl Spool {
    /// Transfer ownership to a named converter input which can never be mapped.
    /// Converter output must use a different, unexposed spool before mapping.
    pub fn into_named_input(self) -> NamedInput {
        NamedInput(self)
    }
    /// Freeze this spool, retaining its quota until the read-only mapping is dropped.
    #[allow(
        unsafe_code,
        reason = "Mapping an exclusively owned immutable spool requires memmap2's unsafe constructor"
    )]
    pub fn into_mapped(self) -> io::Result<Mapped> {
        let map = if self.is_empty() {
            None
        } else {
            // SAFETY: the file was created exclusively in our private directory. This
            // consumes its only writable handle, and Mapped exposes neither that handle
            // nor its path. No code can truncate or write it while the mapping is alive.
            Some(unsafe { memmap2::Mmap::map(self.file.as_ref().expect("spool owns its file").as_file())? })
        };
        Ok(Mapped { map, _spool: self })
    }
    /// Logical length, including holes.
    pub fn len(&self) -> u64 {
        self.len
    }
    /// Whether this file is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Reclaim an obsolete suffix. Growing through truncation is forbidden.
    pub fn truncate(&mut self, len: u64) -> io::Result<()> {
        if len > self.len {
            return Err(io::Error::other("Scratch truncation cannot grow a file"));
        }
        self.file
            .as_ref()
            .expect("spool owns its file")
            .as_file()
            .set_len(len)?;
        self.budget.release(self.len - len, self.volume.as_deref());
        self.len = len;
        Ok(())
    }
    /// Set publication permissions without exposing the writable backing file.
    pub fn set_permissions(&mut self, permissions: std::fs::Permissions) -> io::Result<()> {
        self.file
            .as_ref()
            .expect("spool owns its file")
            .as_file()
            .set_permissions(permissions)
    }
    /// Publish without overwriting an existing path, releasing temporary quota.
    pub fn publish(mut self, path: &Path) -> io::Result<File> {
        let file = self.file.take().expect("spool owns its file");
        match file.persist_noclobber(path) {
            Ok(file) => Ok(file),
            Err(err) => {
                self.file = Some(err.file);
                Err(err.error)
            }
        }
    }
    /// Atomically replace a destination with this completed spool, releasing its quota.
    pub fn publish_replace(mut self, path: &Path) -> io::Result<File> {
        let file = self.file.take().expect("spool owns its file");
        match file.persist(path) {
            Ok(file) => Ok(file),
            Err(err) => {
                self.file = Some(err.file);
                Err(err.error)
            }
        }
    }
}
impl Drop for Spool {
    fn drop(&mut self) {
        // A failed unlink must not make still-live scratch available to later stages.
        if self.file.take().is_some_and(|file| file.close().is_err()) {
            return;
        }
        self.budget.release(self.len, self.volume.as_deref());
    }
}
impl Read for Spool {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.file.as_mut().expect("spool owns its file").read(out)?;
        self.position += n as u64;
        Ok(n)
    }
}
impl Seek for Spool {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.position = self.file.as_mut().expect("spool owns its file").seek(position)?;
        Ok(self.position)
    }
}
impl Write for Spool {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let end = self
            .position
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("scratch size overflow"))?;
        let growth = end.saturating_sub(self.len);
        let file = self.file.as_mut().expect("spool owns its file");
        if let Some(volume) = &self.volume
            && growth > self.checked_growth
        {
            self.checked_growth = volume.check_space(file.path(), growth)?;
        }
        self.budget.reserve(growth, self.volume.as_deref(), file.path())?;
        let result = file.write(bytes);
        let written = result.as_ref().copied().unwrap_or(0) as u64;
        self.position += written;
        let actual = if written == 0 {
            0
        } else {
            self.position.saturating_sub(self.len)
        };
        self.len += actual;
        self.checked_growth = self.checked_growth.saturating_sub(actual);
        self.budget.release(growth - actual, self.volume.as_deref());
        result
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().expect("spool owns its file").flush()
    }
}
/// Poll cancellation without `Interrupted`, which standard I/O helpers retry indefinitely.
pub fn check(interrupt: &AtomicBool) -> io::Result<()> {
    check_with(&|| interrupt.load(Ordering::Relaxed))
}
/// Check an operation's cancellation callback.
pub fn check_with(interrupt: &dyn Fn() -> bool) -> io::Result<()> {
    if interrupt() {
        Err(io::Error::other(gix_error::cancelled("Object processing interrupted")))
    } else {
        Ok(())
    }
}
/// Copy with fixed storage and cancellation between chunks.
pub fn copy(
    input: &mut (impl Read + ?Sized),
    output: &mut (impl Write + ?Sized),
    interrupt: &AtomicBool,
) -> io::Result<u64> {
    copy_with(input, output, &|| interrupt.load(Ordering::Relaxed))
}
/// Copy in chunks using the caller's cancellation callback.
pub fn copy_with(
    input: &mut (impl Read + ?Sized),
    output: &mut (impl Write + ?Sized),
    interrupt: &dyn Fn() -> bool,
) -> io::Result<u64> {
    let mut buf = [0; CHUNK];
    let mut total = 0;
    loop {
        check_with(interrupt)?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        output.write_all(&buf[..n])?;
        total += n as u64;
    }
}

/// Compare streams with bounded buffers, including readers that return short chunks.
pub fn equal(left: impl Read, right: impl Read, interrupt: &AtomicBool) -> io::Result<bool> {
    use io::BufRead;
    let mut left = io::BufReader::with_capacity(CHUNK, left);
    let mut right = io::BufReader::with_capacity(CHUNK, right);
    loop {
        check(interrupt)?;
        let a = left.fill_buf()?;
        let b = right.fill_buf()?;
        if a.is_empty() || b.is_empty() {
            return Ok(a.is_empty() && b.is_empty());
        }
        let len = a.len().min(b.len());
        if a[..len] != b[..len] {
            return Ok(false);
        }
        left.consume(len);
        right.consume(len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separately_created_worker_budgets_share_the_process_quota() -> io::Result<()> {
        // Process-wide initialization must not change the other, independent library tests.
        const CHILD: &str = "GIX_TEST_PROCESS_SCRATCH_QUOTA";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "stream::tests::separately_created_worker_budgets_share_the_process_quota",
                ])
                .env(CHILD, "1")
                .output()?;
            assert!(
                output.status.success(),
                "isolated process quota check failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        }
        assert_eq!(Budget::process_usage(), None);
        Budget::share_process_quota();
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        let charges = std::thread::scope(|scope| {
            let workers = [first.path(), second.path()]
                .map(|path| scope.spawn(move || Budget::new(path)?.charge(SCRATCH_LIMIT / 2)));
            workers.map(|worker| worker.join().expect("quota worker did not panic"))
        });
        let charges = charges.into_iter().collect::<io::Result<Vec<_>>>()?;
        Budget::share_process_quota();
        assert_eq!(Budget::process_usage(), Some((SCRATCH_LIMIT, SCRATCH_LIMIT)));
        let budget = Budget::new(first.path())?;
        let mut spool = budget.spool()?;
        let error = spool.write_all(&[1]).expect_err("both workers share the command quota");
        assert!(error.get_ref().is_some_and(|error| error.is::<ScratchLimit>()));
        assert_eq!(spool.len(), 0, "refusal occurs before file growth");
        drop(charges);
        spool.write_all(&[1])?;
        assert_eq!(budget.usage(), (1, SCRATCH_LIMIT));
        drop(spool);
        assert_eq!(Budget::process_usage(), Some((0, SCRATCH_LIMIT)));
        Ok(())
    }

    #[test]
    fn durable_content_shares_spool_quota() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let budget = Budget::new(dir.path())?;
        let retained = budget.charge(SCRATCH_LIMIT)?;
        let mut spool = budget.spool()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(budget.directory().metadata()?.permissions().mode() & 0o077, 0);
        }
        assert!(
            spool.write_all(b"x").is_err(),
            "durable recovery content counts alongside new scratch"
        );
        drop(retained);
        spool.write_all(b"x")?;
        assert_eq!(budget.usage().0, 1);
        Ok(())
    }

    #[test]
    fn streamed_equality_handles_short_reads_lengths_and_cancellation() -> io::Result<()> {
        struct Short<'a>(&'a [u8]);
        impl Read for Short<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                let len = bytes.len().min(3);
                self.0.read(&mut bytes[..len])
            }
        }
        let interrupt = AtomicBool::new(false);
        assert!(equal(Short(b"matching content"), &b"matching content"[..], &interrupt)?);
        assert!(!equal(
            Short(b"matching content"),
            &b"matching contents"[..],
            &interrupt
        )?);
        assert!(!equal(
            Short(b"matching content"),
            &b"matching conTent"[..],
            &interrupt
        )?);
        interrupt.store(true, Ordering::Relaxed);
        assert!(equal(&b""[..], &b""[..], &interrupt).is_err());
        Ok(())
    }
    #[test]
    fn mapping_keeps_quota_and_releases_it_after_readers() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let budget = Budget::new(dir.path())?;
        for bytes in [&b""[..], &b"immutable bytes"[..]] {
            let mut spool = budget.spool()?;
            spool.write_all(bytes)?;
            let mapped = spool.into_mapped()?;
            assert_eq!(mapped.as_slice(), bytes);
            assert_eq!(budget.usage().0, bytes.len() as u64);
            drop(mapped);
            assert_eq!(budget.usage().0, 0);
        }
        Ok(())
    }
    #[test]
    fn hard_quota_counts_holes_and_is_reclaimed() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let budget = Budget::new(dir.path())?;
        let mut first = budget.spool()?;
        first.seek(SeekFrom::Start(SCRATCH_LIMIT - 1))?;
        first.write_all(&[1])?;
        assert_eq!(budget.usage(), (SCRATCH_LIMIT, SCRATCH_LIMIT));
        let mut second = budget.spool()?;
        second.seek(SeekFrom::Start(SCRATCH_LIMIT + 1))?;
        assert_eq!(second.write(&[])?, 0);
        second.rewind()?;
        let error = second.write_all(&[2]).expect_err("aggregate scratch is full");
        let refusal = error
            .get_ref()
            .and_then(|error| error.downcast_ref::<ScratchLimit>())
            .expect("quota refusal is distinct from a filesystem error");
        assert_eq!(refusal.requested, 1);
        assert_eq!(refusal.live, SCRATCH_LIMIT);
        let error = gix_error::Error::from_error(error);
        assert!(
            error.is_resource_exhausted(),
            "scratch quota remains classified through I/O wrappers"
        );
        assert_eq!(
            error.dominant_class(),
            Some(gix_error::Class::ResourceExhaustion(
                gix_error::ResourceExhaustionKind::ScratchLimit
            ))
        );
        assert!(error.downcast_any_ref::<ScratchLimit>().is_some());
        let disk_full = gix_error::Error::from_error(io::Error::from(io::ErrorKind::StorageFull));
        assert!(
            !disk_full.is_resource_exhausted(),
            "filesystem exhaustion is not an application quota"
        );
        assert_eq!(
            disk_full.downcast_any_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::StorageFull)
        );
        first.rewind()?;
        first.write_all(&[3])?; // overwriting is not growth
        assert_eq!(budget.usage().0, SCRATCH_LIMIT);
        drop(first);
        second.write_all(&[2])?;
        assert_eq!(budget.usage().0, 1);
        let file = second.publish(&dir.path().join("published"))?;
        assert_eq!(file.metadata()?.len(), 1);
        assert_eq!(budget.usage().0, 0);
        Ok(())
    }
    #[test]
    fn publication_never_replaces_foreign_content() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("foreign");
        std::fs::write(&path, b"retained")?;
        let budget = Budget::new(dir.path())?;
        let mut spool = budget.spool()?;
        spool.write_all(b"ours")?;
        assert!(spool.publish(&path).is_err());
        assert_eq!(std::fs::read(path)?, b"retained");
        assert_eq!(budget.usage().0, 0);
        Ok(())
    }
    #[test]
    fn destination_temporary_is_charged_until_replacement() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let destination = tempfile::tempdir()?;
        let path = destination.path().join("file");
        std::fs::write(&path, b"before")?;
        let budget = Budget::new(dir.path())?;
        let mut source = budget.spool()?;
        source.write_all(b"after")?;
        source.rewind()?;
        let mut staged = budget.spool_in(destination.path(), ".brit-restore-", None)?;
        copy(&mut source, &mut staged, &AtomicBool::new(false))?;
        assert_eq!(budget.usage(), (10, 10));
        drop(source);
        staged.publish_replace(&path)?;
        assert_eq!(budget.usage(), (0, 10));
        assert_eq!(std::fs::read(path)?, b"after");
        Ok(())
    }
    #[test]
    fn cancelled_copy_does_not_consume_input() -> io::Result<()> {
        let mut input = &b"retained"[..];
        let mut output = Vec::new();
        assert!(copy(&mut input, &mut output, &AtomicBool::new(true)).is_err());
        assert_eq!(input, b"retained");
        assert!(output.is_empty());
        Ok(())
    }
}
