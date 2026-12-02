//! Replay immutable consumer selections using only explicitly mapped local object databases.
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Component, Path, PathBuf},
    sync::atomic::AtomicBool,
};

use anyhow::{anyhow, bail, ensure, Context, Result};
use clap::Args;
use gix::{objs::Write, ObjectId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Args)]
pub(crate) struct GraphOptions {
    /// Private JSON mapping of accessible repositories, caches and allowed directed edges.
    #[arg(long)]
    scope: PathBuf,
    /// Repository name from the private scope.
    #[arg(long)]
    focus: String,
    /// Exact historical consumer commit, reachable from its locally configured accepted ref.
    #[arg(long)]
    revision: Option<String>,
    /// Maximum number of dependency hops to follow.
    #[arg(long, default_value_t = 16, value_parser = clap::value_parser!(u8).range(0..=64))]
    depth: u8,
}

#[derive(Args)]
pub(crate) struct Options {
    #[command(flatten)]
    graph: GraphOptions,
    /// Empty or previously used private snapshot directory.
    #[arg(long)]
    into: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scope {
    repositories: BTreeMap<String, Cache>,
    edges: Vec<Edge>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cache {
    cache: PathBuf,
    accepted_ref: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edge {
    from: String,
    to: String,
    path: Option<String>,
    registry: Option<String>,
    tool: Option<String>,
}

fn oid(text: &str) -> Result<ObjectId> {
    let id = ObjectId::from_hex(text.as_bytes())?;
    ensure!(
        !text.bytes().any(|b| b.is_ascii_uppercase()),
        "expected canonical full commit OID"
    );
    Ok(id)
}

fn tracked(path: &str) -> Result<&Path> {
    let path = Path::new(path);
    ensure!(
        !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_))),
        "expected repository-relative selector"
    );
    Ok(path)
}

fn declaration(tree: &gix::Tree<'_>, path: &str) -> Result<Option<Value>> {
    let Some(entry) = tree.lookup_entry_by_path(tracked(path)?)? else {
        return Ok(None);
    };
    ensure!(entry.mode().is_blob(), "selector {path} is not a regular blob");
    let blob = entry.object()?;
    ensure!(blob.data.len() <= 4 * 1024 * 1024, "selector exceeds size limit");
    Ok(Some(serde_json::from_slice(&blob.data)?))
}

fn gitlink(tree: &gix::Tree<'_>, path: &str) -> Result<Option<ObjectId>> {
    let Some(entry) = tree.lookup_entry_by_path(tracked(path)?)? else {
        return Ok(None);
    };
    ensure!(entry.mode().is_commit(), "expected a gitlink at {path}");
    Ok(Some(entry.object_id()))
}

impl Edge {
    fn selectors(&self, tree: &gix::Tree<'_>) -> Result<(Option<ObjectId>, Option<ObjectId>)> {
        let legacy = self
            .path
            .as_deref()
            .map(|path| gitlink(tree, path))
            .transpose()?
            .flatten();
        let Some(registry) = &self.registry else {
            return Ok((legacy, None));
        };
        let tool = self.tool.as_deref().context("registry edge requires tool")?;
        let Some(registry) = declaration(tree, registry)? else {
            return Ok((legacy, None));
        };
        let Some(source) = registry["tools"].get(tool).map(|v| &v["source"]) else {
            return Ok((legacy, None));
        };
        ensure!(
            source["repo"].as_str() == Some(&self.to),
            "declared identity differs from local edge binding"
        );
        let path = source["path"].as_str().context("missing declared source path")?;
        let selected = match source["kind"].as_str() {
            Some("gitlink") => gitlink(tree, path)?.context("declared release gitlink is missing")?,
            Some("peer") => {
                let release = declaration(tree, path)?.context("declared peer release file is missing")?;
                ensure!(
                    release["repo"].as_str() == Some(&self.to),
                    "release identity differs from declaration"
                );
                oid(release["commit"].as_str().context("missing peer release commit")?)?
            }
            _ => bail!("unsupported source kind"),
        };
        Ok((legacy, Some(selected)))
    }

