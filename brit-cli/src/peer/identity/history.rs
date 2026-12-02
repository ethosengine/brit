//! Explicit disclosure of authenticated first-parent commit payloads. No tree,
//! blob, tag, Git pack or non-first-parent commit is read into the proof.
use super::*;
use brit_epr::elohim::repository::FirstParentProof;
use std::{io::Read, path::Path};

const MAX_COMMITS: usize = 16_384;
const MAX_COMMIT: usize = 256 * 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_RECORD: usize = MAX_BYTES + MAX_COMMITS * 5 + 2048;

pub(super) fn permit(repo: &gix::Repository, head: gix::ObjectId, recipient: &str, lineage: &Lineage) -> Result<()> {
    let tree = repo.find_commit(head)?.tree()?;
    let blob = |path: &str| -> Result<Vec<u8>> {
        let entry = tree
            .lookup_entry_by_path(path)?
            .context("missing accepted metadata policy or governance anchor")?;
        ensure!(entry.mode().is_blob(), "metadata policy must be a regular file");
        let data = entry.object()?.try_into_blob()?.data.clone();
        ensure!(data.len() <= 256 * 1024, "oversized metadata policy");
        Ok(data)
    };
    let policy: Value = serde_json::from_slice(&blob(".epr-meta/review.json")?)?;
    ensure!(
        policy["version"] == 1
            && policy["firstParentMetadataRecipients"]
                .as_array()
                .is_some_and(|v| v.len() <= 64 && v.iter().any(|key| key == recipient)),
        "accepted review policy does not grant first-parent metadata to this recipient"
    );
    ensure!(
        BritCid::compute_raw(&blob(".epr-meta/collective.json")?) == lineage.node.anchor,
        "metadata grant differs from the signed governing anchor"
    );
    Ok(())
}

fn parent(raw: &[u8], expected: gix::ObjectId) -> Result<Option<gix::ObjectId>> {
    ensure!(
        raw.len() <= MAX_COMMIT && gix::objs::compute_hash(expected.kind(), gix::objs::Kind::Commit, raw)? == expected,
        "invalid or oversized commit metadata"
    );
    let commit = gix::objs::CommitRef::from_bytes(raw, expected.kind())?;
    Ok(commit
        .parents
        .first()
        .map(|id| gix::ObjectId::from_hex(id))
        .transpose()?)
}

pub(super) fn issue(
    store: &LocalObjectStore,
    lineage: &Lineage,
    branch: &str,
    recipient: &str,
    repo: &gix::Repository,
) -> Result<BritCid> {
    let head = git_oid(
        lineage
            .node
            .heads
            .get(branch)
            .context("metadata branch is not authorized")?,
    )?;
    ensure!(
        repo.find_reference(branch)?.peel_to_commit()?.id == head,
        "metadata branch moved"
    );
    permit(repo, head, recipient, lineage)?;
    let genesis = git_oid(&lineage.founding.genesis)?;
    let mut id = head;
    let mut size = 0usize;
    let mut commits = Vec::new();
    loop {
        ensure!(
            commits.len() < MAX_COMMITS,
            "first-parent metadata exceeds commit count"
        );
        let obj = repo.find_header(id)?;
        ensure!(
            obj.kind() == gix::objs::Kind::Commit && obj.size() <= MAX_COMMIT as u64,
            "invalid or oversized commit metadata"
        );
        size += usize::try_from(obj.size())?;
        ensure!(size <= MAX_BYTES, "first-parent metadata exceeds byte budget");
        let commit = repo.find_commit(id)?;
        let next = parent(&commit.data, id)?;
        commits.push(commit.data.clone().into());
        match next {
            None => {
                ensure!(id == genesis, "first-parent ancestry misses founding commit");
                break;
            }
            Some(oid) => id = oid,
        }
    }
    ensure!(
        repo.find_reference(branch)?.peel_to_commit()?.id == head,
        "metadata branch moved during disclosure"
    );
    Ok(store.put(&FirstParentProof {
        root: lineage.node.root.clone(),
        envelope: lineage.ancestors[0].clone(),
        recipient: recipient.into(),
        branch: branch.into(),
        commits,
    })?)
}

pub(super) fn verify(
    store: &Path,
    lineage: &Lineage,
    recipient: &str,
    branch: Option<&str>,
) -> Result<(BritCid, FirstParentProof)> {
    let id = lineage
        .metadata
        .as_ref()
        .context("no addressed commit metadata grant")?;
    record_id(id)?;
    let mut bytes = Vec::new();
    fs::File::open(store.join(id.to_string()))?
        .take((MAX_RECORD + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_RECORD && BritCid::compute(&bytes) == *id,
        "invalid or oversized commit metadata proof"
    );
    let proof: FirstParentProof = FirstParentProof::from_bytes(&bytes)?;
    ensure!(
        proof.compute_cid()? == *id
            && proof.root == lineage.node.root
            && proof.envelope == lineage.ancestors[0]
            && proof.recipient == recipient
            && branch.is_none_or(|b| b == proof.branch),
        "commit metadata grant scope differs"
    );
    ensure!(
        !proof.commits.is_empty() && proof.commits.len() <= MAX_COMMITS,
        "invalid first-parent metadata count"
    );
    let mut expected = Some(git_oid(
        lineage
            .node
            .heads
            .get(&proof.branch)
            .context("metadata branch is not authorized")?,
    )?);
    let genesis = git_oid(&lineage.founding.genesis)?;
    let mut size = 0;
    for raw in &proof.commits {
        let oid = expected.context("trailing commit metadata")?;
        size += raw.len();
        ensure!(size <= MAX_BYTES, "first-parent metadata exceeds byte budget");
        expected = parent(raw, oid)?;
        ensure!(
            expected.is_some() || oid == genesis,
            "first-parent ancestry misses founding commit"
        );
    }
    ensure!(expected.is_none(), "incomplete first-parent ancestry");
    Ok((id.clone(), proof))
}
