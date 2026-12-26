//! Immutable raw recovery payloads. Metadata remains checksummed JSON; file contents occur once.
use super::*;
use gix::utils::stream::{Charge, SCRATCH_LIMIT, ScratchLimit, Spool};
use std::{
    io::Seek,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    sync::Arc,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScratchDirectory {
    path: Vec<u8>,
    identity: [u64; 2],
}

impl ScratchDirectory {
    pub(super) fn path(&self) -> &[u8] {
        &self.path
    }
}

pub(super) fn attach_budget(repo: &gix::Repository, state: &mut Manifest) -> Result<()> {
    // Publication stays on the repository filesystem, even when TMPDIR is elsewhere.
    let budget = Budget::new(repo.git_dir())?;
    let directory = fs::canonicalize(budget.directory())?;
    state.scratch = Some(ScratchDirectory {
        path: raw(&directory)?,
        identity: directory_identity(&directory)?,
    });
    state.budget = Some(budget);
    Ok(())
}

/// Called only after proving the previous process dead and every ordinary lock owned.
pub(super) fn retire_scratch(repo: &gix::Repository, state: &Manifest) -> Result<()> {
    let Some(scratch) = &state.scratch else {
        return Ok(());
    };
    let directory = path(&scratch.path)?;
    ensure!(
        directory.parent() == Some(fs::canonicalize(repo.git_dir())?.as_path())
            && directory
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b".brit-checkout-")),
        "foreign switch scratch path; evidence retained"
    );
    let metadata = match fs::symlink_metadata(&directory) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_dir()
            && [metadata.dev(), metadata.ino()] == scratch.identity
            && metadata.uid() == fs::metadata(journal(repo))?.uid()
            && metadata.permissions().mode().trailing_zeros() >= 6,
        "foreign switch scratch directory; evidence retained"
    );
    let entries = fs::read_dir(&directory)?.collect::<std::io::Result<Vec<_>>>()?;
    for entry in &entries {
        let metadata = fs::symlink_metadata(entry.path())?;
        ensure!(
            entry.file_name().as_encoded_bytes().starts_with(b"blob-")
                && metadata.is_file()
                && metadata.uid() == fs::metadata(&directory)?.uid(),
            "foreign switch scratch member; evidence retained"
        );
    }
    for entry in entries {
        fs::remove_file(entry.path())?;
    }
    fs::remove_dir(&directory)?;
    sync_dir(repo.git_dir())
}

pub(crate) fn checksum(input: &mut impl Read, size: u64) -> Result<String> {
    Ok(gix::objs::compute_stream_hash(
        gix::hash::Kind::Sha1,
        gix::objs::Kind::Blob,
        input,
        size,
        &mut gix::progress::Discard,
        &gix::interrupt::is_triggered,
    )?
    .to_string())
}

impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Absent, Self::Absent) => true,
            (
                Self::Directory {
                    mode: a,
                    device: b,
                    inode: c,
                },
                Self::Directory {
                    mode: d,
                    device: e,
                    inode: f,
                },
            ) => (a, b, c) == (d, e, f),
            (Self::Symlink(a), Self::Symlink(b)) => a == b,
            (Self::File { mode: a, bytes: b }, Self::File { mode: c, bytes: d }) => a == c && b == d,
            (
                Self::StoredFile {
                    mode: a,
                    size: b,
                    checksum: c,
                },
                Self::StoredFile {
                    mode: d,
                    size: e,
                    checksum: f,
                },
            ) => (a, b, c) == (d, e, f),
            (
                Self::File { mode, bytes },
                Self::StoredFile {
                    mode: expected,
                    size,
                    checksum: hash,
                },
            )
            | (
                Self::StoredFile {
                    mode: expected,
                    size,
                    checksum: hash,
                },
                Self::File { mode, bytes },
            ) => {
                mode == expected
                    && bytes.len() as u64 == *size
                    && gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, bytes)
                        .is_ok_and(|id| id.as_ref() == *hash)
            }
            _ => false,
        }
    }
}

