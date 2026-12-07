//! The durable journal is bounded by the free space at its destination. A protected
//! Git config value may set a lower ceiling. Transient object spools account their
//! own live allocations independently.
use anyhow::{Context, Result};
use std::{cell::Cell, path::Path};

const KEY: &str = "brit.rebase.maxJournalBytes";

#[derive(Clone, Copy)]
enum Policy {
    Available,
    Cap(u64),
    Invalid,
}

impl Policy {
    fn read(repo: &gix::Repository) -> Self {
        use gix::config::source::Kind;
        let snapshot = repo.config_snapshot();
        let file = snapshot.plumbing();
        let protected = |meta: &gix::config::file::Metadata| meta.source.kind() != Kind::Repository;
        match file.integer_filter(KEY, protected) {
            Ok(None) => Self::Available,
            Ok(Some(n)) if n >= 0 => Self::Cap(n as u64),
            _ => Self::Invalid,
        }
    }

    fn limit(self, root: &Path, live: u64) -> Result<u64> {
        #[cfg(feature = "switch-test-faults")]
        if let Some(limit) = super::super::switch::payload::test_scratch_limit() {
            return Ok(limit);
        }
        let cap = match self {
            Self::Available => u64::MAX,
            Self::Cap(cap) => cap,
            Self::Invalid => {
                anyhow::bail!("invalid {KEY}: use a nonnegative byte count in protected Git configuration")
            }
        };
        // Existing journal bytes already occupy this filesystem; only growth needs
        // to fit in f_bavail. Refresh before each forward reservation.
        let available = gix::utils::stream::available_bytes(root).with_context(|| {
            format!(
                "could not measure available space for the replay journal at {}",
                root.display()
            )
        })?;
        Ok(cap.min(live.saturating_add(available)))
    }
}

thread_local! {
    static ACTIVE: Cell<Option<Policy>> = const { Cell::new(None) };
}

struct Restore(Option<Policy>);

impl Drop for Restore {
    fn drop(&mut self) {
        ACTIVE.set(self.0);
    }
}

/// Run replay and its nested Git operations under the same disk policy. Restoring
/// the outer policy also covers ordinary error returns and unwinding.
pub(super) fn with_policy<T>(repo: gix::Repository, action: impl FnOnce(gix::Repository) -> T) -> T {
    let _restore = Restore(ACTIVE.replace(Some(Policy::read(&repo))));
    let root = repo.git_dir().to_owned();
    gix::utils::stream::Budget::with_replay_quota(&root, || action(repo))
}

pub(crate) fn active() -> bool {
    ACTIVE.get().is_some()
}

/// Explain which input selected the effective cap used by preflight.
pub(super) fn refusal_cause(limit: u64) -> &'static str {
    #[cfg(feature = "switch-test-faults")]
    if super::super::switch::payload::test_scratch_limit() == Some(limit) {
        return "the scratch limit configured for testing is too small for this rebase";
    }
    match ACTIVE.get() {
        Some(Policy::Cap(cap)) if cap == limit => {
            "the configured brit.rebase.maxJournalBytes is too small for this rebase"
        }
        Some(_) => "the journal filesystem has too little available space for this rebase",
        None => "the selected journal limit is too small for this rebase",
    }
}

pub(crate) fn growth_limit(root: &Path, live: u64) -> Option<Result<u64>> {
    ACTIVE.get().map(|policy| policy.limit(root, live))
}

pub(super) fn limit(repo: &gix::Repository, live: u64) -> Result<u64> {
    ACTIVE
        .get()
        .unwrap_or_else(|| Policy::read(repo))
        .limit(repo.git_dir(), live)
}
