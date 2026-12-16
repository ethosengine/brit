//! Portable repository records and private, physically scoped checkout enrollment.
mod history;
use anyhow::{ensure, Context, Result};
use brit_epr::{
    attestation::EnvelopeNote,
    elohim::repository::{Fork, Founding, FoundingKind, GitCommit, RepoContentNode, RepositoryInvitation},
    engine::signing::{ed25519_multikey_of_agent_id, AgentKey},
    BritCid, ContentNode, LocalObjectStore, NodeSeed,
};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, io::Write, path::PathBuf};

#[derive(Args)]
pub(crate) struct Arrival {
    /// Local copy of a holder's content-addressed records. No checkout is required.
    #[arg(long)]
    store: PathBuf,
    /// Invitation CID obtained through an addressed channel.
    #[arg(long)]
    invitation: BritCid,
    /// Original steward public key learned independently of the holder.
    #[arg(long)]
    trust_founder: String,
    /// The requested stable repository CID, pinned independently of this holder.
    #[arg(long)]
    expect_root: BritCid,
    #[arg(long)]
    recipient_key: PathBuf,
    /// Verify explicitly granted raw Git first-parent commit metadata.
    #[arg(long)]
    include_commit_metadata: bool,
}
#[derive(Args)]
pub(crate) struct Resolve {
    /// Pinned founding record CID.
    repo_epr: BritCid,
    /// CID of the separately delivered invitation.
    #[arg(long)]
    from: BritCid,
    /// Records from a permitted holder or transport, available locally.
    #[arg(long)]
    store: PathBuf,
    #[arg(long)]
    trust_founder: String,
    #[arg(long)]
    recipient_key: PathBuf,
    /// Verify explicitly granted raw Git first-parent commit metadata.
    #[arg(long)]
    include_commit_metadata: bool,
}
pub(super) fn addressed(command: Resolve) -> crate::error::Result<()> {
    run(Command::Resolve(Arrival {
        store: command.store,
        invitation: command.from,
        trust_founder: command.trust_founder,
        expect_root: command.repo_epr,
        recipient_key: command.recipient_key,
        include_commit_metadata: command.include_commit_metadata,
    }))
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Show a signing key's public identifier. --create makes a new private key.
    Key {
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        create: bool,
    },
    /// Address an immutable founding. A fork requires a parent CID and a fresh explicit nonce.
    Found {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        key: PathBuf,
        /// sha1:OID or sha256:OID of the founding Git commit.
        #[arg(long)]
        genesis: String,
        #[arg(long, requires = "fork_nonce")]
        parent: Option<BritCid>,
        #[arg(long, requires = "parent")]
        fork_nonce: Option<uuid::Uuid>,
    },
    /// Sign a repository envelope. The previous envelope appoints the next signer.
    Envelope {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        root: BritCid,
        #[arg(long)]
        previous: Option<BritCid>,
        #[arg(long)]
        title: String,
        /// JSON NodeSeed whose repo is the stable root CID.
        #[arg(long)]
        seed: PathBuf,
        #[arg(long)]
        anchor: BritCid,
        /// Authorized full branch and tagged commit, e.g. refs/heads/main=sha1:OID.
        #[arg(long, required = true)]
        head: Vec<String>,
        #[arg(long)]
        next_steward: Option<String>,
    },
    /// Sign a reading invitation to a recipient public key for one exact envelope.
    Invite {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        envelope: BritCid,
        #[arg(long)]
        to: String,
        /// Explicitly grant first-parent commit metadata on this branch to this recipient.
        #[arg(long, requires = "history_repo")]
        commit_metadata_for: Option<String>,
        /// Publisher checkout whose accepted review policy authorizes this metadata grant.
        #[arg(long, requires = "commit_metadata_for")]
        history_repo: Option<PathBuf>,
    },
    /// List only the records the inviting steward authorized for this recipient and root.
    Disclosure {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        invitation: BritCid,
        #[arg(long)]
        expect_root: BritCid,
        #[arg(long)]
        trust_founder: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        key: PathBuf,
        /// Recheck the exact signed branch and current metadata grant in the publisher checkout.
        #[arg(long, requires = "include_commit_metadata")]
        history_repo: Option<PathBuf>,
        /// Include the invitation's expressly granted commit metadata in this delivery.
        #[arg(long, requires = "history_repo")]
        include_commit_metadata: bool,
    },
    /// Resolve an addressed invitation entirely from the holder's records.
    Resolve(Arrival),
    /// Enroll this independently verified physical checkout for the addressed root.
    Bind {
        #[command(flatten)]
        arrival: Arrival,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// One signed branch to verify in the local repository.
        #[arg(long)]
        branch: String,
    },
    /// Re-open this checkout's stored enrollment and verified repository identity.
    Show {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Find a previously signed head on this branch in the enrolled lineage.
        #[arg(long, requires = "at_revision")]
        at_branch: Option<String>,
        /// Full historical Git object ID whose signed governance anchor is wanted.
        #[arg(long, requires = "at_branch")]
        at_revision: Option<String>,
    },
}