pub(super) fn usage(root: &Path) -> Result<u64> {
    let mut size = 0u64;
    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        stream::check(&gix::interrupt::IS_INTERRUPTED)?;
        for entry in fs::read_dir(directory)? {
            stream::check(&gix::interrupt::IS_INTERRUPTED)?;
            #[cfg(feature = "switch-test-faults")]
            transaction::measure("visit", 1)?;
            let path = entry?.path();
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.is_dir() {
                pending.push(path);
            } else {
                ensure!(metadata.is_file(), "unsafe journal scratch member {}", path.display());
                size = size
                    .checked_add(metadata.len())
                    .context("journal scratch size overflow")?;
            }
        }
    }
    Ok(size)
}

/// Other checkout operations retain their fixed scratch quota.
fn scratch_limit() -> u64 {
    #[cfg(feature = "switch-test-faults")]
    if let Some(limit) = test_scratch_limit() {
        return limit;
    }
    SCRATCH_LIMIT
}

#[cfg(feature = "switch-test-faults")]
pub(crate) fn test_scratch_limit() -> Option<u64> {
    std::env::var("BRIT_TEST_SCRATCH_LIMIT").ok()?.parse().ok()
}

thread_local! {
    /// How many [`Recovery`] scopes this thread is inside.
    static RECOVERY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// While held, this thread is undoing or finishing an operation Brit already
/// started: an abort and its retained copy, the cleanup of a terminal journal,
/// or the roll-forward of a decision that can no longer be abandoned. The scratch
/// quota is a policy about starting and continuing work; refusing to undo or to
/// finish is how a repository gets stuck, so inside a recovery scope
/// [`check_growth`], [`charge`] and every caller that consults [`metered`] admit
/// the write. Real disk space still bounds it, and an `ENOSPC` leaves the step
/// resumable.
#[must_use = "recovery lasts only while the scope is held"]
pub(crate) struct Recovery(());

impl Recovery {
    pub(crate) fn enter() -> Self {
        RECOVERY.with(|depth| depth.set(depth.get() + 1));
        Self(())
    }
}

impl Drop for Recovery {
    fn drop(&mut self) {
        RECOVERY.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// `false` inside a [`Recovery`] scope: the scratch quota does not apply.
pub(crate) fn metered() -> bool {
    RECOVERY.with(|depth| depth.get() == 0)
}

pub(crate) fn check_growth(root: &Path, requested: u64) -> Result<()> {
    if !metered() {
        return Ok(());
    }
    check_total(root, usage(root)?, requested)
}

fn check_total(root: &Path, live: u64, requested: u64) -> Result<()> {
    #[cfg(feature = "switch-test-faults")]
    transaction::measure("scratch", live.saturating_add(requested))?;
    if let Some(limit) = crate::repository::replay::disk::growth_limit(root, live) {
        let limit = limit?;
        let total = live.saturating_add(requested);
        ensure!(
            total <= limit,
            "replay journal at {} holds {live} bytes and needs {requested} more bytes, exceeding the {limit}-byte \
             journal limit by {} bytes; check available disk space and brit.rebase.maxJournalBytes",
            root.display(),
            total - limit
        );
        return Ok(());
    }
    let limit = scratch_limit();
    if live.checked_add(requested).is_none_or(|size| size > limit) {
        let error = anyhow::Error::from(ScratchLimit {
            requested,
            live,
            path: root.to_owned(),
        });
        // The typed error names the delivery limit; say when a test lowered it.
        return Err(if limit == SCRATCH_LIMIT {
            error
        } else {
            error.context(format!("test-lowered scratch limit of {limit} bytes exceeded"))
        });
    }
    Ok(())
}

/// Ordinary switch operations share a fixed limit for journal and spool bytes.
/// Replay meters durable journal growth separately. Recovery always admits the
/// existing journal so it can finish even when a forward step would refuse.
pub(crate) fn charge(budget: &Arc<Budget>, root: &Path) -> Result<Charge> {
    if !metered() || crate::repository::replay::disk::active() {
        return Ok(budget.charge(0)?);
    }
    Ok(budget.charge(usage(root)?)?)
}

pub(crate) fn open(root: &Path, size: u64, hash: &str) -> Result<fs::File> {
    ensure!(
        hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid recovery payload identity"
    );
    let path = root.join(format!("payload-{hash}"));
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(&path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == fs::metadata(root)?.uid()
            && metadata.permissions().mode().trailing_zeros() >= 6
            && metadata.len() == size,
        "unsafe recovery payload {}",
        path.display()
    );
    ensure!(
        checksum(&mut file, size)? == hash,
        "corrupt recovery payload {}; evidence retained",
        path.display()
    );
    file.rewind()?;
    Ok(file)
}

/// One immutable range of the checkout pack, addressed by its blob checksum.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Span {
    pub(super) offset: u64,
    pub(super) size: u64,
}

pub(super) fn range(
    root: &Path,
    spans: &BTreeMap<String, Span>,
    size: u64,
    hash: &str,
) -> Result<std::io::Take<fs::File>> {
    let span = spans.get(hash).context("undeclared recovery payload")?;
    ensure!(span.size == size, "recovery payload size mismatch");
    let mut file = transaction::member(root, transaction::PACK)?;
    let length = file.metadata()?.len();
    ensure!(
        span.offset.checked_add(size).is_some_and(|end| end <= length),
        "short recovery payload"
    );
    file.seek(std::io::SeekFrom::Start(span.offset))?;
    Ok(file.take(size))
}

pub(super) fn validate(root: &Path, state: &Manifest) -> Result<()> {
    check_growth(root, 0)?;
    if state.preparing {
        return Ok(());
    }
    for change in state.changes.iter().chain(std::iter::once(&state.index)) {
        for image in [&change.before, &change.after] {
            if let State::StoredFile { size, checksum, .. } = image {
                ensure!(
                    state.payloads.get(checksum).is_some_and(|s| s.size == *size),
                    "undeclared recovery payload"
                );
            }
        }
    }
    for (hash, span) in &state.payloads {
        let check =
            range(root, &state.payloads, span.size, hash).and_then(|mut source| checksum(&mut source, span.size));
        if check.as_deref().ok() == Some(hash.as_str()) {
            continue;
        }
        // After decision either verified copy can finish index publication.
        if state.decision
            && matches!(&state.index.after,State::StoredFile{checksum,..} if checksum==hash)
            && (fingerprint(&path(&state.index.path)?)? == state.index.after
                || transaction::ready(root, hash, span.size)?)
        {
            continue;
        }
        bail!("corrupt recovery payload {hash}; evidence retained; restore exact bytes before continuing");
    }
    Ok(())
}

pub(super) fn snapshot(
    repo: &gix::Repository,
    state: &mut Manifest,
    path: &Path,
    budget: &Arc<Budget>,
) -> Result<State> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return super::snapshot(path),
    };
    let _charge = budget.charge(state.staging_bytes)?;
    let mut source = budget.spool()?;
    stream::copy(&mut fs::File::open(path)?, &mut source, &gix::interrupt::IS_INTERRUPTED)?;
    source.rewind()?;
    store(repo, state, source, metadata.permissions().mode() & 0o777)
}

