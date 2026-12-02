//! Device-local checkout continuity. These identifiers never convey representation or review standing.
use super::{checkout, directory, inspect, State};
use anyhow::{ensure, Context, Result};
use brit_epr::BritCid;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
pub(super) struct Pair {
    pub(super) roots: [PathBuf; 2],
    // Records written by pre-identity clients have paths only and cannot establish continuity.
    #[serde(default)]
    identities: Option<[Identity; 2]>,
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct Identity {
    token: String,
    directory: (u64, u64),
    marker: (u64, u64),
}

fn lock(file: &Path) -> Result<gix::lock::File> {
    Ok(gix::lock::File::acquire_to_update_resource(
        file,
        gix::lock::acquire::Fail::Immediately,
        None,
        0,
    )?)
}

fn token(path: &Path) -> Result<Uuid> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && metadata.len() == 36,
        "invalid checkout identity marker"
    );
    Ok(fs::read_to_string(path)?.parse()?)
}

fn identity(root: &Path, initialize: bool) -> Result<Identity> {
    let repo = gix::open(root)?;
    ensure!(
        repo.workdir().and_then(|p| p.canonicalize().ok()).as_deref() == Some(root),
        "checkout root changed"
    );
    let path = repo.git_dir().join("brit-peer-checkout-id");
    let id = if initialize && !path.try_exists()? {
        let mut writer = lock(&path)?;
        if path.try_exists()? {
            token(&path)?
        } else {
            use std::io::Write;
            let id = Uuid::new_v4();
            write!(writer, "{id}")?;
            writer.commit()?;
            id
        }
    } else {
        token(&path).context("checkout identity unavailable")?
    };
    Ok(Identity {
        token: id.to_string(),
        directory: file_identity(root)?,
        marker: file_identity(&path)?,
    })
}

// Pin both the checkout directory and its marker, so copying either one cannot transfer history.
#[cfg(unix)]
fn file_identity(path: &Path) -> Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn file_identity(path: &Path) -> Result<(u64, u64)> {
    let info = winapi_util::file::information(winapi_util::Handle::from_path_any(path)?)?;
    Ok((info.volume_serial_number(), info.file_index()))
}

#[cfg(not(any(unix, windows)))]
fn file_identity(_: &Path) -> Result<(u64, u64)> {
    anyhow::bail!("physical checkout identity unavailable on this platform")
}

impl Pair {
    fn select(repo: &Path, peer: &Path, initialize: bool) -> Result<(Self, PathBuf)> {
        let mut roots = [checkout(repo)?, checkout(peer)?];
        roots.sort();
        ensure!(
            !roots[1].starts_with(&roots[0]),
            "peer worktrees must be independent roots"
        );
        ensure!(
            gix::open(&roots[0])?.common_dir().canonicalize()? != gix::open(&roots[1])?.common_dir().canonicalize()?,
            "two worktrees of the same repository cannot form a peer pair"
        );
        let ids = [identity(&roots[0], initialize)?, identity(&roots[1], initialize)?];
        ensure!(ids[0] != ids[1], "same checkout identity on both sides");
        let mut sorted_ids = ids.clone();
        sorted_ids.sort();
        let key = BritCid::compute_bytes(&serde_json::to_vec(&sorted_ids)?);
        Ok((
            Self {
                roots,
                identities: Some(ids),
            },
            directory()?.join(format!("{key}.json")),
        ))
    }

    fn load(file: &Path) -> Result<Self> {
        Ok(serde_json::from_reader(
            fs::File::open(file).context("attach the checkout first")?,
        )?)
    }

    pub(super) fn recognizes_focus(&self, root: &Path) -> bool {
        self.roots
            .iter()
            .position(|r| r == root)
            .and_then(|i| self.identities.as_ref().map(|ids| &ids[i]))
            .is_some_and(|expected| identity(root, false).as_ref().ok() == Some(expected))
    }

    fn verify(&self) -> Result<()> {
        let ids = self.identities.as_ref().context(
            "legacy path-only attachment; explicitly attach these checkouts to start a new evidence history",
        )?;
        for (root, expected) in self.roots.iter().zip(ids) {
            ensure!(
                identity(root, false)? == *expected,
                "checkout identity changed at {}",
                root.display()
            );
        }
        Ok(())
    }

    pub(super) fn states(&self) -> Result<[State; 2]> {
        self.verify()?;
        Ok([inspect(&self.roots[0])?, inspect(&self.roots[1])?])
    }
}

pub(super) fn attached(repo: &Path, peer: &Path) -> Result<(Pair, PathBuf)> {
    let (selected, file) = Pair::select(repo, peer, false)?;
    let stored = Pair::load(&file)?;
    ensure!(
        selected.roots.iter().all(|r| stored.roots.contains(r)),
        "use peer rebind after moving an attached checkout"
    );
    stored.verify()?;
    Ok((stored, file))
}

pub(super) fn attach(repo: &Path, peer: &Path) -> Result<Pair> {
    let (pair, file) = Pair::select(repo, peer, true)?;
    let mut dirs = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dirs, 0o700);
    dirs.recursive(true).create(directory()?)?;
    let mut writer = lock(&file)?;
    if file.try_exists()? {
        return Ok(attached(repo, peer)?.0);
    }
    pair.verify()?;
    serde_json::to_writer(&mut writer, &pair)?;
    writer.commit()?;
    Ok(pair)
}

pub(super) fn rebind(repo: &Path, old_root: &Path, new_root: &Path) -> Result<Pair> {
    let (_, file) = Pair::select(repo, new_root, false)?;
    let mut writer = lock(&file)?;
    let mut stored = Pair::load(&file)?;
    let focus = checkout(repo)?;
    let destination = checkout(new_root)?;
    let old = gix::path::normalize(std::path::absolute(old_root)?.into(), &std::env::current_dir()?)
        .context("invalid old root")?;
    ensure!(stored.recognizes_focus(&focus), "original opposite checkout required");
    let index = stored
        .roots
        .iter()
        .position(|r| *r == old && *r != focus)
        .context("old root does not identify the attached peer")?;
    ensure!(destination != old, "select the moved peer's new checkout root");
    stored.roots[index] = destination;
    stored.verify()?;
    serde_json::to_writer(&mut writer, &stored)?;
    writer.commit()?;
    Ok(stored)
}