fn key_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 64
            && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            && ed25519_multikey_of_agent_id(id).is_some(),
        "invalid steward or recipient public key"
    );
    Ok(())
}
fn record_id(id: &BritCid) -> Result<()> {
    let c = id.as_cid();
    ensure!(
        c.codec() == 0x71 && c.hash().code() == 0x12 && c.hash().digest().len() == 32,
        "expected DAG-CBOR SHA-256 record CID"
    );
    Ok(())
}
fn anchor_id(id: &BritCid) -> Result<()> {
    let c = id.as_cid();
    ensure!(
        matches!(c.codec(), 0x55 | 0x71) && c.hash().code() == 0x12 && c.hash().digest().len() == 32,
        "expected governance record or raw SHA-256 citation CID"
    );
    Ok(())
}
pub(crate) fn found(
    store: &LocalObjectStore,
    original_steward: String,
    genesis: GitCommit,
    fork: Option<Fork>,
) -> Result<BritCid> {
    Ok(store.put(&Founding {
        kind: FoundingKind::Repository,
        original_steward,
        genesis,
        fork,
    })?)
}

fn git_oid(tag: &GitCommit) -> Result<gix::ObjectId> {
    let id: gix::ObjectId = tag.oid.parse()?;
    ensure!(
        tag.algorithm == id.kind().to_string() && !tag.oid.bytes().any(|c| c.is_ascii_uppercase()) && !id.is_null(),
        "noncanonical Git object id or algorithm mismatch"
    );
    Ok(id)
}
fn tagged(s: &str) -> Result<GitCommit> {
    let (algorithm, oid) = s.split_once(':').context("use algorithm:full-oid")?;
    let tag = GitCommit {
        algorithm: algorithm.into(),
        oid: oid.into(),
    };
    git_oid(&tag)?;
    Ok(tag)
}
fn branch_name(s: &str) -> Result<()> {
    ensure!(s.starts_with("refs/heads/"), "expected full branch name");
    gix::refs::FullName::try_from(s)?;
    Ok(())
}
fn read_record<T: ContentNode>(store: &LocalObjectStore, id: &BritCid, copy: Option<&LocalObjectStore>) -> Result<T> {
    record_id(id)?;
    let value: T = store.get(id)?;
    ensure!(
        value.compute_cid()? == *id,
        "record is not the canonical encoding of this type"
    );
    if let Some(dest) = copy {
        ensure!(dest.put(&value)? == *id, "copy changed record");
    }
    Ok(value)
}

