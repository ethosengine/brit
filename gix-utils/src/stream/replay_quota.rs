//! Account replay's live logical bytes on the volumes holding its actual spools.
use super::{Account, CHUNK};
use std::{
    cell::RefCell,
    collections::{BTreeMap, btree_map::Entry},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// Bytes available to this caller on the filesystem containing an existing path.
pub fn available_bytes(path: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        let stat = rustix::fs::statvfs(path)?;
        let unit = if stat.f_frsize == 0 {
            stat.f_bsize
        } else {
            stat.f_frsize
        };
        Ok(stat.f_bavail.saturating_mul(unit))
    }
    #[cfg(not(unix))]
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("cannot measure space at {}", path.display()),
    ))
}

#[derive(Debug)]
pub(super) struct ReplayQuota {
    pub(super) repository: PathBuf,
    pub(super) account: Arc<Account>,
    volumes: Mutex<BTreeMap<u64, Arc<Volume>>>,
}

thread_local! {
    static REPLAY: RefCell<Option<Arc<ReplayQuota>>> = const { RefCell::new(None) };
}

impl ReplayQuota {
    pub(super) fn current() -> Option<Arc<Self>> {
        REPLAY.with_borrow(Clone::clone)
    }

    pub(super) fn scope<T>(repository: &Path, operation: impl FnOnce() -> T) -> T {
        struct Restore(Option<Arc<ReplayQuota>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                REPLAY.set(self.0.take());
            }
        }
        if Self::current().is_some_and(|r| r.repository == repository) {
            return operation();
        }
        let quota = Self {
            repository: repository.to_owned(),
            account: Arc::default(),
            volumes: Mutex::default(),
        };
        let _restore = Restore(REPLAY.replace(Some(Arc::new(quota))));
        operation()
    }

    pub(super) fn volume(&self, path: &Path) -> io::Result<Arc<Volume>> {
        let device = device_id(path)?;
        let mut volumes = self.volumes.lock().expect("replay volume registry");
        Ok(match volumes.entry(device) {
            Entry::Occupied(entry) => entry.get().clone(),
            Entry::Vacant(entry) => entry.insert(Arc::new(Volume::new(available_bytes(path)?))).clone(),
        })
    }
}

fn device_id(path: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(path.metadata()?.dev())
    }
    #[cfg(not(unix))]
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("cannot identify filesystem at {}", path.display()),
    ))
}

#[derive(Debug)]
pub(super) struct Volume {
    live: AtomicU64,
    limit: u64,
    headroom: u64,
}

impl Volume {
    fn new(available: u64) -> Self {
        // A 5/4 safety factor admits at most four fifths of the free space at first use.
        let headroom = available.div_ceil(5);
        Volume {
            live: AtomicU64::new(0),
            limit: available - headroom,
            headroom,
        }
    }

    pub(super) fn reserve(&self, bytes: u64, path: &Path) -> io::Result<()> {
        self.live
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |live| {
                live.checked_add(bytes).filter(|next| *next <= self.limit)
            })
            .map(|_| ())
            .map_err(|live| refusal(path, bytes, self.limit - live))
    }

    pub(super) fn release(&self, bytes: u64) {
        self.live.fetch_sub(bytes, Ordering::Relaxed);
    }

    pub(super) fn check_space(&self, path: &Path, growth: u64) -> io::Result<u64> {
        let available = available_bytes(path)?.saturating_sub(self.headroom);
        if growth > available {
            return Err(refusal(path, growth, available));
        }
        // Recheck after one transfer chunk, even if another writer consumes this volume.
        Ok(available.min(growth.max(CHUNK as u64)))
    }
}