    fn selection(&self, tree: &gix::Tree<'_>) -> Result<Option<ObjectId>> {
        let (legacy, declared) = self.selectors(tree)?;
        Self::resolve(legacy, declared)
    }

    fn resolve(legacy: Option<ObjectId>, declared: Option<ObjectId>) -> Result<Option<ObjectId>> {
        if let (Some(old), Some(selected)) = (legacy, declared) {
            ensure!(
                old == selected,
                "conflicting gitlink {old} and declared release {selected}"
            );
        }
        Ok(declared.or(legacy))
    }
}

impl Scope {
    pub(super) fn read(path: &Path) -> Result<Self> {
        let scope: Self = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(
            scope.edges.len() <= 4096 && scope.repositories.len() <= 256,
            "scope exceeds graph budget"
        );
        let mut bindings = BTreeMap::new();
        for edge in &scope.edges {
            ensure!(
                scope.repositories.contains_key(&edge.from) && scope.repositories.contains_key(&edge.to),
                "edge references an unmapped repository"
            );
            ensure!(
                edge.registry.is_some() == edge.tool.is_some() && (edge.path.is_some() || edge.registry.is_some()),
                "invalid selector binding"
            );
            for (file, tool) in edge
                .path
                .iter()
                .map(|v| (v, None))
                .chain(edge.registry.iter().map(|v| (v, edge.tool.as_ref())))
            {
                tracked(file)?;
                ensure!(
                    bindings.insert((&edge.from, file, tool), &edge.to).is_none(),
                    "ambiguous selector binding"
                );
            }
        }
        Ok(scope)
    }

    fn repo(&self, name: &str) -> Result<gix::Repository> {
        let cache = self.repositories.get(name).context("unmapped focus")?;
        ensure!(cache.cache.is_absolute(), "cache path must be absolute");
        gix::open_opts(&cache.cache, gix::open::Options::isolated().clone_without_trust())
            .map_err(|_| anyhow!("local cache unavailable"))
    }

    fn accepted_tip(&self, name: &str, focus: &gix::Repository) -> Result<(String, ObjectId)> {
        let local_target = focus.config_snapshot().string("epr.reviewTarget");
        let configured = local_target
            .as_ref()
            .map(|value| std::str::from_utf8(value))
            .transpose()?;
        let mapped = self.repositories[name].accepted_ref.as_deref();
        if let (Some(local), Some(requested)) = (configured, mapped) {
            ensure!(local == requested, "scope and local accepted target disagree");
        }
        let accepted = configured
            .or(mapped)
            .context("focus requires a locally selected accepted ref")?;
        ensure!(accepted.starts_with("refs/heads/"), "expected a local accepted branch");
        let tip = focus.find_reference(accepted)?.peel_to_commit()?.id;
        Ok((accepted.to_owned(), tip))
    }

