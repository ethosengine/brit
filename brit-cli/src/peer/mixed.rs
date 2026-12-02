//! Read-only views of the consumer's Git selection and its locally attached worktrees.
use super::{attached, checkout, inspect, last_check};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

#[derive(Default)]
struct Link {
    commit: Option<gix::ObjectId>,
    index: [Option<gix::ObjectId>; 4],
    modes: [Option<u32>; 4],
    hint: bool,
}

fn selections(root: &Path) -> Result<BTreeMap<PathBuf, Link>> {
    let repo = gix::open(root)?;
    let mut links = BTreeMap::<PathBuf, Link>::new();
    let tree = repo.head_tree_id_or_empty()?.object()?.try_into_tree()?;
    for entry in tree.traverse().breadthfirst.files()? {
        if entry.mode.is_commit() {
            links
                .entry(gix::path::from_bstring(entry.filepath)?)
                .or_default()
                .commit = Some(entry.oid);
        }
    }
    let index = repo.index_or_empty()?;
    for entry in index.entries().iter().filter(|e| e.mode.is_submodule()) {
        let path = gix::path::from_bstr(entry.path(&index))?.into_owned();
        links.entry(path).or_default();
    }
    use gix::index::entry::Stage;
    for (path, link) in &mut links {
        let bytes = gix::path::into_bstr(path.as_path())?;
        for stage in [Stage::Unconflicted, Stage::Base, Stage::Ours, Stage::Theirs] {
            if let Some(entry) = index.entry_by_path_and_stage(&bytes, stage) {
                link.index[stage as usize] = Some(entry.id);
                link.modes[stage as usize] = Some(entry.mode.bits());
            }
        }
    }
    Ok(links)
}

fn safe_path(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

pub(super) fn validate_link(root: &Path, path: &Path) -> Result<()> {
    ensure!(
        safe_path(path) && selections(root)?.contains_key(path),
        "select an exact committed or indexed gitlink path"
    );
    Ok(())
}

fn observe_nested(root: &Path, path: &Path) -> Value {
    let nested = root.join(path);
    if !safe_path(path) || !nested.canonicalize().is_ok_and(|actual| actual == nested) {
        return json!({"available":false});
    }
    if checkout(&nested).ok().as_ref() != Some(&nested) {
        return json!({"available":false});
    }
    match inspect(&nested) {
        Ok(state) => json!({"available":true,"state":state}),
        Err(error) => json!({"available":false,"reason":error.to_string()}),
    }
}

pub(super) fn links(root: &Path, candidate: Option<&Path>, explicit: Option<&Path>) -> Result<Vec<Value>> {
    let mut links = selections(root)?;
    let repo = gix::open(root)?;
    if let Some(peer) = candidate.filter(|_| explicit.is_none()) {
        let p = gix::open(peer)?;
        let remote = p.try_find_remote("origin").transpose()?;
        if let Some(url) = remote.as_ref().and_then(|r| r.url(gix::remote::Direction::Fetch)) {
            for module in repo.submodules()?.into_iter().flatten() {
                let path = gix::path::from_bstring(module.path()?)?;
                if let Some(link) = links.get_mut(&path) {
                    link.hint = module.resolved_url().ok().as_ref() == Some(url);
                }
            }
        }
    }
    if let Some(path) = explicit {
        links.entry(path.to_owned()).or_default();
    }
    let hints = links.values().filter(|l| l.hint).count();
    let mut readings = Vec::new();
    for (path, link) in links {
        let nested = observe_nested(root, &path);
        let association = if explicit == Some(&path) {
            "explicit"
        } else if !link.hint || explicit.is_some() {
            "unmapped"
        } else if hints > 1 {
            "ambiguous-origin"
        } else {
            "origin-hint"
        };
        let present = link.commit.is_some() || link.index.iter().any(Option::is_some);
        let representation = if !present {
            "peer-only"
        } else if association == "explicit" && candidate == Some(root.join(&path).as_path()) {
            "linked-nested"
        } else if matches!(association, "explicit" | "origin-hint") {
            "parallel-sibling"
        } else {
            "gitlink-only"
        };
        let stages = link.index.map(|id| id.map(|id| id.to_string()));
        let conflicted = stages[1..].iter().any(Option::is_some);
        let modes = link.modes.map(|mode| mode.map(|bits| format!("{bits:o}")));
        let staged_commit = (link.modes[0] == Some(0o160000))
            .then_some(stages[0].as_ref())
            .flatten();
        readings.push(json!({
            "path":path, "commit":link.commit.map(|id|id.to_string()), "indexCommit":staged_commit,
            "indexStages":{"base":stages[1],"ours":stages[2],"theirs":stages[3]},
            "indexModes":{"selected":modes[0],"base":modes[1],"ours":modes[2],"theirs":modes[3]},
            "conflicted":conflicted, "staged":conflicted || link.index[0]!=link.commit,
            "nested":nested, "association":association, "representation":representation
        }));
    }
    Ok(readings)
}

/// Collect associations from every visible pair without choosing between a nested and sibling binding.
pub(super) fn focus_links(focus: &Path, pairs: &[Value]) -> Result<Vec<Value>> {
    let mut inventory = links(focus, None, None)?;
    let focus = json!(focus);
    for link in &mut inventory {
        let mut associations = Vec::new();
        for pair in pairs {
            let Some(members) = pair["members"].as_array() else {
                continue;
            };
            let Some(index) = members.iter().position(|m| m["root"] == focus) else {
                continue;
            };
            if let Some(observed) = members[index]["gitlinks"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| entry["path"] == link["path"] && entry["association"] != "unmapped")
            {
                associations.push(json!({"peer":members[1-index]["root"], "peerAvailable":members[1-index]["available"], "representation":observed["representation"], "association":observed["association"]}));
            }
        }
        let representations: std::collections::BTreeSet<_> = associations
            .iter()
            .filter_map(|a| a["representation"].as_str())
            .collect();
        if let Some(representation) = representations.first() {
            link["representation"] = if representations.len() == 1 {
                json!(representation)
            } else {
                json!("mixed")
            };
        }
        link["associations"] = json!(associations);
    }
    Ok(inventory)
}

fn revisions(repo: &gix::Repository, tip: gix::ObjectId, hide: gix::ObjectId) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for commit in repo.rev_walk([tip]).with_hidden([hide]).all()? {
        ids.push(commit?.id.to_string());
    }
    Ok(ids)
}