fn refusal(path: &Path, requested: u64, remaining: u64) -> io::Error {
    #[derive(Debug)]
    struct ReplaySpace {
        requested: u64,
        remaining: u64,
        path: PathBuf,
    }
    impl std::fmt::Display for ReplaySpace {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(
                f,
                "replay scratch at {} needs {} more bytes, with {} bytes available after reservations",
                self.path.display(),
                self.requested,
                self.remaining
            )
        }
    }
    impl std::error::Error for ReplaySpace {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(const { &gix_error::ClassificationMarker::SCRATCH_LIMIT })
        }
    }
    io::Error::other(ReplaySpace {
        path: path.to_owned(),
        requested,
        remaining,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::stream::{Budget, SCRATCH_LIMIT};
    use std::io::{Seek, SeekFrom, Write};

    #[test]
    fn replay_places_generic_scratch_on_the_repo_and_keeps_explicit_destinations() -> io::Result<()> {
        let repo = tempfile::tempdir()?;
        let destination = tempfile::tempdir()?;
        Budget::with_replay_quota(repo.path(), || -> io::Result<()> {
            let budget = Budget::new(&std::env::temp_dir())?;
            assert!(budget.directory().starts_with(repo.path()));
            let mut spool = budget.spool_in(destination.path(), "destination-", None)?;
            spool.write_all(b"a")?;
            let other = Budget::new(repo.path())?;
            assert_eq!(other.usage(), (1, 1));
            std::thread::scope(|scope| scope.spawn(|| other.spool()?.write_all(b"b")).join().unwrap())?;
            assert_eq!(other.usage(), (1, 2));
            spool.seek(SeekFrom::Start(available_bytes(destination.path())?))?;
            let error = spool.write_all(b"x").expect_err("unavailable destination space");
            assert!(error.to_string().contains(&destination.path().display().to_string()));
            assert!(gix_error::Error::from_error(error).is_resource_exhausted());
            assert_eq!(spool.len(), 1);
            drop(spool);
            assert_eq!(other.usage(), (0, 2));
            Ok(())
        })?;
        let default = Budget::new(&std::env::temp_dir())?;
        assert!(!default.directory().starts_with(repo.path()));
        assert!(default.charge(SCRATCH_LIMIT + 1).is_err());
        Ok(())
    }

    #[test]
    fn replay_accepts_a_spool_above_one_gib_when_the_volume_has_space() -> io::Result<()> {
        let repo = tempfile::tempdir()?;
        if available_bytes(repo.path())? < 2 * SCRATCH_LIMIT {
            // The synthetic capacity test below covers machines with smaller temp volumes.
            return Ok(());
        }
        Budget::with_replay_quota(repo.path(), || {
            let budget = Budget::new(repo.path())?;
            let mut spool = budget.spool()?;
            spool.seek(SeekFrom::Start(SCRATCH_LIMIT))?;
            spool.write_all(b"x")?;
            assert_eq!(budget.usage(), (SCRATCH_LIMIT + 1, SCRATCH_LIMIT + 1));
            spool.truncate(1)?;
            assert_eq!(budget.usage().0, 1);
            drop(spool);
            assert_eq!(budget.usage().0, 0);
            Ok(())
        })
    }

    #[test]
    fn replay_capacity_can_exceed_one_gib_and_bounds_concurrent_reservations() -> io::Result<()> {
        // Use synthetic volume capacity so this also exercises large replays on small CI disks.
        let capacity = 2 * SCRATCH_LIMIT;
        let volume = Volume::new(capacity);
        let path = Path::new("replay");
        let bytes = SCRATCH_LIMIT + 1;
        std::thread::scope(|scope| {
            let a = scope.spawn(|| volume.reserve(bytes, path));
            let b = scope.spawn(|| volume.reserve(bytes, path));
            assert_ne!(a.join().unwrap().is_ok(), b.join().unwrap().is_ok());
        });
        assert_eq!(volume.live.load(Ordering::Relaxed), bytes);
        volume.release(bytes);
        volume.reserve(capacity - capacity.div_ceil(5), path)?;
        assert!(volume.reserve(1, path).is_err());
        Ok(())
    }
}