    /// The pair is already checked for physical continuity. Resolve only edges whose
    /// two cache paths identify those checkouts. Never infer a binding from an origin URL.
    pub(super) fn pair_selections(&self, roots: &[PathBuf; 2], verified: [bool; 2]) -> Result<Value> {
        let mut names = [None, None];
        for (name, cache) in &self.repositories {
            if !cache.cache.is_absolute() {
                continue;
            }
            // An offline endpoint can still be named by its recorded absolute path.
            // Only verified endpoints may supply Git objects or current decisions.
            if let Some(i) = roots.iter().enumerate().position(|(i, root)| {
                root == &cache.cache || (verified[i] && cache.cache.canonicalize().as_ref().ok() == Some(root))
            }) {
                ensure!(
                    names[i].replace(name).is_none(),
                    "multiple scope names identify the same checkout"
                );
            }
        }
        let [Some(left), Some(right)] = names else {
            return Ok(json!({"status":"unmapped","edges":[]}));
        };
        let mut edges = Vec::new();
        for edge in self
            .edges
            .iter()
            .filter(|edge| (&edge.from == left && &edge.to == right) || (&edge.from == right && &edge.to == left))
        {
            let mut view =
                json!({"from":edge.from,"to":edge.to,"path":edge.path,"registry":edge.registry,"tool":edge.tool});
            let result = (|| -> Result<Option<ObjectId>> {
                let i = usize::from(&edge.from == right);
                ensure!(
                    verified[i],
                    "consumer checkout is unavailable or its physical identity changed"
                );
                let repo = self.repo(&edge.from)?;
                let (reference, revision) = self.accepted_tip(&edge.from, &repo)?;
                view["acceptedRef"] = json!(reference);
                view["acceptedRevision"] = json!(revision.to_string());
                let (legacy, declared) = edge.selectors(&repo.find_commit(revision)?.tree()?)?;
                view["gitlinkCommit"] = json!(legacy.map(|id| id.to_string()));
                view["declaredCommit"] = json!(declared.map(|id| id.to_string()));
                Edge::resolve(legacy, declared)
            })();
            match result {
                Ok(Some(oid)) => {
                    view["status"] = json!("selected");
                    view["releaseCommit"] = json!(oid.to_string());
                }
                Ok(None) => view["status"] = json!("undeclared"),
                Err(error) => {
                    view["status"] = json!("held");
                    view["reason"] = json!(error.to_string());
                }
            }
            edges.push(view);
        }
        Ok(json!({"status":if edges.is_empty() {"no-scoped-edge"} else {"mapped"}, "edges":edges}))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reading {
    focus: String,
    revision: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    legacy_checkouts_retained: bool,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    complete: bool,
}

fn save_progress(dir: &Path, reading: &Reading, finished: bool) -> Result<()> {
    let mut value = serde_json::to_value(reading)?;
    if !finished {
        value["complete"] = json!(false);
    }
    checkpoint(
        &dir.join("peer-materialization.json"),
        &json!({"format":"brit-peer-materialization-v2","reading":value}),
    )
}

fn traverse(options: &GraphOptions, workspace: Option<&Path>, legacy_checkouts_retained: bool) -> Result<Reading> {
    let scope = Scope::read(&options.scope)?;
    let focus = scope.repo(&options.focus)?;
    let (_, tip) = scope.accepted_tip(&options.focus, &focus)?;
    let revision = options.revision.as_deref().map(oid).transpose()?.unwrap_or(tip);
    ensure!(
        revision == tip || focus.is_ancestor(revision, tip)?,
        "historical focus is outside the accepted ref"
    );
    let mut out = Reading {
        focus: options.focus.clone(),
        revision: revision.to_string(),
        legacy_checkouts_retained,
        nodes: vec![],
        edges: vec![],
        complete: true,
    };
    let mut pending = VecDeque::from([(options.focus.clone(), revision, 0)]);
    let mut seen = BTreeSet::from([(options.focus.clone(), revision)]);
    if let Some(dir) = workspace {
        save_progress(dir, &out, false)?;
    }
    while let Some((name, id, depth)) = pending.pop_front() {
        // Names stay within the device scope. Hashing also keeps arbitrary repository
        // names out of filesystem paths (including slashes and case-folding collisions).
        let repository_key = gix::objs::compute_hash(gix::hash::Kind::Sha256, gix::objs::Kind::Blob, name.as_bytes())?;
        let checkout = format!("{repository_key}-{id}");
        let result = (|| -> Result<&str> {
            let repo = scope.repo(&name)?;
            let commit = repo.find_commit(id).with_context(|| format!("missing commit {id}"))?;
            let tree_id = commit.tree_id()?.detach();
            let status = if let Some(dir) = workspace {
                snapshot(&repo, id, dir, &checkout)?
            } else {
                verify_closure(&repo, id, tree_id, |_| Ok(()))?;
                "available"
            };
            // Read selectors only after the objects that authorize them have been verified.
            // A resumed run also trusts its verified snapshot over a changed source cache.
            let observed = workspace
                .map(|dir| {
                    gix::open_opts(
                        dir.join(&checkout),
                        gix::open::Options::isolated().clone_without_trust(),
                    )
                })
                .transpose()?;
            let tree = observed.as_ref().unwrap_or(&repo).find_commit(id)?.tree()?;
            for edge in scope.edges.iter().filter(|edge| edge.from == name) {
                match edge.selection(&tree) {
                    Ok(Some(next)) => {
                        let key = (edge.to.clone(), next);
                        let status = if seen.contains(&key) {
                            "visited"
                        } else if depth >= options.depth || seen.len() >= 256 {
                            out.complete = false;
                            "limit"
                        } else {
                            seen.insert(key.clone());
                            pending.push_back((key.0, next, depth + 1));
                            "selected"
                        };
                        out.edges.push(json!({"from":name,"fromCommit":id.to_string(),"to":edge.to,"commit":next.to_string(),"status":status}));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        out.complete = false;
                        out.edges.push(json!({"from":name,"fromCommit":id.to_string(),"to":edge.to,"status":"unresolved","reason":error.to_string()}));
                    }
                }
            }
            Ok(status)
        })();
        let mut node = json!({"repository":name,"commit":id.to_string(),"algorithm":id.kind().to_string()});
        match result {
            Ok(status) => {
                node["status"] = json!(status);
                if workspace.is_some() {
                    node["checkout"] = json!(checkout);
                }
            }
            Err(error) => {
                node["status"] = json!("unavailable");
                node["reason"] = json!(error.to_string());
                out.complete = false;
            }
        }
        out.nodes.push(node);
        if let Some(dir) = workspace {
            save_progress(dir, &out, pending.is_empty())?;
        }
    }
    Ok(out)
}

fn verify_closure(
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
fn snapshot(source: &gix::Repository, id: ObjectId, dir: &Path, checkout: &str) -> Result<&'static str> {
    let target = dir.join(checkout);
    if target.try_exists()? {
        ensure!(
            target.symlink_metadata()?.is_dir(),
            "snapshot location is not an independent directory"
        );
        let state = super::inspect(&target)?;
        ensure!(
            oid(&state.commit)? == id && !state.dirty,
            "existing snapshot changed; edits preserved"
        );
        let existing = gix::open_opts(&target, gix::open::Options::isolated().clone_without_trust())?;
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
    let tree_id = source.find_commit(id)?.tree_id()?.detach();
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
    index.write(Default::default())?;
    fs::rename(temp.path(), target)?;
    Ok("materialized")
}

fn checkpoint(path: &Path, value: &Value) -> Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(path.parent().context("missing workspace")?)?;
    serde_json::to_writer(temporary.as_file_mut(), value)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

fn report(reading: Reading) -> crate::error::Result<()> {
    crate::output::print_json(&reading)?;
    if !reading.complete {
        return Err(anyhow!("partial peer graph; inspect unresolved requirements").into());
    }
    Ok(())
}

pub(super) fn graph(options: GraphOptions) -> crate::error::Result<()> {
    report(traverse(&options, None, false)?)
}

pub(super) fn run(mut options: Options) -> crate::error::Result<()> {
    let dir = options.into;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).context("create snapshot workspace")?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(anyhow!("workspace must be a directory").into());
    }
    let record = dir.join("peer-materialization.json");
    let lock_path = dir.join(".brit-materialize");
    if !record.exists() && !lock_path.exists() && dir.read_dir()?.next().is_some() {
        return Err(anyhow!("materialization requires an empty destination").into());
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    lock.try_lock().context("another materialization holds the workspace")?;
    let prior = if record.try_exists().context("inspect previous materialization")? {
        let previous: Value =
            serde_json::from_reader(fs::File::open(&record).context("read previous materialization")?)
                .map_err(anyhow::Error::from)?;
        if !matches!(
            previous["format"].as_str(),
            Some("brit-peer-materialization-v1" | "brit-peer-materialization-v2")
        ) {
            return Err(anyhow!("destination has unrelated contents").into());
        }
        Some(previous)
    } else {
        None
    };
    if prior.is_none() && dir.read_dir().context("inspect destination")?.count() != 1 {
        return Err(anyhow!("materialization requires an empty destination").into());
    }
    let legacy = prior.as_ref().is_some_and(|p| {
        p["format"] == "brit-peer-materialization-v1" || p["reading"]["legacyCheckoutsRetained"] == true
    });
    if let Some(previous) = prior {
        let reading = &previous["reading"];
        if reading["complete"] == false && reading["focus"] == options.graph.focus && options.graph.revision.is_none() {
            options.graph.revision = reading["revision"].as_str().map(str::to_owned);
        }
    }
    report(traverse(&options.graph, Some(&dir), legacy)?)
}