pub(super) fn store(repo: &gix::Repository, state: &mut Manifest, mut source: Spool, mode: u32) -> Result<State> {
    let size = source.len();
    source.rewind()?;
    let hash = checksum(&mut source, size)?;
    source.rewind()?;
    let root = journal(repo);
    // The durable intent owns one staging file. Until seal, no live file
    // depends on any range, so a torn append is discarded on restart.
    checkpoint("payload-intent")?;
    if let Some(span) = state.payloads.get(&hash) {
        ensure!(span.size == size, "payload size changed");
    } else {
        let pack = root.join(transaction::PACK);
        check_total(&root, state.staging_bytes, size)?;
        state.staging_bytes = state
            .staging_bytes
            .checked_add(size)
            .context("checkout pack overflow")?;
        let mut out = fs::OpenOptions::new()
            .append(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&pack)?;
        let metadata = out.metadata()?;
        ensure!(
            metadata.is_file()
                && metadata.nlink() == 1
                && metadata.uid() == fs::metadata(&root)?.uid()
                && super::transaction::owner_only(&metadata),
            "foreign checkout pack"
        );
        let offset = metadata.len();
        io_fault("write", &pack)?;
        ensure!(
            stream::copy(&mut source, &mut out, &gix::interrupt::IS_INTERRUPTED)? == size,
            "short recovery payload"
        );
        #[cfg(feature = "switch-test-faults")]
        transaction::measure("pack", size)?;
        state.payloads.insert(hash.clone(), Span { offset, size });
    }
    checkpoint("payload-persisted")?;
    Ok(State::StoredFile {
        mode,
        size,
        checksum: hash,
    })
}