pub(super) fn diff(repo: &Path, other: &Path, selected: Option<&Path>) -> Result<Value> {
    let (pair, file) = attached(repo, other)?;
    let states = pair.states()?;
    let mut matches = Vec::new();
    for (i, s) in states.iter().enumerate() {
        for link in links(&s.root, Some(&states[1 - i].root), pair.gitlink(i))? {
            let path = Path::new(link["path"].as_str().context("unrepresentable gitlink path")?);
            if selected.map_or(
                matches!(link["association"].as_str(), Some("explicit" | "origin-hint")),
                |p| p == path,
            ) {
                matches.push((i, link));
            }
        }
    }
    ensure!(
        matches.len() == 1,
        "select one unambiguous consumer gitlink using --gitlink"
    );
    let (i, link) = matches.pop().unwrap();
    let source = &states[1 - i];
    let objects = gix::open(&source.root)?;
    let candidate = source.commit.parse()?;
    let old = link["commit"].as_str().map(str::parse::<gix::ObjectId>).transpose()?;
    let range = match old.filter(|id| objects.find_commit(*id).is_ok()) {
        Some(old) if old != candidate && objects.is_shallow()? => json!({"available":false,"reason":"shallow-history"}),
        Some(old) => {
            let ahead = revisions(&objects, candidate, old)?;
            let behind = revisions(&objects, old, candidate)?;
            json!({"available":true,"candidateOnly":ahead,"selectedOnly":behind})
        }
        None => json!({"available":false,"missingSelectedCommit":link["commit"]}),
    };
    let evidence = last_check(&file)?
        .map(|c| -> Result<Value> {
            Ok(json!({"cid":c.receipt.cid()?,"current":c.current(&states),"receipt":c.receipt}))
        })
        .transpose()?;
    Ok(json!({"consumer":states[i].root,"candidate":source,"gitlink":link,"commits":range,"lastCheck":evidence}))
}