struct Lineage {
    node: RepoContentNode,
    founding: Founding,
    selected_seed: NodeSeed,
    seeds: Vec<BritCid>,
    metadata: Option<BritCid>,
    ancestors: Vec<BritCid>,
}
fn lineage(store: &LocalObjectStore, leaf: &BritCid, copy: Option<&LocalObjectStore>) -> Result<Lineage> {
    let mut next = Some(leaf.clone());
    let mut notes = Vec::new();
    let mut selected_seed = None;
    while let Some(id) = next.take() {
        ensure!(notes.len() < 256, "repository lineage exceeds 256 envelopes");
        let note: EnvelopeNote<RepoContentNode> = read_record(store, &id, copy)?;
        ensure!(note.verify()?, "invalid repository envelope signature");
        let body = note.body;
        key_id(&body.next_steward)?;
        anchor_id(&body.anchor)?;
        ensure!(
            !body.title.is_empty() && !body.heads.is_empty(),
            "missing title or authorized head"
        );
        for (name, head) in &body.heads {
            branch_name(name)?;
            git_oid(head)?;
        }
        let seed: NodeSeed = read_record(store, &body.seed, copy)?;
        ensure!(
            seed.epr_meta_version == 1 && seed.repo == body.root.to_string(),
            "NodeSeed addresses a different repository or unsupported version"
        );
        if selected_seed.is_none() {
            selected_seed = Some(seed);
        }
        next.clone_from(&body.previous);
        notes.push((id, body));
    }
    let first = &notes.last().context("empty lineage")?.1;
    let founding: Founding = read_record(store, &first.root, copy)?;
    git_oid(&founding.genesis)?;
    key_id(&founding.original_steward)?;
    if let Some(fork) = &founding.fork {
        record_id(&fork.parent)?;
        let nonce = uuid::Uuid::parse_str(&fork.nonce)?;
        ensure!(!nonce.is_nil() && nonce.to_string() == fork.nonce, "invalid fork nonce");
    }
    let mut allowed = &founding.original_steward;
    for (_, body) in notes.iter().rev() {
        ensure!(
            body.root == first.root && &body.steward == allowed,
            "repository root or steward succession changed without authority"
        );
        ensure!(
            body.heads.values().all(|h| h.algorithm == founding.genesis.algorithm),
            "head uses a different Git algorithm"
        );
        allowed = &body.next_steward;
    }
    Ok(Lineage {
        node: notes[0].1.clone(),
        founding,
        metadata: None,
        selected_seed: selected_seed.context("missing repository seed")?,
        seeds: notes.iter().map(|(_, node)| node.seed.clone()).collect(),
        ancestors: notes.into_iter().map(|(id, _)| id).collect(),
    })
}
fn resolve(
    store: &LocalObjectStore,
    invitation: &BritCid,
    trust: &str,
    recipient: &str,
    copy: Option<&LocalObjectStore>,
) -> Result<Lineage> {
    let note: EnvelopeNote<RepositoryInvitation> = read_record(store, invitation, copy)?;
    ensure!(
        note.verify()? && note.body.recipient == recipient,
        "invalid or differently addressed invitation"
    );
    let mut repo = lineage(store, &note.body.envelope, copy)?;
    repo.metadata = note.body.commit_metadata;
    ensure!(
        repo.founding.original_steward == trust
            && repo.node.root == note.body.root
            && repo.node.next_steward == note.body.steward,
        "invitation does not descend from the trusted founder and authorized steward"
    );
    Ok(repo)
}
impl Lineage {
    fn view(&self) -> Value {
        json!({"root":self.node.root.to_string(),"envelope":self.ancestors[0].to_string(),"genesis":self.founding.genesis,"founder":self.founding.original_steward,"title":self.node.title,"steward":self.node.next_steward,"seed":self.node.seed.to_string(),"anchor":self.node.anchor.to_string(),"heads":self.node.heads,"pinned":true,"imports":self.selected_seed.imports,"exports":self.selected_seed.exports})
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrollment {
    physical: String,
    founder: String,
    recipient: String,
    invitation: BritCid,
}
fn enrollment_path(repo: &gix::Repository) -> PathBuf {
    repo.git_dir().join("brit").join("peer-repository.json")
}
fn enrolled(repo: &gix::Repository) -> Result<Option<Lineage>> {
    let file = match fs::File::open(enrollment_path(repo)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let enrollment: Enrollment = serde_json::from_reader(file)?;
    let root = repo
        .workdir()
        .context("expected a bound working tree")?
        .canonicalize()?;
    ensure!(
        enrollment.physical == super::binding::physical_token(&root, false)?,
        "physical checkout identity changed"
    );
    Ok(Some(resolve(
        &LocalObjectStore::for_git_dir(repo.git_dir()),
        &enrollment.invitation,
        &enrollment.founder,
        &enrollment.recipient,
        None,
    )?))
}
pub(super) fn bound_reading(repo: &gix::Repository) -> Result<Option<Value>> {
    Ok(enrolled(repo)?.map(|r| r.view()))
}
pub(super) fn bound_root(repo: &gix::Repository) -> Result<Option<String>> {
    Ok(enrolled(repo)?.map(|r| r.node.root.to_string()))
}

pub(super) fn run(cmd: Command) -> crate::error::Result<()> {
    crate::output::print_json(&execute(cmd)?)
}
fn execute(cmd: Command) -> Result<Value> {
    match cmd {
        Command::Key { key, create } => {
            let key = if create {
                AgentKey::generate(&key)?
            } else {
                AgentKey::load(&key)?
            };
            Ok(json!({"publicKey":key.agent_id()}))
        }
        Command::Found {
            store,
            key,
            genesis,
            parent,
            fork_nonce,
        } => {
            let founder = AgentKey::load(&key)?.agent_id();
            let fork = parent
                .zip(fork_nonce)
                .map(|(parent, nonce)| -> Result<Fork> {
                    record_id(&parent)?;
                    ensure!(!nonce.is_nil(), "empty fork nonce");
                    Ok(Fork {
                        parent,
                        nonce: nonce.to_string(),
                    })
                })
                .transpose()?;
            let genesis = tagged(&genesis)?;
            let root = found(&LocalObjectStore::new(store), founder.clone(), genesis, fork)?;
            Ok(json!({"root":root.to_string(),"founder":founder}))
        }
        Command::Envelope {
            store,
            key,
            root,
            previous,
            title,
            seed,
            anchor,
            head,
            next_steward,
        } => {
            let store = LocalObjectStore::new(store);
            let key = AgentKey::load(&key)?;
            let founding: Founding = read_record(&store, &root, None)?;
            let allowed = if let Some(id) = &previous {
                let prev = lineage(&store, id, None)?;
                ensure!(prev.node.root == root, "previous envelope names another root");
                prev.node.next_steward
            } else {
                founding.original_steward
            };
            ensure!(key.agent_id() == allowed, "key is not the authorized steward");
            let next_steward = next_steward.unwrap_or_else(|| key.agent_id());
            key_id(&next_steward)?;
            let seed: NodeSeed = serde_json::from_reader(fs::File::open(seed)?)?;
            ensure!(
                seed.repo == root.to_string() && seed.epr_meta_version == 1,
                "NodeSeed must address this repository"
            );
            ensure!(!title.is_empty(), "missing repository title");
            anchor_id(&anchor)?;
            let mut heads = BTreeMap::new();
            for item in head {
                let (name, id) = item.split_once('=').context("expected refs/heads/name=algorithm:oid")?;
                branch_name(name)?;
                let tag = tagged(id)?;
                ensure!(
                    tag.algorithm == founding.genesis.algorithm,
                    "head uses a different Git algorithm"
                );
                ensure!(heads.insert(name.to_owned(), tag).is_none(), "duplicate head");
            }
            let body = RepoContentNode {
                root: root.clone(),
                previous,
                steward: key.agent_id(),
                next_steward,
                title,
                seed: store.put(&seed)?,
                anchor,
                heads,
            };
            let envelope = store.put(&EnvelopeNote::sign(body, &key)?)?;
            Ok(json!({"root":root.to_string(),"envelope":envelope.to_string()}))
        }
        Command::Invite {
            store,
            key,
            envelope,
            to,
            commit_metadata_for,
            history_repo,
        } => {
            let store = LocalObjectStore::new(store);
            let repo = lineage(&store, &envelope, None)?;
            let key = AgentKey::load(&key)?;
            key_id(&to)?;
            ensure!(
                key.agent_id() == repo.node.next_steward,
                "key is not authorized to invite"
            );
            let commit_metadata = commit_metadata_for
                .zip(history_repo)
                .map(|(branch, path)| history::issue(&store, &repo, &branch, &to, &gix::open(super::checkout(&path)?)?))
                .transpose()?;
            let invitation = store.put(&EnvelopeNote::sign(
                RepositoryInvitation {
                    commit_metadata,
                    root: repo.node.root,
                    envelope,
                    steward: key.agent_id(),
                    recipient: to,
                },
                &key,
            )?)?;
            Ok(json!({"invitation":invitation.to_string()}))
        }
        Command::Disclosure {
            store,
            invitation,
            expect_root,
            trust_founder,
            to,
            key,
            include_commit_metadata,
            history_repo,
        } => {
            let verified = resolve(
                &LocalObjectStore::new(store.clone()),
                &invitation,
                &trust_founder,
                &to,
                None,
            )?;
            ensure!(verified.node.root == expect_root, "unexpected repository root");
            ensure!(
                verified.node.next_steward == AgentKey::load(&key)?.agent_id(),
                "only the inviting steward may disclose"
            );
            let metadata = if include_commit_metadata {
                let (id, proof) = history::verify(&store, &verified, &to, None)?;
                let repo = gix::open(super::checkout(
                    &history_repo.context("metadata disclosure needs publisher checkout")?,
                )?)?;
                let head = git_oid(
                    verified
                        .node
                        .heads
                        .get(&proof.branch)
                        .context("unsigned metadata head")?,
                )?;
                ensure!(
                    repo.find_reference(proof.branch.as_str())?.peel_to_commit()?.id == head,
                    "publisher accepted branch moved"
                );
                history::permit(&repo, head, &to, &verified)?;
                Some(id)
            } else {
                None
            };
            let mut records = verified.ancestors;
            records.extend(metadata);
            records.extend(verified.seeds);
            records.extend([invitation, expect_root]);
            let mut records: Vec<_> = records.iter().map(ToString::to_string).collect();
            records.sort_unstable();
            records.dedup();
            Ok(json!({"records": records}))
        }
        Command::Resolve(arrival) => {
            let verified = resolve(
                &LocalObjectStore::new(arrival.store.clone()),
                &arrival.invitation,
                &arrival.trust_founder,
                &AgentKey::load(&arrival.recipient_key)?.agent_id(),
                None,
            )?;
            ensure!(
                verified.node.root == arrival.expect_root,
                "invitation addresses a different repository"
            );
            let mut view = verified.view();
            if arrival.include_commit_metadata {
                let recipient = AgentKey::load(&arrival.recipient_key)?.agent_id();
                let (id, proof) = history::verify(&arrival.store, &verified, &recipient, None)?;
                view["commitMetadata"] =
                    json!({"cid":id.to_string(),"branch":proof.branch,"commits":proof.commits.len()});
            }
            Ok(view)
        }
        Command::Show {
            repo,
            at_branch,
            at_revision,
        } => {
            let repo = gix::open(super::checkout(&repo)?)?;
            let bound = enrolled(&repo)?.context("checkout has no addressed enrollment")?;
            if let (Some(branch), Some(revision)) = (at_branch, at_revision) {
                branch_name(&branch)?;
                let store = LocalObjectStore::for_git_dir(repo.git_dir());
                for envelope in &bound.ancestors {
                    let note: EnvelopeNote<RepoContentNode> = read_record(&store, envelope, None)?;
                    if note.body.heads.get(&branch).is_some_and(|head| head.oid == revision) {
                        return Ok(
                            json!({"root":bound.node.root.to_string(), "pinned":true, "envelope":envelope.to_string(), "anchor":note.body.anchor.to_string(), "heads":note.body.heads}),
                        );
                    }
                }
                anyhow::bail!("requested accepted head has no signed predecessor in the enrolled lineage");
            }
            Ok(bound.view())
        }
        Command::Bind { arrival, repo, branch } => {
            let root = super::checkout(&repo)?;
            let repo = gix::open(&root)?;
            let dest = LocalObjectStore::for_git_dir(repo.git_dir());
            let store = LocalObjectStore::new(arrival.store.clone());
            let recipient = AgentKey::load(&arrival.recipient_key)?.agent_id();
            let verified = resolve(&store, &arrival.invitation, &arrival.trust_founder, &recipient, None)?;
            ensure!(
                verified.node.root == arrival.expect_root,
                "invitation addresses a different repository"
            );
            let head = git_oid(
                verified
                    .node
                    .heads
                    .get(&branch)
                    .context("branch is not authorized by envelope")?,
            )?;
            let actual = repo.find_reference(branch.as_str())?.peel_to_commit()?.id;
            let genesis = git_oid(&verified.founding.genesis)?;
            ensure!(actual == head, "local branch differs from signed head");
            if arrival.include_commit_metadata {
                history::verify(&arrival.store, &verified, &recipient, Some(&branch))?;
                history::permit(&repo, actual, &recipient, &verified)?;
            } else {
                ensure!(
                    repo.find_commit(genesis)?.parent_ids().next().is_none()
                        && (actual == genesis || repo.is_ancestor(genesis, actual)?),
                    "local branch does not reproduce authorized head and genesis"
                );
            }
            let path = enrollment_path(&repo);
            fs::create_dir_all(path.parent().unwrap())?;
            let mut lock = gix::lock::File::acquire_to_update_resource(
                &path,
                gix::lock::acquire::Fail::Immediately,
                None,
                Default::default(),
            )?;
            if let Some(old) = enrolled(&repo)? {
                ensure!(
                    old.node.root == verified.node.root && verified.ancestors.contains(&old.ancestors[0]),
                    "existing root differs or envelope rolls back or forks enrolled lineage"
                );
            }
            resolve(
                &store,
                &arrival.invitation,
                &arrival.trust_founder,
                &recipient,
                Some(&dest),
            )?;
            let enrollment = Enrollment {
                physical: super::binding::physical_token(&root, true)?,
                founder: arrival.trust_founder,
                recipient,
                invitation: arrival.invitation,
            };
            serde_json::to_writer(&mut lock, &enrollment)?;
            lock.flush()?;
            lock.commit()?;
            Ok(verified.view())
        }
    }
}