/// Persist only after the caller has durably licensed this exact identity.
pub(crate) fn persist(root: &Path, mut source: Spool, size: u64, hash: &str) -> Result<()> {
    let destination = root.join(format!("payload-{hash}"));
    if present(&destination)? {
        open(root, size, hash)?;
    } else {
        check_growth(root, size)?;
        source.set_permissions(fs::Permissions::from_mode(0o600))?;
        let file = source.publish(&destination)?;
        sync_file(&file, &destination)?;
        sync_dir(root)?;
    }
    Ok(())
}

/// A Linux symlink target, including its terminating NUL, must fit in PATH_MAX.
pub(crate) fn symlink_target(mut source: Spool) -> Result<Vec<u8>> {
    ensure!((1..4096).contains(&source.len()), "invalid symlink target length");
    let mut bytes = vec![0; source.len() as usize];
    source.read_exact(&mut bytes)?;
    ensure!(!bytes.contains(&0), "invalid symlink target");
    Ok(bytes)
}

/// Observe regular files without retaining their contents. This is also comparable
/// with the legacy inline image, so old recovery journals keep their semantics.
pub(crate) fn fingerprint(path: &Path) -> Result<State> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return super::snapshot(path),
    };
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    let opened = file.metadata()?;
    ensure!(
        (metadata.dev(), metadata.ino(), metadata.len()) == (opened.dev(), opened.ino(), opened.len()),
        "file changed while observing {}",
        path.display()
    );
    Ok(State::StoredFile {
        mode: metadata.permissions().mode() & 0o777,
        size: metadata.len(),
        checksum: checksum(&mut file, metadata.len())?,
    })
}

