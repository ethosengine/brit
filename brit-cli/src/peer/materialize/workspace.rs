//! Device-private object recovery and atomic checkout layout.
use super::{checkpoint, digest, oid, Scope};
use anyhow::{ensure, Context, Result};
use gix::{objs::Write, ObjectId};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

pub(super) fn local_snapshot(
    scope: &Scope,
    name: &str,
    id: ObjectId,
    dir: &Path,
    checkout: &str,
) -> Result<(gix::Repository, &'static str)> {
    let cache = &scope.repositories[name];
    ensure!(cache.cache.is_absolute(), "cache path must be absolute");
    let live = cache.cache.try_exists()?.then(|| scope.repo(name)).transpose()?;
    if let Some(root) = &cache.repo_cid {
        let bindings = dir.join("observed-identities");
        let subject = json!({"cache":cache.cache,"repository":name,"repoCid":root,"revision":id.to_string()});
        let receipt = bindings.join(digest(&serde_json::to_vec(&subject)?)?);
        if let Some(repo) = &live {
            repo.find_commit(id)
                .with_context(|| format!("missing scoped commit {id}"))?;
            fs::create_dir_all(bindings)?;
            checkpoint(&receipt, &subject)?;
        } else {
            let saved: Value = serde_json::from_slice(
                &fs::read(receipt).context("offline revision lacks a prior scoped identity observation")?,
            )?;
            ensure!(saved == subject, "historical repository identity mismatch");
        }
    }
    let target = dir.join(checkout);
    let open = |path: &Path| gix::open_opts(path, gix::open::Options::isolated().clone_without_trust());
    if target.try_exists()? {
        let repo = open(&target)?;
        let status = snapshot(&repo, id, dir, &target)?;
        return Ok((repo, status));
    }
    // A retained loose blob may complete a partially available source closure.
    // This read-only overlay is discarded before the independent checkout is returned.
    let temp = tempfile::tempdir_in(dir)?;
    let overlay = gix::ThreadSafeRepository::init_opts(
        temp.path(),
        gix::create::Kind::Bare,
        gix::create::Options {
            object_hash: Some(id.kind()),
            ..Default::default()
        },
        gix::open::Options::isolated().clone_without_trust(),
    )?
    .to_thread_local();
    let pool = dir.join("object-pool").join(id.kind().to_string());
    let mut alternates = Vec::new();
    for path in live.iter().map(|repo| repo.common_dir().join("objects")).chain([pool]) {
        if path.try_exists()? {
            let path = path.canonicalize()?;
            let bytes = gix::path::into_bstr(&path)?;
            ensure!(
                !bytes.contains(&b'\n') && !bytes.contains(&b'\r'),
                "alternate path contains a line break"
            );
            alternates.extend_from_slice(&bytes);
            alternates.push(b'\n');
        }
    }
    fs::write(overlay.git_dir().join("objects/info/alternates"), alternates)?;
    let overlay = open(temp.path())?;
    let status = snapshot(&overlay, id, dir, &target)?;
    Ok((open(&target)?, status))
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Mount {
    pub(super) parent: String,
    pub(super) path: PathBuf,
    pub(super) child: String,
    pub(super) id: String,
}

pub(super) fn build_layout(dir: &Path, focus: &str, revision: ObjectId, mounts: &[Mount]) -> Result<PathBuf> {
    ensure!(
        !mounts
            .windows(2)
            .any(|m| m[0].parent == m[1].parent && m[0].path == m[1].path),
        "ambiguous repository binding for a nested checkout"
    );
    let key = digest(&serde_json::to_vec(&(focus, mounts))?)?;
    let name = PathBuf::from(format!("build-{key}"));
    let target = dir.join(&name);
    let fresh = !target.try_exists()?;
    let scratch = tempfile::tempdir_in(dir)?;
    let root = if fresh {
        scratch.path().join("root")
    } else {
        target.clone()
    };
    let mut pending = VecDeque::from([(focus.to_string(), revision, root.clone())]);
    let mut placements = 1;
    while let Some((checkout, id, location)) = pending.pop_front() {
        let source = gix::open_opts(
            dir.join(&checkout),
            gix::open::Options::isolated().clone_without_trust(),
        )?;
        if fresh && location.exists() {
            // In a freshly staged tree, checkout may create the gitlink's empty directory.
            ensure!(
                location.symlink_metadata()?.is_dir(),
                "gitlink placeholder must be a directory"
            );
            fs::remove_dir(&location).context("gitlink placement clashes with populated content")?;
        } else if !fresh {
            ensure!(
                location
                    .join(".git")
                    .symlink_metadata()
                    .is_ok_and(|entry| entry.is_dir()),
                "existing build layout changed; edits preserved"
            );
        }
        snapshot(&source, id, dir, &location)?;
        if !fresh {
            // Git regards a separately initialized, aligned gitlink as clean. That
            // alone cannot prove it belongs in this particular scoped build layout.
            let index = source.index()?;
            for entry in index
                .entries()
                .iter()
                .filter(|entry| entry.mode == gix::index::entry::Mode::COMMIT)
            {
                let path = gix::path::from_bstr(entry.path(&index))?;
                if !mounts
                    .iter()
                    .any(|mount| mount.parent == checkout && mount.path == path)
                {
                    let nested = gix::fs::symlink::validate_relative_path(&location, &path)?;
                    ensure!(
                        !nested.try_exists()? || nested.read_dir()?.next().is_none(),
                        "a gitlink outside this build scope contains files; edits preserved"
                    );
                }
            }
        }
        for mount in mounts.iter().filter(|mount| mount.parent == checkout) {
            placements += 1;
            ensure!(placements <= 256, "nested build layout exceeds 256 placements");
            gix::fs::symlink::validate_relative_path(&location, &mount.path)?;
            pending.push_back((mount.child.clone(), oid(&mount.id)?, location.join(&mount.path)));
        }
    }
    if fresh {
        fs::rename(root, target)?;
    }
    Ok(name)
}

pub(super) fn verify_closure(
    repo: &gix::Repository,
    id: ObjectId,
    tree_id: ObjectId,
    mut visit: impl FnMut(&gix::Object<'_>) -> Result<()>,
) -> Result<()> {
    let mut pending = vec![id, tree_id];
    let mut seen = BTreeSet::new();
    while let Some(next) = pending.pop() {
        if !seen.insert(next) {
            continue;
        }
        let object = repo
            .find_object(next)
            .with_context(|| format!("missing object {next}"))?;
        ensure!(
            gix::objs::compute_hash(next.kind(), object.kind, &object.data)? == next,
            "object verification failed for {next}"
        );
        visit(&object)?;
        if object.kind == gix::objs::Kind::Tree {
            for entry in object.try_into_tree()?.iter() {
                let entry = entry?;
                if !entry.mode().is_commit() {
                    pending.push(entry.object_id());
                }
            }
        }
    }
    Ok(())
}

fn link_or_copy(source: &Path, dest: &Path) -> Result<()> {
    if fs::hard_link(source, dest).is_err() {
        // Filesystems without hard links still support independent snapshots.
        let mut out = fs::File::create_new(dest)?;
        std::io::copy(&mut fs::File::open(source)?, &mut out)?;
    }
    Ok(())
}

/// Copy the commit and its tree closure. A gitlink is a separate scope decision;
/// parents and unrelated refs are outside an isolated release snapshot.
fn snapshot(source: &gix::Repository, id: ObjectId, dir: &Path, target: &Path) -> Result<&'static str> {
    if target.try_exists()? {
        ensure!(
            target.symlink_metadata()?.is_dir(),
            "snapshot location is not an independent directory"
        );
        let state = super::super::inspect(target)?;
        ensure!(
            oid(&state.commit)? == id && !state.dirty,
            "existing snapshot changed; edits preserved"
        );
        let existing = gix::open_opts(target, gix::open::Options::isolated().clone_without_trust())?;
        verify_closure(&existing, id, existing.find_commit(id)?.tree_id()?.detach(), |_| Ok(()))?;
        return Ok("reused");
    }
    let temp = tempfile::Builder::new().prefix(".snapshot-").tempdir_in(dir)?;
    let repo = gix::ThreadSafeRepository::init_opts(
        temp.path(),
        gix::create::Kind::WithWorktree,
        gix::create::Options {
            object_hash: Some(id.kind()),
            ..Default::default()
        },
        gix::open::Options::isolated().clone_without_trust(),
    )?
    .to_thread_local();
    let tree_id = source
        .find_commit(id)
        .with_context(|| format!("missing commit {id}"))?
        .tree_id()?
        .detach();
    verify_closure(source, id, tree_id, |object| {
        // Independent shallow repositories share immutable loose-object inodes.
        // A checkout remains portable without access to another repository's refs or objects.
        let hex = object.id.to_string();
        let object_dir = repo.git_dir().join("objects").join(&hex[..2]);
        let pool_dir = dir
            .join("object-pool")
            .join(object.id.kind().to_string())
            .join(&hex[..2]);
        fs::create_dir_all(&pool_dir)?;
        let cached = pool_dir.join(&hex[2..]);
        let loose = object_dir.join(&hex[2..]);
        if cached.try_exists()? {
            fs::create_dir_all(object_dir)?;
            link_or_copy(&cached, &loose)?;
            let stored = repo.find_object(object.id)?;
            ensure!(
                stored.kind == object.kind && stored.data == object.data,
                "cached object differs at {}",
                object.id
            );
        } else {
            ensure!(
                repo.objects.write_buf(object.kind, &object.data)? == object.id,
                "object verification failed"
            );
            link_or_copy(&loose, &cached)?;
        }
        Ok(())
    })?;
    fs::write(repo.git_dir().join("HEAD"), format!("{id}\n"))?;
    fs::write(repo.git_dir().join("shallow"), format!("{id}\n"))?;
    let mut index = repo.index_from_tree(&tree_id)?;
    let mut opts = repo.checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)?;
    opts.destination_is_initially_empty = true;
    opts.thread_limit = Some(1);
    let outcome = gix::worktree::state::checkout::bounded::checkout(
        &mut index,
        temp.path(),
        &repo.objects,
        opts,
        &gix::utils::stream::Budget::new(temp.path())?,
        &AtomicBool::new(false),
    )?;
    ensure!(
        outcome.errors.is_empty()
            && outcome.collisions.is_empty()
            && outcome.delayed_paths_unprocessed.is_empty()
            && outcome.delayed_paths_unknown.is_empty(),
        "checkout could not reproduce every selected file"
    );
    index.write(Default::default(), Default::default())?;
    fs::rename(temp.path(), target)?;
    Ok("materialized")
}