pub(super) fn publish(
    root: &Path,
    staging: &Path,
    destination: &Path,
    image: &State,
    actual: &State,
    pack: Option<&BTreeMap<String, Span>>,
) -> Result<()> {
    let State::StoredFile {
        mode,
        size,
        checksum: hash,
    } = image
    else {
        bail!("expected stored file for publication")
    };
    let (mode, size, hash) = (*mode, *size, hash.as_str());
    let mut source = match pack {
        Some(spans) => range(root, spans, size, hash)?,
        None => open(root, size, hash)?.take(size),
    };
    let staged = staging.join("publication");
    if fs::symlink_metadata(&staged).is_ok() {
        fs::remove_file(&staged)?;
    }
    if pack.is_none() {
        check_growth(root, size)?;
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged)?;
    io_fault("write", &staged)?;
    let written = stream::copy(&mut source, &mut file, &gix::interrupt::IS_INTERRUPTED)?;
    file.rewind()?;
    ensure!(
        written == size && checksum(&mut file, size)? == hash,
        "recovery payload changed during publication"
    );
    #[cfg(feature = "switch-test-faults")]
    transaction::measure("publication", written)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    sync_file(&file, &staged)?;
    sync_dir(staging)?;
    ensure!(
        fingerprint(destination)? == *actual,
        "filesystem changed before publication: {}",
        destination.display()
    );
    fs::rename(&staged, destination)?;
    sync_dir(staging)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symlink_targets_fit_the_linux_path_buffer() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let budget = Budget::new(temp.path())?;
        let read = |bytes: &[u8]| {
            let mut spool = budget.spool()?;
            spool.write_all(bytes)?;
            spool.rewind()?;
            symlink_target(spool)
        };
        assert_eq!(read(&[b'x'; 4095])?.len(), 4095);
        assert!(read(&[b'x'; 4096]).is_err());
        assert!(read(b"").is_err());
        assert!(read(b"x\0y").is_err());
        Ok(())
    }

    #[test]
    fn stored_metadata_publication_preserves_guards_and_rejects_corruption() -> Result<()> {
        if gix_testtools::run_in_isolated_process().map_err(anyhow::Error::from_boxed)? {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        ensure!(
            gix_testtools::git_command(root.path())
                .args(["init", "-q"])
                .status()?
                .success()
        );
        let repo = gix::open(root.path())?;
        let directory = repo.git_dir().join("brit-rebase");
        fs::create_dir(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        let staging = directory.join("transition-test");
        fs::create_dir(&staging)?;
        let resource = repo.index_path();
        fs::write(&resource, b"original metadata")?;
        let before = super::super::snapshot(&resource)?;
        let budget = Budget::new(repo.git_dir())?;
        let bytes = b"replacement metadata";
        let mut source = budget.spool()?;
        source.write_all(bytes)?;
        let size = source.len();
        let hash = checksum(&mut bytes.as_slice(), size)?;
        persist(&directory, source, size, &hash)?;
        let change = Change {
            path: raw(&resource)?,
            before,
            after: State::StoredFile {
                mode: 0o644,
                size,
                checksum: hash.clone(),
            },
        };
        let mut locks = acquire_recorded_locks(&staging, std::slice::from_ref(&resource), "metadata-test", |_| Ok(()))?;
        let payload = directory.join(format!("payload-{hash}"));
        fs::write(&payload, b"corrupt")?;
        assert!(publish_metadata_at(&repo, &directory, &staging, &change, &mut locks).is_err());
        assert_eq!(
            fs::read(&resource)?,
            b"original metadata",
            "invalid raw content cannot reach metadata"
        );
        fs::write(&payload, bytes)?;
        publish_metadata_at(&repo, &directory, &staging, &change, &mut locks)?;
        assert_eq!(fingerprint(&resource)?, change.after);
        verify_locks(&locks)?;
        publish_metadata_at(&repo, &directory, &staging, &change, &mut locks)?;
        fs::write(&resource, b"foreign edit")?;
        assert!(publish_metadata_at(&repo, &directory, &staging, &change, &mut locks).is_err());
        assert_eq!(
            fs::read(&resource)?,
            b"foreign edit",
            "recovery never overwrites a foreign postimage"
        );
        verify_locks(&locks)?;
        drop(locks);
        assert!(
            !resource.with_extension("lock").exists(),
            "the exact owned index lock is released"
        );
        Ok(())
    }

    #[test]
    fn nested_publication_and_metadata_share_the_journal_limit() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("state.json"), [b'x'; 8])?;
        let transition = root.path().join("transition-1");
        fs::create_dir(&transition)?;
        // Sparse bytes count just like holes in charged spools, without allocating 1 GiB.
        fs::File::create(transition.join("publication"))?.set_len(SCRATCH_LIMIT - 8)?;
        check_growth(root.path(), 0)?;
        let error = check_growth(root.path(), 1).expect_err("nested content must participate in the same quota");
        let limit = error.downcast_ref::<ScratchLimit>().context("typed scratch refusal")?;
        assert_eq!((limit.live, limit.requested), (SCRATCH_LIMIT, 1));
        assert_eq!(limit.path, root.path());
        Ok(())
    }

    #[test]
    fn inventory_refuses_foreign_links_without_following_or_removing_them() -> Result<()> {
        let root = tempfile::tempdir()?;
        let foreign = tempfile::tempdir()?;
        fs::write(foreign.path().join("owned-elsewhere"), b"preserved")?;
        let link = root.path().join("foreign");
        std::os::unix::fs::symlink(foreign.path(), &link)?;
        let error = check_growth(root.path(), 0).expect_err("a journal cannot borrow foreign directories");
        assert!(error.to_string().contains("unsafe journal scratch member"));
        assert!(fs::symlink_metadata(link)?.file_type().is_symlink());
        assert_eq!(fs::read(foreign.path().join("owned-elsewhere"))?, b"preserved");
        Ok(())
    }
}
