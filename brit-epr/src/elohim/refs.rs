//! `BritRefManager` — read/write/list git refs under `refs/notes/brit/`.
//!
//! Every read is verified. A stored record is returned only when its original bytes decode
//! strictly into the typed node (an unknown field is a decode failure), its signature verifies
//! against the node's own `agentId`, and it binds to the ref it was found under. That establishes
//! provenance — which key produced these bytes — and nothing more: brit returns no trusted,
//! admitted or standing flag. Whether that key is a recognized device, and whether its holder had
//! standing, is the reader's to decide.
//!
//! Each read is an [`Admission`]. `Held` describes a note framed in an epoch
//! or signature scheme this reader does not implement (see
//! [`crate::elohim::attestation::note`]). Held is typed all the way out ([`Lookup::Held`],
//! [`Scan::held`]); it is never folded into the invalid, and a held note confers no effect.
//! A build note with a valid signature can be misplaced if it names a different commit.
//!
//! Absence is established, never inferred: a record is absent only when git answered the lookup
//! and nothing is stored there. A git subprocess that fails is an error, not a miss.
//!
//! Every write refuses what the verified read would refuse, before publishing. It then
//! publishes only against the prior it read (`git update-ref <ref> <new> <old>`), never over
//! whatever is there by then, and is `Ok` only once what it published reads back, verified and
//! equal to what it wrote: a write acknowledgement is not evidence.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub use crate::elohim::attestation::note::HeldReason;
use crate::{
    elohim::attestation::{
        build::{BuildBody, BuildNote},
        covenant::{decode_covenant_record, CovenantClause, CovenantClauseKind, CovenantRecord},
        deploy::{DeployBody, DeployNote},
        derivation::{DerivationCheck, DerivationNote, DERIVATION_NOTE_EPOCH},
        note::{decode_note, peek_epoch, Decoded, NoteBody, VersionedNote},
        validation::{ValidationBody, ValidationNote},
    },
    engine::signing::AgentKeyError,
};

const BUILD_PREFIX: &str = "refs/notes/brit/build/";
const DEPLOY_PREFIX: &str = "refs/notes/brit/deploy/";
const VALIDATE_PREFIX: &str = "refs/notes/brit/validate/";
const COVENANT_PREFIX: &str = "refs/notes/brit/covenant/";
/// One derivation ref per device: `refs/notes/brit/devices/<encoded did>/derivation`, a commit
/// chain whose tree holds `<derivation key CID>/<note CID>`. Appends are fast-forward only.
const DEVICES_PREFIX: &str = "refs/notes/brit/devices/";

/// Where a notes write builds its new notes commit before publishing it. git builds notes commits
/// only on refs under `refs/notes/`, so the private ref lives here — outside `refs/notes/brit/`,
/// where no brit listing and no `refs/notes/brit/*` refspec sees it.
const SCRATCH_PREFIX: &str = "refs/notes/brit-tmp/";
/// Git options for every write to a scratch ref: no reflog. A scratch ref lives for one write, and
/// concurrent writers creating and deleting reflogs under one shared `logs/refs/notes/brit-tmp/`
/// directory race (one prunes the empty directory while another appends), which macOS reports as
/// `EINVAL` and which no retry here classifies.
const SCRATCH_NO_REFLOG: [&str; 2] = ["-c", "core.logAllRefUpdates=false"];
/// A scratch ref older than this was left by a writer that died; the next writer sweeps it.
const SCRATCH_TTL_SECS: u64 = 3600;
/// Publications a write attempts before it refuses.
const MAX_ATTEMPTS: u32 = 3;
/// The identity on every notes commit. Who signed a record is in the record, verified; a commit
/// field naming a signer would be an unverified identity claim beside it.
const NOTES_IDENT: (&str, &str) = ("brit", "notes@brit.invalid");

/// A verified build signature names a different commit from the note's attachment.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("signed commit {signed_commit}")]
pub struct MisplacedAttestation {
    /// The commit named in the signed build body.
    pub signed_commit: String,
}

/// The answer to a lookup at one known place.
#[derive(Debug, Clone, PartialEq)]
pub enum Lookup<T> {
    /// Git answered the lookup and no record is stored there.
    Absent,
    /// A record is stored there and failed verification; it is not returned.
    Unverifiable {
        /// Where it was found: the annotated commit for a note, the ref name for a blob ref.
        at: String,
        /// Why it was not returned.
        reason: String,
    },
    /// A record is stored there in a note epoch or signature scheme this reader does not
    /// implement. It is neither authentic nor forged here, is not returned, and confers nothing.
    Held {
        /// Where it was found.
        at: String,
        /// The frame this reader does not implement.
        reason: HeldReason,
    },
    /// The note's signature verifies, but it is attached to a different commit.
    MisplacedAttestation {
        /// The commit the note is attached to.
        at: String,
        /// The signed commitment.
        reason: MisplacedAttestation,
    },
    /// The record decodes strictly, verifies against its own signer and binds to where it was found.
    Verified(T),
}

/// The records a scan found.
#[derive(Debug, Clone, PartialEq)]
pub struct Scan<T> {
    /// `(where, node)` for each verified record the scan selected.
    pub verified: Vec<(String, T)>,
    /// `(where, reason)` for each stored record that failed verification.
    pub unverifiable: Vec<(String, String)>,
    /// `(where, reason)` for each stored record this reader holds (an epoch or scheme it does not
    /// implement). Never verified, never selected, never a reuse candidate.
    pub held: Vec<(String, HeldReason)>,
    /// `(attached commit, reason)` for each note attached to a different commit than it signed.
    pub misplaced: Vec<(String, MisplacedAttestation)>,
}

impl<T> Default for Scan<T> {
    fn default() -> Self {
        Self {
            verified: Vec::new(),
            unverifiable: Vec::new(),
            held: Vec::new(),
            misplaced: Vec::new(),
        }
    }
}

/// What the verified read decided about one stored record.
#[derive(Debug, Clone, PartialEq)]
pub enum Admission<T> {
    /// It decodes strictly, its signature verifies against the signer it names, and it binds to
    /// where it was found.
    Verified(T),
    /// It is framed in a note epoch or signature scheme this reader does not implement: neither
    /// authentic nor forged here. It confers no effect — no reuse, no standing, no index entry —
    /// and is reported apart from the invalid.
    Held {
        /// The frame this reader does not implement.
        reason: HeldReason,
    },
    /// It does not decode, its signature or key witness does not hold, or it does not bind.
    Invalid {
        /// Why it was refused.
        reason: String,
    },
    /// Its signature verifies, but the attached commit differs from the signed commit.
    MisplacedAttestation {
        /// The signed commitment.
        reason: MisplacedAttestation,
    },
}

impl<T> Admission<T> {
    /// The verified record, or a sentence saying why there is none. For write paths only, where
    /// any outcome but `Verified` refuses the write; reads keep the typed outcome.
    fn verified_or_reason(self) -> Result<T, String> {
        match self {
            Self::Verified(node) => Ok(node),
            Self::Held { reason } => Err(format!("held: {reason}")),
            Self::Invalid { reason } => Err(reason),
            Self::MisplacedAttestation { reason } => Err(format!("misplaced-attestation: {reason}")),
        }
    }

    /// Where this record goes in a [`Lookup`] at `at`.
    fn into_lookup(self, at: String) -> Lookup<T> {
        match self {
            Self::Verified(node) => Lookup::Verified(node),
            Self::Held { reason } => Lookup::Held { at, reason },
            Self::Invalid { reason } => Lookup::Unverifiable { at, reason },
            Self::MisplacedAttestation { reason } => Lookup::MisplacedAttestation { at, reason },
        }
    }
}

/// Decode `bytes` strictly as a note of kind `B` (dispatching on its epoch), verify its
/// signature against the signer it names, then check `bind` against what it attests — that it
/// belongs where it was found.
/// The callback sees the fields common to all epochs. Build ref reads also bind the signed
/// commit using the note's attachment.
///
/// The bytes are parsed as stored: never repaired, never read through a lossy UTF-8 conversion.
pub fn read_verified<B: NoteBody>(
    bytes: &[u8],
    bind: impl FnOnce(&B) -> Result<(), String>,
) -> Admission<VersionedNote<B>> {
    match decode_note::<B>(bytes) {
        Ok(Decoded::Note(note)) => admit(note, bind),
        Ok(Decoded::Held(reason)) => Admission::Held { reason },
        Err(reason) => Admission::Invalid { reason },
    }
}

/// Verify a decoded note through its own format — the frozen legacy path or the envelope path —
/// then `bind` what it attests. An epoch or scheme this reader does not implement is
/// [`Admission::Held`], never [`Admission::Invalid`], and is not bound.
pub fn admit<B: NoteBody>(
    note: VersionedNote<B>,
    bind: impl FnOnce(&B) -> Result<(), String>,
) -> Admission<VersionedNote<B>> {
    match note.verify() {
        Ok(true) => {}
        Ok(false) => {
            return Admission::Invalid {
                reason: format!("signature does not verify against agentId {:?}", note.agent_id()),
            }
        }
        Err(AgentKeyError::HeldEpoch(epoch)) => {
            return Admission::Held {
                reason: HeldReason::Epoch(epoch),
            }
        }
        Err(AgentKeyError::HeldScheme(scheme)) => {
            return Admission::Held {
                reason: HeldReason::Scheme(scheme),
            }
        }
        Err(e) => {
            return Admission::Invalid {
                reason: format!("signature does not verify: {e}"),
            }
        }
    }
    match bind(&note.body()) {
        Ok(()) => Admission::Verified(note),
        Err(reason) => Admission::Invalid { reason },
    }
}

fn bound(field: &str, stored: &str, expected: &str) -> Result<(), String> {
    if stored == expected {
        Ok(())
    } else {
        Err(format!("{field} {stored:?} does not match this ref's {expected:?}"))
    }
}

/// What a blob write expects to find before it publishes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prior {
    /// Whatever it observed there: replace it, unless it moved.
    Replace,
    /// Nothing: create only.
    Absent,
}

/// The bytes a record is stored as: its JSON value, compact (the form brit has always written).
fn record_bytes<T: serde::Serialize>(ref_name: &str, node: &T) -> Result<Vec<u8>, RefError> {
    let value = serde_json::to_value(node).map_err(RefError::Json)?;
    serde_json::to_vec(&value).map_err(|e| RefError::WouldNotVerify {
        ref_name: ref_name.to_string(),
        reason: format!("does not encode: {e}"),
    })
}

/// A write proceeds only if the verified read of its own bytes returns the node being written.
fn admissible<T: PartialEq>(ref_name: &str, node: &T, read: Result<T, String>) -> Result<(), RefError> {
    match read {
        Ok(back) if back == *node => Ok(()),
        Ok(_) => Err(RefError::WouldNotVerify {
            ref_name: ref_name.to_string(),
            reason: "does not decode back to the record given".into(),
        }),
        Err(reason) => Err(RefError::WouldNotVerify {
            ref_name: ref_name.to_string(),
            reason,
        }),
    }
}

/// Whether git declined an update because another writer holds the ref's lock file: a lost race
/// whose winner has not published yet, so the ref still reads unmoved. macOS surfaces it under
/// eight concurrent writers; it is a bounded `Concurrent` refusal, not a git failure.
fn held_by_another_writer(stderr: &str) -> bool {
    stderr.contains("cannot lock ref") && (stderr.contains("File exists") || stderr.contains(".lock'"))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// When a scratch ref named `<pid>-<unix secs>-<hex>` was created; `None` for any other name.
fn scratch_created(name: &str) -> Option<u64> {
    let mut parts = name.split('-');
    let (Some(pid), Some(secs), Some(nonce), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(pid) && !nonce.is_empty() && nonce.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| secs.parse().ok())
        .flatten()
}

/// A notes write's private ref, deleted when the write ends however it ends.
struct Scratch<'a> {
    refs: &'a BritRefManager,
    name: String,
}

impl<'a> Scratch<'a> {
    /// A fresh scratch ref holding `head` (create-only), or not yet existing when there is no
    /// head (`git notes add` then creates it with a root commit).
    fn create(refs: &'a BritRefManager, head: Option<&str>, zero: &str) -> Result<Self, RefError> {
        let scratch = Self {
            refs,
            name: format!(
                "{SCRATCH_PREFIX}{}-{}-{:08x}",
                std::process::id(),
                unix_now(),
                rand::random::<u32>()
            ),
        };
        if let Some(head) = head {
            refs.update_ref(&scratch.name, head, zero)?
                .map_err(|stderr| RefError::GitFailed(format!("update-ref {}: {stderr}", scratch.name)))?;
        }
        Ok(scratch)
    }

    /// Delete the scratch ref, `Ok` once git confirms it is gone.
    ///
    /// It may not exist (no head, and `notes add` failed). A delete takes `packed-refs.lock`,
    /// which concurrent writers' deletes hold too, so one that loses past git's own lock timeout
    /// is retried while the ref is still there. Only `show-ref`'s own "no such ref" answer
    /// (exit 1) means absent: a probe git refuses (exit 128, as in a repository of dubious
    /// ownership) is an error carrying git's message, never taken for absence.
    fn remove(&self) -> Result<(), String> {
        let git = |args: &[&str]| {
            Command::new("git")
                .args(args)
                .current_dir(&self.refs.repo_path)
                .output()
                .map_err(|e| format!("git {}: {e}", args.join(" ")))
        };
        let mut last_delete_failure = String::new();
        for attempt in 1..=SCRATCH_DELETE_ATTEMPTS {
            let delete = git(&[
                SCRATCH_NO_REFLOG[0],
                SCRATCH_NO_REFLOG[1],
                "update-ref",
                "-d",
                &self.name,
            ])?;
            if delete.status.success() {
                return Ok(());
            }
            last_delete_failure = String::from_utf8_lossy(&delete.stderr).trim().to_string();
            let probe = git(&["show-ref", "--verify", "--quiet", &self.name])?;
            match probe.status.code() {
                Some(1) => return Ok(()),
                Some(0) => {}
                _ => {
                    return Err(format!(
                        "scratch ref {} was not removed: delete failed ({last_delete_failure}) and git refused to say \
                         whether it remains: {}",
                        self.name,
                        String::from_utf8_lossy(&probe.stderr).trim()
                    ))
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(25 * u64::from(attempt)));
        }
        Err(format!(
            "scratch ref {} is still present after {SCRATCH_DELETE_ATTEMPTS} deletes: {last_delete_failure}",
            self.name
        ))
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        // Drop cannot fail the write; a ref that could not be removed is said, not hidden.
        // `sweep_scratch` removes it once it is stale.
        if let Err(reason) = self.remove() {
            crate::diagnostic::emit(format_args!(
                "warning: {reason}; it is swept once older than {SCRATCH_TTL_SECS} s"
            ));
        }
    }
}

/// Deletes of one scratch ref before `sweep_scratch` is left to remove it once stale.
const SCRATCH_DELETE_ATTEMPTS: u32 = 8;

/// Verify a build note and bind the step before checking the attachment.
fn read_build_step(bytes: &[u8], step_name: &str) -> Admission<BuildNote> {
    read_verified(bytes, |n: &BuildBody| bound("stepName", &n.step_name, step_name))
}

struct PreparedBuildNote {
    node: BuildNote,
    bytes: Vec<u8>,
}

impl PreparedBuildNote {
    fn new(ref_name: &str, step_name: &str, node: BuildNote) -> Result<Self, RefError> {
        // A note's bytes as `git notes add -m` has always stored them: the JSON, then a newline.
        let mut bytes = record_bytes(ref_name, &node)?;
        bytes.push(b'\n');
        admissible(ref_name, &node, read_build_step(&bytes, step_name).verified_or_reason())?;
        Ok(Self { node, bytes })
    }
}

fn misplaced_build(note: &BuildNote, commit: &str) -> Option<MisplacedAttestation> {
    match note {
        BuildNote::Next(note) if note.body.commit != commit => Some(MisplacedAttestation {
            signed_commit: note.body.commit.clone(),
        }),
        _ => None,
    }
}

fn read_build(bytes: &[u8], step_name: &str, commit: &str) -> Admission<BuildNote> {
    let admission = read_build_step(bytes, step_name);
    if let Admission::Verified(note) = &admission {
        if let Some(reason) = misplaced_build(note, commit) {
            return Admission::MisplacedAttestation { reason };
        }
    }
    admission
}

/// A deploy attestation: verified, and bound to the step and environment of its ref.
fn read_deploy(bytes: &[u8], step_name: &str, env: &str) -> Admission<DeployNote> {
    read_verified(bytes, |n: &DeployBody| {
        bound("stepName", &n.step_name, step_name)?;
        bound("environmentLabel", &n.environment_label, env)
    })
}

/// A validation attestation: verified, and bound to the check of its ref. The node carries no
/// step, so the step segment of the ref is the ref's own claim, not the signer's.
fn read_validation(bytes: &[u8], check_name: &str) -> Admission<ValidationNote> {
    read_verified(bytes, |n: &ValidationBody| {
        bound("checkName", &n.check_name, check_name)
    })
}

/// A tree path segment for the derivation ref: a CID's base32 or base58 text, nothing else.
fn derivation_segment(ref_name: &str, what: &str, segment: &str) -> Result<(), RefError> {
    if !segment.is_empty() && segment.len() <= 128 && segment.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Ok(());
    }
    Err(RefError::WouldNotVerify {
        ref_name: ref_name.to_string(),
        reason: format!("not a {what}: {segment:?}"),
    })
}

/// A derivation note: strict dag-cbor decode, stored bytes equal to their canonical encoding,
/// the CID recomputed over them, and the signature over the body as stored. An epoch or scheme
/// this reader does not implement is held. An unknown epoch is held before
/// checking its storage path, since its CID rules may differ.
fn read_derivation(bytes: &[u8], cid: &str) -> Admission<DerivationNote> {
    // Dispatch before checking the current frame's fields. Extensions belong
    // inside the signed body. At this epoch even an unsigned frame-level ext
    // would give the same signed body another stored identity.
    #[derive(serde::Deserialize)]
    struct Frame {
        epoch: u16,
    }
    match serde_ipld_dagcbor::from_slice::<Frame>(bytes) {
        Ok(Frame { epoch }) if epoch != DERIVATION_NOTE_EPOCH => {
            return Admission::Held {
                reason: HeldReason::Epoch(epoch),
            };
        }
        Ok(_) => {}
        Err(e) => {
            return Admission::Invalid {
                reason: format!("derivation epoch does not decode: {e}"),
            }
        }
    }
    let note: DerivationNote = match serde_ipld_dagcbor::from_slice(bytes) {
        Ok(note) => note,
        Err(e) => {
            return Admission::Invalid {
                reason: format!("derivation note does not decode: {e}"),
            }
        }
    };
    match serde_ipld_dagcbor::to_vec(&note) {
        Ok(canonical) if canonical == bytes => {}
        _ => {
            return Admission::Invalid {
                reason: "derivation note is not stored in its canonical encoding".into(),
            }
        }
    }
    let computed = match note.compute_cid() {
        Ok(computed) => computed.to_string(),
        Err(e) => {
            return Admission::Invalid {
                reason: format!("derivation note does not encode: {e}"),
            }
        }
    };
    if let Err(reason) = bound("cid", &computed, cid) {
        return Admission::Invalid { reason };
    }
    match note.check() {
        DerivationCheck::Verified { .. } => Admission::Verified(note),
        DerivationCheck::Held(reason) => Admission::Held { reason },
        DerivationCheck::Invalid => Admission::Invalid {
            reason: "derivation note signature does not verify over its body".into(),
        },
    }
}

/// A covenant record: strict decode, the clause's signature, the stored CID recomputed from the
/// whole stored clause, and the ref's session and CID segments. The session segment is the
/// clause's session in either spelling brit has written it under: escaped
/// ([`BritRefManager::session_segment`]) or, for a record written before `/` and `%` were
/// escaped, the nesting spelling ([`BritRefManager::legacy_session_segment`]).
fn read_covenant(bytes: &[u8], session_segment: &str, cid_segment: &str) -> Admission<CovenantRecord> {
    let (cid, decoded) = match decode_covenant_record(bytes) {
        Ok(record) => record,
        Err(reason) => return Admission::Invalid { reason },
    };
    let clause: CovenantClause = match decoded {
        Decoded::Note(clause) => clause,
        Decoded::Held(reason) => return Admission::Held { reason },
    };
    let computed = match clause.compute_cid() {
        Ok(computed) => computed.to_string(),
        Err(e) => {
            return Admission::Invalid {
                reason: format!("clause does not encode: {e}"),
            }
        }
    };
    match admit(clause, |c| {
        bound("cid", &cid, &computed)?;
        bound("cid", &BritRefManager::encode_segment(&cid), cid_segment)?;
        if BritRefManager::legacy_session_segment(&c.session) == session_segment {
            return Ok(());
        }
        bound("session", &BritRefManager::session_segment(&c.session), session_segment)
    }) {
        Admission::Verified(clause) => Admission::Verified(CovenantRecord { cid, clause }),
        Admission::Held { reason } => Admission::Held { reason },
        Admission::Invalid { reason } => Admission::Invalid { reason },
        Admission::MisplacedAttestation { reason } => Admission::MisplacedAttestation { reason },
    }
}

/// Called as `hook(ref_name, attempt)` before a write publishes; see [`BritRefManager::before_publish`].
type PublishHook = std::sync::Arc<dyn Fn(&str, u32) + Send + Sync>;

/// Manages git refs under `refs/notes/brit/` for attestation indexing.
pub struct BritRefManager {
    repo_path: PathBuf,
    before_publish: Option<PublishHook>,
}

impl BritRefManager {
    /// Create a new `BritRefManager` for the given repository root.
    ///
    /// Returns [`RefError::NotARepo`] if `repo_path` is not a git repository.
    pub fn new(repo_path: &Path) -> Result<Self, RefError> {
        if !repo_path.join(".git").exists() && !repo_path.join("HEAD").exists() {
            return Err(RefError::NotARepo(repo_path.display().to_string()));
        }
        Ok(Self {
            repo_path: repo_path.to_path_buf(),
            before_publish: None,
        })
    }

    /// Run `hook(ref_name, attempt)` each time a write has read the prior it expects and built
    /// what it will publish, immediately before it publishes. Nothing in brit sets it: it is the
    /// seam a test uses to lose a race deterministically, by publishing underneath the writer.
    #[doc(hidden)] // test seam: not part of the supported API
    pub fn before_publish(mut self, hook: impl Fn(&str, u32) + Send + Sync + 'static) -> Self {
        self.before_publish = Some(std::sync::Arc::new(hook));
        self
    }

    fn publishing(&self, ref_name: &str, attempt: u32) {
        if let Some(hook) = &self.before_publish {
            hook(ref_name, attempt);
        }
    }

    // --- Build refs (per-commit via git notes) ---

    fn build_ref(step_name: &str) -> String {
        format!("{BUILD_PREFIX}{}", Self::encode_segment(step_name))
    }

    /// Write a build attestation as a git note on `commit_rev`.
    ///
    /// The node must pass the read this ref gets: strict decode, signature, step binding and
    /// (from epoch 3) commit binding. An existing note with a newer epoch is refused with
    /// [`RefError::NewerEpochPresent`]. The note is published against
    /// the notes head it was built on. A race lost to a note on another commit is rebuilt on the
    /// new head (at most three publications); a race lost to a change of this commit's
    /// own note is refused with [`RefError::Concurrent`], unless that change wrote these same bytes.
    pub fn put_build_ref(&self, step_name: &str, commit_rev: &str, node: impl Into<BuildNote>) -> Result<(), RefError> {
        let ref_name = Self::build_ref(step_name);
        let prepared = PreparedBuildNote::new(&ref_name, step_name, node.into())?;
        self.put_prepared_build_ref(&ref_name, step_name, commit_rev, prepared.node.epoch(), |_| {
            Ok((prepared, ()))
        })
    }

    /// Like [`Self::put_build_ref`], with a callback to prepare the note and any associated
    /// content only after checking the epoch on the notes head used for publication.
    ///
    /// The callback receives the resolved commit ID and must return a note of the requested
    /// epoch along with a value to return after successful publication.
    pub fn put_build_ref_with<T, E: From<RefError>>(
        &self,
        step_name: &str,
        commit_rev: &str,
        writing: u16,
        prepare: impl FnOnce(&str) -> Result<(BuildNote, T), E>,
    ) -> Result<T, E> {
        let ref_name = Self::build_ref(step_name);
        self.put_prepared_build_ref(&ref_name, step_name, commit_rev, writing, |commit_id| {
            let (node, result) = prepare(commit_id)?;
            if node.epoch() != writing {
                return Err(RefError::WouldNotVerify {
                    ref_name: ref_name.clone(),
                    reason: format!("prepared epoch {} differs from requested epoch {writing}", node.epoch()),
                }
                .into());
            }
            Ok((PreparedBuildNote::new(&ref_name, step_name, node)?, result))
        })
    }

    fn put_prepared_build_ref<T, E: From<RefError>>(
        &self,
        ref_name: &str,
        step_name: &str,
        commit_rev: &str,
        writing: u16,
        prepare: impl FnOnce(&str) -> Result<(PreparedBuildNote, T), E>,
    ) -> Result<T, E> {
        let commit_id = self.resolve_rev(commit_rev)?;
        let head = self.ref_oid(ref_name)?;
        let entry = match &head {
            Some(head) => self.note_entry(head, &commit_id)?,
            None => None,
        };
        if let Some(blob) = &entry {
            let stored = self
                .cat_blobs(vec![blob.clone()])?
                .remove(0)
                .map_err(RefError::GitFailed)?;
            if let Some(existing) = peek_epoch(&stored).ok().filter(|epoch| *epoch > writing) {
                return Err(RefError::NewerEpochPresent {
                    commit_id,
                    existing,
                    writing,
                }
                .into());
            }
        }
        let (PreparedBuildNote { node, bytes }, result) = prepare(&commit_id)?;
        if let Some(reason) = misplaced_build(&node, &commit_id) {
            return Err(RefError::WouldNotVerify {
                ref_name: ref_name.to_string(),
                reason: format!("misplaced-attestation: {commit_id} {reason}"),
            }
            .into());
        }
        let read = |b: &[u8]| read_build(b, step_name, &commit_id).verified_or_reason();
        self.write_note(ref_name, &commit_id, &bytes, read, &node, (head, entry))?;
        Ok(result)
    }

    /// The build attestation noted on `commit_rev` for `step_name`.
    ///
    /// Every note binds to its step. Epoch 3 also signs the commit and must be attached to it.
    pub fn get_build_ref(&self, step_name: &str, commit_rev: &str) -> Result<Lookup<BuildNote>, RefError> {
        let commit_sha = self.resolve_rev(commit_rev)?;
        let Some((note, _)) = self
            .notes(&Self::build_ref(step_name))?
            .into_iter()
            .find(|(_, annotated)| *annotated == commit_sha)
        else {
            return Ok(Lookup::Absent);
        };
        let body = self.cat_blobs(vec![note])?.remove(0);
        Ok(match body {
            Ok(bytes) => read_build(&bytes, step_name, &commit_sha).into_lookup(commit_sha),
            Err(reason) => Lookup::Unverifiable { at: commit_sha, reason },
        })
    }

    /// List all build ref step names under `refs/notes/brit/build/`.
    pub fn list_build_refs(&self, _pattern: Option<&str>) -> Result<Vec<String>, RefError> {
        self.list_refs_under(BUILD_PREFIX)
    }

    /// Every verified build attestation under this step's notes ref whose `inputsHash` equals
    /// `inputs_hash`, as `(commit_sha, note)` in `git notes list` order. The scan also reports
    /// every unverifiable, misplaced, or held note on the ref regardless of its claimed closure.
    ///
    /// The notes are keyed by commit, but the question a gate asks is "has this exact input
    /// closure already been built?" — and that answer must not depend on which commit carried
    /// the closure. One `git notes list` plus one `git cat-file --batch` over the note objects;
    /// a step with no notes ref yet is an empty scan.
    pub fn find_build_by_inputs(&self, step_name: &str, inputs_hash: &str) -> Result<Scan<BuildNote>, RefError> {
        let pairs = self.notes(&Self::build_ref(step_name))?;
        let bodies = self.cat_blobs(pairs.iter().map(|(note, _)| note.clone()).collect())?;
        let mut scan = Scan::default();
        for ((_, commit), body) in pairs.into_iter().zip(bodies) {
            let admission = match body {
                Ok(bytes) => read_build(&bytes, step_name, &commit),
                Err(reason) => Admission::Invalid { reason },
            };
            match admission {
                Admission::Verified(note) if note.body().inputs_hash == inputs_hash => {
                    scan.verified.push((commit, note));
                }
                Admission::Verified(_) => {}
                Admission::Held { reason } => scan.held.push((commit, reason)),
                Admission::Invalid { reason } => scan.unverifiable.push((commit, reason)),
                Admission::MisplacedAttestation { reason } => scan.misplaced.push((commit, reason)),
            }
        }
        Ok(scan)
    }

    // --- Deploy refs (standalone blob refs) ---

    fn deploy_ref(step_name: &str, env: &str) -> String {
        format!(
            "{DEPLOY_PREFIX}{}/{}",
            Self::encode_segment(step_name),
            Self::encode_segment(env)
        )
    }

    /// Write a deploy attestation as a standalone blob ref, replacing the one it observed there.
    ///
    /// The node must bind to `step_name` and `env` and verify, or nothing is written and no git
    /// command runs. If the ref moves after it was observed, the write is refused, never retried
    /// against the new value.
    pub fn put_deploy_ref(&self, step_name: &str, env: &str, node: impl Into<DeployNote>) -> Result<(), RefError> {
        let node: DeployNote = node.into();
        let ref_name = Self::deploy_ref(step_name, env);
        let read = |b: &[u8]| read_deploy(b, step_name, env).verified_or_reason();
        let bytes = record_bytes(&ref_name, &node)?;
        admissible(&ref_name, &node, read(&bytes))?;
        let observed = self.ref_oid(&ref_name)?;
        self.write_ref_blob(&ref_name, &bytes, observed, Prior::Replace, read, &node)
    }

    /// The deploy attestation for `step_name` at `env`; it binds to both.
    pub fn get_deploy_ref(&self, step_name: &str, env: &str) -> Result<Lookup<DeployNote>, RefError> {
        self.read_blob_ref(&Self::deploy_ref(step_name, env), |b| read_deploy(b, step_name, env))
    }

    /// List all deploy ref names under `refs/notes/brit/deploy/`.
    pub fn list_deploy_refs(&self, _pattern: Option<&str>) -> Result<Vec<String>, RefError> {
        self.list_refs_under(DEPLOY_PREFIX)
    }

    // --- Validate refs ---

    fn validate_ref(step_name: &str, check_name: &str) -> String {
        format!(
            "{VALIDATE_PREFIX}{}/{}",
            Self::encode_segment(step_name),
            Self::encode_segment(check_name)
        )
    }

    /// Write a validation attestation as a standalone blob ref, replacing the one it observed
    /// there; it must bind to `check_name` and verify. Races are refused as for
    /// [`Self::put_deploy_ref`].
    pub fn put_validate_ref(
        &self,
        step_name: &str,
        check_name: &str,
        node: impl Into<ValidationNote>,
    ) -> Result<(), RefError> {
        let node: ValidationNote = node.into();
        let ref_name = Self::validate_ref(step_name, check_name);
        let read = |b: &[u8]| read_validation(b, check_name).verified_or_reason();
        let bytes = record_bytes(&ref_name, &node)?;
        admissible(&ref_name, &node, read(&bytes))?;
        let observed = self.ref_oid(&ref_name)?;
        self.write_ref_blob(&ref_name, &bytes, observed, Prior::Replace, read, &node)
    }

    /// The validation attestation for `check_name` under `step_name`.
    ///
    /// It binds to its check. The node carries no step, so the step segment of the ref is the
    /// ref's own claim, not the signer's.
    pub fn get_validate_ref(&self, step_name: &str, check_name: &str) -> Result<Lookup<ValidationNote>, RefError> {
        self.read_blob_ref(&Self::validate_ref(step_name, check_name), |b| {
            read_validation(b, check_name)
        })
    }

    /// List all validate ref names under `refs/notes/brit/validate/`.
    pub fn list_validate_refs(&self, _pattern: Option<&str>) -> Result<Vec<String>, RefError> {
        self.list_refs_under(VALIDATE_PREFIX)
    }

    // --- Covenant refs (append-only, one blob ref per clause) ---

    /// Record a covenant clause at `refs/notes/brit/covenant/<session>/<clause-cid>`; its CID.
    ///
    /// The blob is `{"cid": "<clause cid>", "clause": <clause>}`, the CID computed here from the
    /// clause. The clause must verify, or nothing is written and no git command runs. Append-only:
    /// the ref is created against the absence this write observed, so a ref that holds these same
    /// bytes is a no-op, one that holds other bytes is refused with [`RefError::Exists`], and one
    /// created underneath this write is refused with [`RefError::Concurrent`]. Nothing is ever
    /// overwritten.
    ///
    /// The session is one ref component (`session_segment`): distinct sessions never
    /// share a ref directory, and none nests under another. An empty session is refused.
    ///
    /// One spelling per session: a session with no literal `%` in its label whose old, unescaped
    /// directory (`legacy_session_segment`) already holds a record that verifies for
    /// exactly this session keeps writing there, so a reader that knows only the old spelling (an older brit
    /// sharing these refs) sees every clause, a revocation included; otherwise the clause goes to
    /// the escaped spelling. Only such a verified same-session record makes the old directory the
    /// home: an unverifiable or other-session ref planted there does not steer the write.
    pub fn put_covenant_clause(&self, clause: impl Into<CovenantClause>) -> Result<String, RefError> {
        let clause: CovenantClause = clause.into();
        let session = clause.body().session;
        if session.is_empty() {
            return Err(RefError::WouldNotVerify {
                ref_name: COVENANT_PREFIX.to_string(),
                reason: "a covenant session label must not be empty".into(),
            });
        }
        let cid = clause
            .compute_cid()
            .map_err(|e| RefError::WouldNotVerify {
                ref_name: format!("{COVENANT_PREFIX}{}", Self::session_segment(&session)),
                reason: format!("clause does not encode: {e}"),
            })?
            .to_string();
        let cid_segment = Self::encode_segment(&cid);
        let record = CovenantRecord {
            cid: cid.clone(),
            clause,
        };
        let (current, legacy) = (Self::session_segment(&session), Self::legacy_session_segment(&session));
        let ref_name = Self::covenant_ref(&session, &cid);
        let bytes = record_bytes(&ref_name, &record)?;
        // Both spellings bind the same clause, so one admissibility check covers either.
        let read_at = |segment: &str, b: &[u8]| read_covenant(b, segment, &cid_segment).verified_or_reason();
        admissible(&ref_name, &record, read_at(&current, &bytes))?;
        // Writing under the old, possibly nested spelling stays safe because every read binds the
        // signed session (a clause there is admitted only for the session it was signed for), and
        // a listing takes only direct children of a session's directory, so `victim/x/<cid>` never
        // reaches `victim`'s listing.
        // Only a label with no literal `%` may keep its old home: without one, the old spelling
        // either contains `/` (which no escaped spelling does) or equals the escaped spelling, so
        // it can never be another label's current directory. (The old spelling of `a%3Ab` is
        // `a:b`'s directory.) Generation sessions need `/` and never `%`, so they keep theirs.
        let segment = if legacy != current && !session.contains('%') && self.holds_session(&legacy, &session)? {
            &legacy
        } else {
            &current
        };
        let ref_name = format!("{COVENANT_PREFIX}{segment}/{cid_segment}");
        let read = |b: &[u8]| read_at(segment, b);
        let observed = self.ref_oid(&ref_name)?;
        self.write_ref_blob(&ref_name, &bytes, observed, Prior::Absent, read, &record)?;
        Ok(cid)
    }

    /// Every verified clause recorded for `session`, ordered by the clause's `validFrom` (ties
    /// broken by CID), plus every record under it that failed verification. An unknown session
    /// has no verified records. The signed session must match the requested label exactly, not
    /// merely its encoded spelling.
    ///
    /// Clauses are read from the session's own ref directory and, for a label containing `/` or
    /// `%`, also from the spelling brit wrote before those were escaped. That old spelling can be
    /// another label's current directory (`a%3Ab` then, `a:b` now): a record there that is
    /// correctly filed under its own session is that session's, and is not reported here. A
    /// clause held under both spellings (fetched later, or put again by an older brit) lists once,
    /// from the first of its refs in name order.
    pub fn list_covenant_clauses(&self, session: &str) -> Result<Scan<CovenantRecord>, RefError> {
        if session.is_empty() {
            return Ok(Scan::default());
        }
        let current = Self::session_segment(session);
        let legacy = Self::legacy_session_segment(session);
        let mut refs = self.covenant_session_refs(&current)?;
        if legacy != current {
            refs.extend(self.covenant_session_refs(&legacy)?);
        }
        let mut scan = self.covenant_scan(refs, Some(session))?;
        Self::sort_covenant_clauses(&mut scan);
        Ok(scan)
    }

    /// Verified clauses of `kind` across all sessions, ordered by `(validFrom, CID)` and
    /// listed once per CID. Held and unverifiable records from the scan are included.
    pub fn list_covenant_clauses_by_kind(&self, kind: CovenantClauseKind) -> Result<Scan<CovenantRecord>, RefError> {
        let mut scan = self.covenant_scan(self.for_each_ref(COVENANT_PREFIX)?, None)?;
        scan.verified.retain(|(_, record)| record.clause.body().kind == kind);
        Self::sort_covenant_clauses(&mut scan);
        Ok(scan)
    }

    fn sort_covenant_clauses(scan: &mut Scan<CovenantRecord>) {
        scan.verified
            .sort_by_cached_key(|(name, r)| (r.clause.body().valid_from, r.cid.clone(), name.clone()));
        // A verified CID is computed from the whole clause, so equal CIDs are equal records.
        scan.verified.dedup_by(|later, earlier| later.1.cid == earlier.1.cid);
    }

    /// Whether the session directory `segment` holds a record that verifies for exactly `session`.
    ///
    /// "Verifies" is the verified read: strict decode, the signature against the key the record
    /// itself names, the CID recomputed from the clause, the binding to the ref it is filed under,
    /// and a signed session equal to `session`. It deliberately does not judge the validity
    /// window, revocation or which agent signed: those are the reader's. So a session's home is
    /// decided by well-formed, self-consistent records alone, and never flips on expiry.
    fn holds_session(&self, segment: &str, session: &str) -> Result<bool, RefError> {
        let refs = self.covenant_session_refs(segment)?;
        if refs.is_empty() {
            return Ok(false);
        }
        Ok(!self.covenant_scan(refs, Some(session))?.verified.is_empty())
    }

    /// The record for clause `cid` in any session. Several refs can end in the same CID (a record
    /// copied under another session); the first that verifies answers.
    pub fn get_covenant_clause(&self, cid: &str) -> Result<Lookup<CovenantRecord>, RefError> {
        let suffix = format!("/{}", Self::encode_segment(cid));
        let refs: Vec<(String, String)> = self
            .for_each_ref(COVENANT_PREFIX)?
            .into_iter()
            .filter(|(name, _)| name.ends_with(&suffix))
            .collect();
        let mut scan = self.covenant_scan(refs, None)?;
        if !scan.verified.is_empty() {
            return Ok(Lookup::Verified(scan.verified.remove(0).1));
        }
        if let Some((at, reason)) = scan.unverifiable.into_iter().next() {
            return Ok(Lookup::Unverifiable { at, reason });
        }
        Ok(match scan.held.into_iter().next() {
            Some((at, reason)) => Lookup::Held { at, reason },
            None => Lookup::Absent,
        })
    }

    fn covenant_ref(session: &str, cid: &str) -> String {
        format!(
            "{COVENANT_PREFIX}{}/{}",
            Self::session_segment(session),
            Self::encode_segment(cid)
        )
    }

    /// `(refname, object id)` for every ref exactly one component below
    /// `refs/notes/brit/covenant/<segment>/`; deeper refs belong to other spellings.
    fn covenant_session_refs(&self, segment: &str) -> Result<Vec<(String, String)>, RefError> {
        let prefix = format!("{COVENANT_PREFIX}{segment}/");
        Ok(self
            .for_each_ref(&prefix)?
            .into_iter()
            .filter(|(name, _)| name.strip_prefix(&prefix).is_some_and(|rest| !rest.contains('/')))
            .collect())
    }

    /// A covenant session as exactly one valid ref component, injectively: `%` and `/` are
    /// percent-escaped first, then [`Self::encode_segment`] applies, then a leading `.` and the
    /// `.` of a trailing `.lock` (which git refuses in a component) become `%2E`. Each step only
    /// replaces a character by its own percent escape, and every `%` in the result opens one, so
    /// percent-decoding inverts it: distinct sessions never share a segment. None contains `/`,
    /// so no session's refs nest under another's. A session with no `%`, no `/`, no leading `.`
    /// and no trailing `.lock` keeps the spelling brit has always written
    /// ([`Self::legacy_session_segment`]); one that had either of the last two could not be
    /// written before, so nothing on disk is renamed.
    fn session_segment(session: &str) -> String {
        let mut segment = Self::encode_segment(&session.replace('%', "%25").replace('/', "%2F"));
        if segment.starts_with('.') {
            segment.replace_range(..1, "%2E");
        }
        if segment.ends_with(".lock") {
            let dot = segment.len() - ".lock".len();
            segment.replace_range(dot..=dot, "%2E");
        }
        segment
    }

    /// The spelling brit wrote a covenant session under before `%` and `/` were escaped: not
    /// injective (`a:b` and `a%3Ab` share it) and nesting (`victim/x` lies under `victim/`).
    /// Always read, so clauses recorded then stay reachable; written only for a session that
    /// already has a verified clause there (see [`Self::put_covenant_clause`]).
    fn legacy_session_segment(session: &str) -> String {
        Self::encode_segment(session)
    }

    fn covenant_scan(
        &self,
        refs: Vec<(String, String)>,
        session: Option<&str>,
    ) -> Result<Scan<CovenantRecord>, RefError> {
        let bodies = self.cat_blobs(refs.iter().map(|(_, oid)| oid.clone()).collect())?;
        let mut scan = Scan::default();
        for ((name, _), body) in refs.into_iter().zip(bodies) {
            let segments = name
                .strip_prefix(COVENANT_PREFIX)
                .and_then(|rest| rest.rsplit_once('/'));
            let admission = match (body, segments) {
                (Err(reason), _) => Admission::Invalid { reason },
                (Ok(_), None) => Admission::Invalid {
                    reason: "not a <session>/<cid> covenant ref".to_string(),
                },
                (Ok(bytes), Some((session_segment, cid_segment))) => {
                    match read_covenant(&bytes, session_segment, cid_segment) {
                        Admission::Verified(record) => match session {
                            Some(session) => {
                                let signed = record.clause.body().session;
                                if signed != session && Self::session_segment(&signed) == session_segment {
                                    // Another session's clause in its own directory, reached only
                                    // through the requested session's legacy spelling.
                                    continue;
                                }
                                match bound("requested session", &signed, session) {
                                    Ok(()) => Admission::Verified(record),
                                    Err(reason) => Admission::Invalid { reason },
                                }
                            }
                            None => Admission::Verified(record),
                        },
                        other => other,
                    }
                }
            };
            match admission {
                Admission::Verified(record) => scan.verified.push((name, record)),
                Admission::Held { reason } => scan.held.push((name, reason)),
                Admission::Invalid { reason } => scan.unverifiable.push((name, reason)),
                Admission::MisplacedAttestation { reason } => scan.misplaced.push((name, reason)),
            }
        }
        Ok(scan)
    }

    /// The device's derivation ref. The DID is a locator only: a reader trusts the note's signing
    /// key checked against `computedBy`, never the name of the ref it was found under.
    pub fn derivation_ref(device: &str) -> Result<String, RefError> {
        let well_formed = device
            .strip_prefix("did:")
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(method, id)| {
                !method.is_empty()
                    && method.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                    && !id.is_empty()
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b".:-_".contains(&b))
            });
        if !well_formed {
            return Err(RefError::WouldNotVerify {
                ref_name: DEVICES_PREFIX.to_string(),
                reason: format!("not a device DID: {device:?}"),
            });
        }
        Ok(format!("{DEVICES_PREFIX}{}/derivation", Self::encode_segment(device)))
    }

    /// Append a signed derivation note under `key` (the derivation key's CID, which the caller
    /// computes: brit never decodes the body) in `device`'s derivation ref, and return the note's
    /// CID. Entries are named by their own CID, so records side by side never overwrite one another
    /// and appending the same note again changes nothing. The ref only moves forward.
    pub fn put_derivation_note(&self, device: &str, key: &str, note: &DerivationNote) -> Result<String, RefError> {
        let ref_name = Self::derivation_ref(device)?;
        derivation_segment(&ref_name, "derivation key", key)?;
        let cid = note
            .compute_cid()
            .map_err(|e| RefError::WouldNotVerify {
                ref_name: ref_name.clone(),
                reason: format!("derivation note does not encode: {e}"),
            })?
            .to_string();
        let bytes = serde_ipld_dagcbor::to_vec(note).map_err(|e| RefError::WouldNotVerify {
            ref_name: ref_name.clone(),
            reason: format!("derivation note does not encode: {e}"),
        })?;
        admissible(&ref_name, note, read_derivation(&bytes, &cid).verified_or_reason())?;
        let blob = self.hash_object(&bytes)?;
        let path = format!("{key}/{cid}");
        let zero = self.zero_oid()?;
        let mut attempts = 0;
        loop {
            let tip = self.ref_oid(&ref_name)?;
            if let Some(tip) = &tip {
                match self.tree_entry(tip, &path)? {
                    Some(existing) if existing == blob => return Ok(cid),
                    Some(_) => return Err(RefError::Exists(format!("{ref_name}:{path}"))),
                    None => {}
                }
            }
            if attempts == MAX_ATTEMPTS {
                return Err(RefError::Concurrent {
                    ref_name,
                    expected: tip.clone().unwrap_or_else(|| zero.clone()),
                    observed: tip.unwrap_or(zero),
                    attempts,
                });
            }
            attempts += 1;
            let commit = self.derivation_commit(tip.as_deref(), key, &cid, &blob)?;
            self.publishing(&ref_name, attempts);
            if self
                .update_ref(&ref_name, &commit, tip.as_deref().unwrap_or(&zero))?
                .is_ok()
            {
                return match self.get_derivation_note(device, key, &cid)? {
                    Lookup::Verified(back) if back == *note => Ok(cid),
                    _ => Err(RefError::WouldNotVerify {
                        ref_name,
                        reason: format!("{path} does not read back as the note written"),
                    }),
                };
            }
        }
    }

    /// The note `cid` under derivation key `key` in `device`'s ref, verified: its stored bytes are
    /// canonical, they hash to the CID the entry names, and its signature holds over the body as
    /// stored.
    pub fn get_derivation_note(&self, device: &str, key: &str, cid: &str) -> Result<Lookup<DerivationNote>, RefError> {
        let ref_name = Self::derivation_ref(device)?;
        derivation_segment(&ref_name, "derivation key", key)?;
        derivation_segment(&ref_name, "note CID", cid)?;
        let Some(tip) = self.ref_oid(&ref_name)? else {
            return Ok(Lookup::Absent);
        };
        let at = format!("{ref_name}:{key}/{cid}");
        let Some(oid) = self.tree_entry(&tip, &format!("{key}/{cid}"))? else {
            return Ok(Lookup::Absent);
        };
        Ok(match self.cat_blobs(vec![oid])?.remove(0) {
            Ok(bytes) => read_derivation(&bytes, cid).into_lookup(at),
            Err(reason) => Lookup::Unverifiable { at, reason },
        })
    }

    /// Every note under derivation key `key` in `device`'s ref, each verified as
    /// [`Self::get_derivation_note`] verifies it.
    pub fn list_derivation_notes(&self, device: &str, key: &str) -> Result<Scan<DerivationNote>, RefError> {
        let ref_name = Self::derivation_ref(device)?;
        derivation_segment(&ref_name, "derivation key", key)?;
        let mut scan = Scan::default();
        let Some(tip) = self.ref_oid(&ref_name)? else {
            return Ok(scan);
        };
        let listing = self.subtree_listing(&tip, key)?;
        for entry in listing.split('\0').filter(|e| !e.is_empty()) {
            let Some((meta, cid)) = entry.split_once('\t') else {
                continue;
            };
            let Some(oid) = meta.split(' ').nth(2) else { continue };
            let at = format!("{ref_name}:{key}/{cid}");
            match self.cat_blobs(vec![oid.to_string()])?.remove(0) {
                Ok(bytes) => match read_derivation(&bytes, cid) {
                    Admission::Verified(note) => scan.verified.push((at, note)),
                    Admission::Held { reason } => scan.held.push((at, reason)),
                    Admission::Invalid { reason } => scan.unverifiable.push((at, reason)),
                    Admission::MisplacedAttestation { reason } => scan.misplaced.push((at, reason)),
                },
                Err(reason) => scan.unverifiable.push((at, reason)),
            }
        }
        Ok(scan)
    }

    /// The blob at `path` in commit `tip`'s tree, or `None` when the tree has no such entry.
    fn tree_entry(&self, tip: &str, path: &str) -> Result<Option<String>, RefError> {
        let listing = self.git_text(&["ls-tree", "-z", tip, "--", path])?;
        Ok(listing
            .split('\0')
            .filter_map(|e| e.split_once('\t'))
            .find(|(_, name)| *name == path)
            .and_then(|(meta, _)| meta.split(' ').nth(2))
            .map(str::to_string))
    }

    /// A commit on top of `tip` (or a root commit) whose tree adds `<key>/<cid>` as `blob`.
    fn derivation_commit(&self, tip: Option<&str>, key: &str, cid: &str, blob: &str) -> Result<String, RefError> {
        let mut inner = match tip {
            Some(tip) => self.subtree_listing(tip, key)?,
            None => String::new(),
        }
        .split('\0')
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
        inner.push(format!("100644 blob {blob}\t{cid}"));
        let inner_tree = self.mktree(&inner)?;
        let mut outer: Vec<String> = match tip {
            Some(tip) => self.git_text(&["ls-tree", "-z", &format!("{tip}^{{tree}}")])?,
            None => String::new(),
        }
        .split('\0')
        .filter(|e| !e.is_empty() && e.split_once('\t').map(|(_, name)| name) != Some(key))
        .map(str::to_string)
        .collect();
        outer.push(format!("040000 tree {inner_tree}\t{key}"));
        let tree = self.mktree(&outer)?;
        // Append only: every entry the tip holds stays, byte for byte, in the new tree.
        if let Some(tip) = tip {
            let held = |spec: &str| -> Result<std::collections::BTreeSet<String>, RefError> {
                Ok(self
                    .git_text(&["ls-tree", "-r", "-z", spec])?
                    .split('\0')
                    .filter(|e| !e.is_empty())
                    .map(str::to_string)
                    .collect())
            };
            if !held(&format!("{tip}^{{tree}}"))?.is_subset(&held(&tree)?) {
                return Err(RefError::WouldNotVerify {
                    ref_name: format!("{key}/{cid}"),
                    reason: "the new derivation tree would drop an entry its parent holds".into(),
                });
            }
        }
        let message = format!("derivation {key}/{cid}");
        let mut args = vec!["commit-tree", tree.as_str(), "-m", message.as_str()];
        if let Some(tip) = tip {
            args.extend(["-p", tip]);
        }
        let env = [
            ("GIT_AUTHOR_NAME", NOTES_IDENT.0),
            ("GIT_AUTHOR_EMAIL", NOTES_IDENT.1),
            ("GIT_COMMITTER_NAME", NOTES_IDENT.0),
            ("GIT_COMMITTER_EMAIL", NOTES_IDENT.1),
        ];
        Ok(self.git_stdin(&args, &env, &[])?.trim().to_string())
    }

    /// The `ls-tree -z` listing of `<tip>:<key>`, empty only when git lists no `key` entry in the
    /// tip; any other failure is an error, never read as absence.
    fn subtree_listing(&self, tip: &str, key: &str) -> Result<String, RefError> {
        if self.git_text(&["ls-tree", "-z", tip, "--", key])?.is_empty() {
            return Ok(String::new());
        }
        self.git_text(&["ls-tree", "-z", &format!("{tip}:{key}")])
    }

    /// `git mktree -z` over `entries` (each `<mode> <type> <oid>\t<name>`).
    fn mktree(&self, entries: &[String]) -> Result<String, RefError> {
        let mut input = Vec::new();
        for entry in entries {
            input.extend_from_slice(entry.as_bytes());
            input.push(0);
        }
        Ok(self.git_stdin(&["mktree", "-z"], &[], &input)?.trim().to_string())
    }

    /// Run git with `input` on stdin and `env` set; its stdout.
    fn git_stdin(&self, args: &[&str], env: &[(&str, &str)], input: &[u8]) -> Result<String, RefError> {
        use std::{io::Write, process::Stdio};

        let mut child = Command::new("git")
            .args(args)
            .envs(env.iter().copied())
            .current_dir(&self.repo_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(RefError::GitCommand)?;
        {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| RefError::GitFailed("stdin pipe unavailable".into()))?;
            stdin.write_all(input).map_err(RefError::GitCommand)?;
        }
        let output = child.wait_with_output().map_err(RefError::GitCommand)?;
        if !output.status.success() {
            return Err(RefError::GitFailed(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        String::from_utf8(output.stdout)
            .map_err(|_| RefError::GitFailed(format!("git {}: output is not UTF-8", args.join(" "))))
    }

    // --- Internal helpers ---

    /// A standalone blob ref, through its verified `read`.
    fn read_blob_ref<T>(
        &self,
        ref_name: &str,
        read: impl FnOnce(&[u8]) -> Admission<T>,
    ) -> Result<Lookup<T>, RefError> {
        let Some(oid) = self.ref_oid(ref_name)? else {
            return Ok(Lookup::Absent);
        };
        let body = self.cat_blobs(vec![oid])?.remove(0);
        Ok(match body {
            Ok(bytes) => read(&bytes).into_lookup(ref_name.to_string()),
            Err(reason) => Lookup::Unverifiable {
                at: ref_name.to_string(),
                reason,
            },
        })
    }

    /// The object `ref_name` points at, or `None` when git lists no such ref.
    fn ref_oid(&self, ref_name: &str) -> Result<Option<String>, RefError> {
        Ok(self
            .for_each_ref(ref_name)?
            .into_iter()
            .find(|(name, _)| name == ref_name)
            .map(|(_, oid)| oid))
    }

    /// `(note object, annotated object)` for every note under `ref_name`. A notes ref that does
    /// not exist lists empty (git answers that itself); a notes ref git cannot read is an error.
    fn notes(&self, ref_name: &str) -> Result<Vec<(String, String)>, RefError> {
        let text = self.git_text(&["notes", "--ref", ref_name, "list"])?;
        text.lines()
            .filter(|line| !line.is_empty())
            .map(|line| match line.split_once(' ') {
                Some((note, annotated)) if !note.is_empty() && !annotated.is_empty() && !annotated.contains(' ') => {
                    Ok((note.to_string(), annotated.to_string()))
                }
                _ => Err(RefError::GitFailed(format!(
                    "notes list {ref_name}: unexpected line `{line}`"
                ))),
            })
            .collect()
    }

    /// Encode a ref path segment, replacing characters git rejects in ref names.
    ///
    /// Per `git check-ref-format`, ref names cannot contain: `:`, `@{`, `?`,
    /// `*`, `[`, `\`, `^`, `~`, space, DEL, or control characters. They also
    /// cannot contain `..` or end with `.lock`. We percent-encode a superset
    /// of forbidden characters to be safe.
    ///
    /// Neither `%` nor `/` is escaped, so this is not injective and a `/` nests: build, deploy
    /// and validate refs keep it because their names are pushed between devices and mirrored by
    /// other writers (a validate check such as `blob-durability/sha256:…` is written with its
    /// `/`). Covenant sessions use [`Self::session_segment`].
    fn encode_segment(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                ':' => out.push_str("%3A"),
                '@' => out.push_str("%40"),
                '?' => out.push_str("%3F"),
                '*' => out.push_str("%2A"),
                '[' => out.push_str("%5B"),
                '\\' => out.push_str("%5C"),
                '^' => out.push_str("%5E"),
                '~' => out.push_str("%7E"),
                ' ' => out.push_str("%20"),
                c if c.is_ascii_control() => {
                    use std::fmt::Write;
                    let _ = write!(out, "%{:02X}", c as u8);
                }
                _ => out.push(c),
            }
        }
        // Also handle ".." which git forbids in ref names
        out.replace("..", "%2E%2E")
    }

    /// Decode a percent-encoded ref path segment back to its original form.
    fn decode_segment(s: &str) -> String {
        s.replace("%3A", ":")
            .replace("%40", "@")
            .replace("%3F", "?")
            .replace("%2A", "*")
            .replace("%5B", "[")
            .replace("%5C", "\\")
            .replace("%5E", "^")
            .replace("%7E", "~")
            .replace("%20", " ")
            .replace("%2E%2E", "..")
    }

    /// The object id `rev` names. [`RefError::RevNotFound`] only when git answers that the
    /// revision is unknown (`rev-parse --verify --quiet` exits 1 and prints nothing); any other
    /// failure, such as a repository git refuses for dubious ownership, is git's own error.
    fn resolve_rev(&self, rev: &str) -> Result<String, RefError> {
        let output = Command::new("git")
            // `rev-parse --end-of-options` needs git 2.30 or newer (RelNotes/2.30.0, which names this very form).
            .args(["rev-parse", "--verify", "--quiet", "--end-of-options", rev])
            .current_dir(&self.repo_path)
            .output()
            .map_err(RefError::GitCommand)?;
        if !output.status.success() {
            if output.status.code() == Some(1) {
                return Err(RefError::RevNotFound(rev.to_string()));
            }
            return Err(RefError::GitFailed(format!(
                "rev-parse {rev}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Note `bytes` on `commit_sha` under `ref_name`, published against the notes head it was
    /// built on, then read back from the published head through `read`. The initial notes head
    /// and entry are the ones already checked by the caller.
    fn write_note<T: PartialEq>(
        &self,
        ref_name: &str,
        commit_sha: &str,
        bytes: &[u8],
        read: impl Fn(&[u8]) -> Result<T, String>,
        node: &T,
        (mut head, mut entry): (Option<String>, Option<String>),
    ) -> Result<(), RefError> {
        let zero = self.zero_oid()?;
        let blob = self.hash_object(bytes)?;
        self.sweep_scratch()?;
        // This commit's note as the first read saw it: absent, or a blob. Any later read that
        // finds it otherwise means another writer changed this very note.
        let entry_seen = entry.clone();
        let mut published_against = zero.clone();
        let mut last_failure = String::new();
        let mut attempts = 0;
        loop {
            if let (Some(head), Some(entry)) = (&head, &entry) {
                if *entry == blob {
                    // These bytes are already the note: nothing to publish.
                    return self.read_back_note(ref_name, head, commit_sha, &blob, &read, node);
                }
            }
            let observed = head.clone().unwrap_or_else(|| zero.clone());
            let changed = entry_seen != entry;
            if changed || attempts == MAX_ATTEMPTS {
                if !changed && observed == published_against && !held_by_another_writer(&last_failure) {
                    return Err(RefError::GitFailed(format!(
                        "update-ref {ref_name} failed {attempts} times with the ref unmoved: {last_failure}"
                    )));
                }
                return Err(RefError::Concurrent {
                    ref_name: ref_name.to_string(),
                    expected: published_against,
                    observed,
                    attempts,
                });
            }
            attempts += 1;

            let scratch = Scratch::create(self, head.as_deref(), &zero)?;
            self.git_ok(
                &[
                    SCRATCH_NO_REFLOG[0],
                    SCRATCH_NO_REFLOG[1],
                    "notes",
                    "--ref",
                    &scratch.name,
                    "add",
                    "-f",
                    "-C",
                    &blob,
                    commit_sha,
                ],
                &[
                    ("GIT_AUTHOR_NAME", NOTES_IDENT.0),
                    ("GIT_AUTHOR_EMAIL", NOTES_IDENT.1),
                    ("GIT_COMMITTER_NAME", NOTES_IDENT.0),
                    ("GIT_COMMITTER_EMAIL", NOTES_IDENT.1),
                ],
            )?;
            let new = self
                .git_text(&["rev-parse", "--verify", &scratch.name])?
                .trim()
                .to_string();
            self.publishing(ref_name, attempts);
            published_against = observed;
            match self.update_ref(ref_name, &new, &published_against)? {
                Ok(()) => {
                    drop(scratch);
                    return self.read_back_note(ref_name, &new, commit_sha, &blob, &read, node);
                }
                // Lost, or the ref was locked: the next pass re-reads the head and decides.
                Err(stderr) => {
                    last_failure = stderr;
                    head = self.ref_oid(ref_name)?;
                    entry = match &head {
                        Some(head) => self.note_entry(head, commit_sha)?,
                        None => None,
                    };
                }
            }
        }
    }

    /// The note blob on `annotated` in the notes commit `notes_commit`, or `None` when it has none.
    ///
    /// A notes tree may fan an object's path out into directories (`ab/cdef…`); the entry is the
    /// one whose path, slashes removed, is the annotated object's id.
    fn note_entry(&self, notes_commit: &str, annotated: &str) -> Result<Option<String>, RefError> {
        let listing = self.git_text(&["ls-tree", "-r", "-z", notes_commit])?;
        for record in listing.split('\0').filter(|r| !r.is_empty()) {
            let (meta, path) = record
                .split_once('\t')
                .ok_or_else(|| RefError::GitFailed(format!("ls-tree {notes_commit}: unexpected entry `{record}`")))?;
            let mut fields = meta.split(' ');
            let (Some(_mode), Some(kind), Some(oid)) = (fields.next(), fields.next(), fields.next()) else {
                return Err(RefError::GitFailed(format!(
                    "ls-tree {notes_commit}: unexpected entry `{record}`"
                )));
            };
            if kind == "blob" && path.replace('/', "") == annotated {
                return Ok(Some(oid.to_string()));
            }
        }
        Ok(None)
    }

    /// `Ok` only if the notes commit this write published carries `blob` on `commit_sha` and
    /// those bytes pass `read` as the node written.
    fn read_back_note<T: PartialEq>(
        &self,
        ref_name: &str,
        published: &str,
        commit_sha: &str,
        blob: &str,
        read: impl Fn(&[u8]) -> Result<T, String>,
        node: &T,
    ) -> Result<(), RefError> {
        match self.note_entry(published, commit_sha)? {
            Some(entry) if entry == blob => self.read_back_blob(ref_name, blob, read, node),
            other => Err(RefError::ReadBack {
                ref_name: ref_name.to_string(),
                reason: format!("notes commit {published} holds {other:?} for {commit_sha}, not {blob}"),
            }),
        }
    }

    /// `Ok` only if the object `blob` passes `read` as `node`.
    fn read_back_blob<T: PartialEq>(
        &self,
        ref_name: &str,
        blob: &str,
        read: impl Fn(&[u8]) -> Result<T, String>,
        node: &T,
    ) -> Result<(), RefError> {
        let read_back = |reason: String| RefError::ReadBack {
            ref_name: ref_name.to_string(),
            reason,
        };
        let bytes = self.cat_blobs(vec![blob.to_string()])?.remove(0).map_err(read_back)?;
        match read(&bytes) {
            Ok(back) if back == *node => Ok(()),
            Ok(_) => Err(read_back(format!("{blob} verifies but is not the record written"))),
            Err(reason) => Err(read_back(reason)),
        }
    }

    /// Point `ref_name` at a blob of `bytes`, against `observed` — what this write saw there. A ref
    /// that moved is refused, never retried against its new value; a ref that is already these
    /// bytes is a no-op. With [`Prior::Absent`] an existing ref of other bytes is
    /// [`RefError::Exists`].
    fn write_ref_blob<T: PartialEq>(
        &self,
        ref_name: &str,
        bytes: &[u8],
        observed: Option<String>,
        prior: Prior,
        read: impl Fn(&[u8]) -> Result<T, String>,
        node: &T,
    ) -> Result<(), RefError> {
        let zero = self.zero_oid()?;
        let blob = self.hash_object(bytes)?;
        if observed.as_deref() == Some(blob.as_str()) {
            return self.read_back_blob(ref_name, &blob, read, node);
        }
        if prior == Prior::Absent && observed.is_some() {
            return Err(RefError::Exists(ref_name.to_string()));
        }
        let expected = observed.clone().unwrap_or_else(|| zero.clone());
        let mut current = observed.clone();
        let mut last_failure = String::new();
        let mut attempts = 0;
        loop {
            if current.as_deref() == Some(blob.as_str()) {
                // Another writer published these same bytes.
                return self.read_back_blob(ref_name, &blob, read, node);
            }
            if current != observed {
                return Err(RefError::Concurrent {
                    ref_name: ref_name.to_string(),
                    expected,
                    observed: current.unwrap_or(zero),
                    attempts,
                });
            }
            if attempts == MAX_ATTEMPTS {
                if held_by_another_writer(&last_failure) {
                    return Err(RefError::Concurrent {
                        ref_name: ref_name.to_string(),
                        expected,
                        observed: current.unwrap_or(zero),
                        attempts,
                    });
                }
                return Err(RefError::GitFailed(format!(
                    "update-ref {ref_name} failed {attempts} times with the ref unmoved: {last_failure}"
                )));
            }
            attempts += 1;
            self.publishing(ref_name, attempts);
            match self.update_ref(ref_name, &blob, &expected)? {
                Ok(()) => return self.read_back_blob(ref_name, &blob, read, node),
                Err(stderr) => {
                    last_failure = stderr;
                    current = self.ref_oid(ref_name)?;
                }
            }
        }
    }

    /// `git update-ref <ref_name> <new> <expected>`: `Ok(Err(stderr))` when git declined it (the
    /// ref moved, or was locked), `Err` when git could not be run.
    fn update_ref(&self, ref_name: &str, new: &str, expected: &str) -> Result<Result<(), String>, RefError> {
        let no_reflog: &[&str] = if ref_name.starts_with(SCRATCH_PREFIX) {
            &SCRATCH_NO_REFLOG
        } else {
            &[]
        };
        let output = Command::new("git")
            .args(no_reflog)
            .args(["update-ref", ref_name, new, expected])
            .current_dir(&self.repo_path)
            .output()
            .map_err(RefError::GitCommand)?;
        Ok(if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
        })
    }

    /// The all-zero object id in this repository's object format: what `update-ref` takes as
    /// "this ref must not exist".
    fn zero_oid(&self) -> Result<String, RefError> {
        match self.git_text(&["rev-parse", "--show-object-format"])?.trim() {
            "sha1" => Ok("0".repeat(40)),
            "sha256" => Ok("0".repeat(64)),
            other => Err(RefError::GitFailed(format!("unknown object format `{other}`"))),
        }
    }

    /// Store `bytes` as a blob; its object id.
    fn hash_object(&self, bytes: &[u8]) -> Result<String, RefError> {
        use std::{io::Write, process::Stdio};

        let mut child = Command::new("git")
            .args(["hash-object", "-w", "--stdin"])
            .current_dir(&self.repo_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(RefError::GitCommand)?;
        {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| RefError::GitFailed("stdin pipe unavailable".into()))?;
            stdin.write_all(bytes).map_err(RefError::GitCommand)?;
        }
        let output = child.wait_with_output().map_err(RefError::GitCommand)?;
        if !output.status.success() {
            return Err(RefError::GitFailed(format!(
                "hash-object: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        String::from_utf8(output.stdout)
            .map(|oid| oid.trim().to_string())
            .map_err(|_| RefError::GitFailed("hash-object: output is not UTF-8".into()))
    }

    /// Delete scratch refs that a writer created more than [`SCRATCH_TTL_SECS`] ago and never
    /// removed (it died mid-write). A ref here that is not named `<pid>-<unix secs>-<hex>` is not
    /// brit's and is left alone; a delete that loses to another sweeper is no loss.
    ///
    /// A stale ref that stays because its delete failed does not stop this write (the next
    /// writer sweeps again); it is reported on stderr with git's reason.
    fn sweep_scratch(&self) -> Result<(), RefError> {
        for failure in self.sweep_stale_scratch()? {
            crate::diagnostic::emit(format_args!("warning: {failure}"));
        }
        Ok(())
    }

    /// Delete every stale scratch ref; one message per stale ref that is still there afterwards.
    /// A failure to run git at all, or to list or probe the refs, is an error.
    fn sweep_stale_scratch(&self) -> Result<Vec<String>, RefError> {
        let now = unix_now();
        let mut failures = Vec::new();
        for (name, oid) in self.for_each_ref(SCRATCH_PREFIX)? {
            let Some(created) = name.strip_prefix(SCRATCH_PREFIX).and_then(scratch_created) else {
                continue;
            };
            if now.saturating_sub(created) > SCRATCH_TTL_SECS {
                let output = Command::new("git")
                    .args(["update-ref", "-d", &name, &oid])
                    .current_dir(&self.repo_path)
                    .output()
                    .map_err(RefError::GitCommand)?;
                // Lost to another sweeper (gone, or moved on) is no loss; still there is.
                if !output.status.success() && self.ref_oid(&name)?.as_deref() == Some(oid.as_str()) {
                    failures.push(format!(
                        "stale scratch ref {name} could not be deleted: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ));
                }
            }
        }
        Ok(failures)
    }

    /// Run git with `env` set; an error naming its stderr when it fails.
    fn git_ok(&self, args: &[&str], env: &[(&str, &str)]) -> Result<(), RefError> {
        let output = Command::new("git")
            .args(args)
            .envs(env.iter().copied())
            .current_dir(&self.repo_path)
            .output()
            .map_err(RefError::GitCommand)?;
        if !output.status.success() {
            return Err(RefError::GitFailed(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(())
    }

    /// Run git in the repository; its stdout as UTF-8, or an error naming its stderr.
    fn git_text(&self, args: &[&str]) -> Result<String, RefError> {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.repo_path)
            .output()
            .map_err(RefError::GitCommand)?;
        if !output.status.success() {
            return Err(RefError::GitFailed(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        String::from_utf8(output.stdout)
            .map_err(|_| RefError::GitFailed(format!("git {}: output is not UTF-8", args.join(" "))))
    }

    /// The bytes of each object, in order, through one `git cat-file --batch`. An object that is
    /// not a blob is `Err(reason)` in its slot; an object git cannot find fails the whole read.
    /// The oids are written from a separate thread so a long listing cannot deadlock against a
    /// full stdout pipe.
    fn cat_blobs(&self, oids: Vec<String>) -> Result<Vec<Result<Vec<u8>, String>>, RefError> {
        use std::{io::Write, process::Stdio};

        if oids.is_empty() {
            return Ok(Vec::new());
        }
        let expected = oids.len();
        let mut child = Command::new("git")
            .args(["cat-file", "--batch"])
            .current_dir(&self.repo_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(RefError::GitCommand)?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| RefError::GitFailed("stdin pipe unavailable".into()))?;
        let writer = std::thread::spawn(move || -> std::io::Result<()> {
            for oid in oids {
                writeln!(stdin, "{oid}")?;
            }
            Ok(())
        });
        let output = child.wait_with_output().map_err(RefError::GitCommand)?;
        writer
            .join()
            .map_err(|_| RefError::GitFailed("cat-file --batch: writer thread panicked".into()))?
            .map_err(RefError::GitCommand)?;
        if !output.status.success() {
            return Err(RefError::GitFailed(format!(
                "cat-file --batch: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        // Each entry is `<oid> <type> <size>\n`, `size` bytes, then one `\n`; an object git
        // cannot find prints `<oid> missing\n` (or `ambiguous`) and nothing else.
        let bytes = output.stdout;
        let mut pos = 0;
        let mut out = Vec::with_capacity(expected);
        while pos < bytes.len() {
            let nl = bytes[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .ok_or_else(|| RefError::GitFailed("cat-file --batch: truncated header".into()))?;
            let header = std::str::from_utf8(&bytes[pos..pos + nl])
                .map_err(|_| RefError::GitFailed("cat-file --batch: header is not UTF-8".into()))?;
            pos += nl + 1;
            let fields: Vec<&str> = header.split(' ').collect();
            let [oid, kind, size] = fields[..] else {
                return Err(RefError::GitFailed(format!("cat-file --batch: cannot read `{header}`")));
            };
            let size: usize = size
                .parse()
                .map_err(|_| RefError::GitFailed(format!("cat-file --batch: bad size in `{header}`")))?;
            let end = pos + size;
            if end >= bytes.len() || bytes[end] != b'\n' {
                return Err(RefError::GitFailed(format!("cat-file --batch: truncated object {oid}")));
            }
            out.push(if kind == "blob" {
                Ok(bytes[pos..end].to_vec())
            } else {
                Err(format!("object {oid} is a {kind}, not a blob"))
            });
            pos = end + 1;
        }
        if out.len() != expected {
            return Err(RefError::GitFailed(format!(
                "cat-file --batch: {expected} objects asked, {} read",
                out.len()
            )));
        }
        Ok(out)
    }

    /// `(refname, object id)` for every ref under `prefix`, refnames undecoded.
    fn for_each_ref(&self, prefix: &str) -> Result<Vec<(String, String)>, RefError> {
        let text = self.git_text(&["for-each-ref", "--format=%(refname) %(objectname)", prefix])?;
        text.lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                line.split_once(' ')
                    .map(|(n, o)| (n.to_string(), o.to_string()))
                    .ok_or_else(|| RefError::GitFailed(format!("for-each-ref: unexpected line `{line}`")))
            })
            .collect()
    }

    fn list_refs_under(&self, prefix: &str) -> Result<Vec<String>, RefError> {
        Ok(self
            .for_each_ref(prefix)?
            .into_iter()
            .filter_map(|(name, _)| name.strip_prefix(prefix).map(Self::decode_segment))
            .collect())
    }
}

/// Errors returned by [`BritRefManager`] operations.
#[derive(Debug, thiserror::Error)]
pub enum RefError {
    /// The given path is not a git repository.
    #[error("not a git repository: {0}")]
    NotARepo(String),
    /// A git revision could not be resolved.
    #[error("rev not found: {0}")]
    RevNotFound(String),
    /// Failed to spawn or communicate with a git subprocess.
    #[error("git command error: {0}")]
    GitCommand(std::io::Error),
    /// A git subprocess exited with a non-zero status, or its output could not be read.
    #[error("git command failed: {0}")]
    GitFailed(String),
    /// An append-only ref already exists with different content.
    #[error("ref already exists with different content: {0}")]
    Exists(String),
    /// JSON serialization or deserialization failed.
    #[error("JSON error: {0}")]
    Json(serde_json::Error),
    /// The record would not pass the verified read, so it is not written.
    #[error("refusing to write {ref_name}: {reason}")]
    WouldNotVerify {
        /// The ref the record was for.
        ref_name: String,
        /// Why the verified read would refuse it.
        reason: String,
    },
    /// The existing build note declares a newer epoch than the one being written.
    #[error("refusing to replace a brit.build@{existing} note on {commit_id} with brit.build@{writing}; the existing note is newer")]
    NewerEpochPresent {
        /// The commit the note is attached to.
        commit_id: String,
        /// The epoch of the existing note.
        existing: u16,
        /// The requested epoch.
        writing: u16,
    },
    /// Another writer moved the ref underneath this one and the write was not retried onto it.
    #[error("REFUSED concurrent update: ref={ref_name} expected={expected} observed={observed} attempts={attempts}")]
    Concurrent {
        /// The ref being published.
        ref_name: String,
        /// The prior this write read and published against (the zero oid when absent).
        expected: String,
        /// What the ref held when the write gave up (the zero oid when absent).
        observed: String,
        /// Publication attempts made.
        attempts: u32,
    },
    /// The write was published but does not read back, verified and equal, from what it published.
    #[error("wrote {ref_name} but it does not read back as written: {reason}")]
    ReadBack {
        /// The ref published.
        ref_name: String,
        /// What the read-back found.
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::BritRefManager;

    /// Every `%XX` back to its byte; anything else as is.
    fn percent_decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let hex = s.get(i + 1..i + 3).expect("an escape has two hex digits");
                out.push(u8::from_str_radix(hex, 16).expect("hex escape"));
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out).expect("decodes to UTF-8")
    }

    /// Every label over a small alphabet chosen to provoke the escapes (`%`, `/`, `.`, `lock`,
    /// `:` and the hex digits of `%2E`/`%2F`/`%25`), up to length 5: each session segment is one
    /// valid ref component, decodes back to its label, and no two labels share one.
    #[test]
    fn session_segments_are_injective_single_valid_components() {
        let alphabet = ['.', '%', '/', 'l', 'o', 'c', 'k', ':', '2', 'E', 'F', '5'];
        let mut seen: HashMap<String, String> = HashMap::new();
        let mut labels = vec![String::new()];
        for _ in 0..5 {
            labels = labels
                .iter()
                .flat_map(|prefix| alphabet.iter().map(move |c| format!("{prefix}{c}")))
                .collect();
            for label in &labels {
                let segment = BritRefManager::session_segment(label);
                assert!(!segment.contains('/'), "{label:?} -> {segment:?} nests");
                assert!(!segment.starts_with('.'), "{label:?} -> {segment:?} starts with a dot");
                assert!(!segment.ends_with(".lock"), "{label:?} -> {segment:?} ends with .lock");
                assert!(!segment.contains(".."), "{label:?} -> {segment:?} contains ..");
                assert!(!segment.contains(':'), "{label:?} -> {segment:?} contains :");
                assert_eq!(percent_decode(&segment), *label, "{segment:?} does not decode back");
                if let Some(earlier) = seen.insert(segment.clone(), label.clone()) {
                    panic!("{earlier:?} and {label:?} share the segment {segment:?}");
                }
            }
        }
        assert!(seen.len() > 270_000, "the sweep covered {} labels", seen.len());
    }

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.email=test@test.com", "-c", "user.name=test"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn repo() -> tempfile::TempDir {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        git(tmp.path(), &["init", "--initial-branch=main"]);
        git(tmp.path(), &["commit", "--allow-empty", "-m", "init"]);
        tmp
    }

    fn exists(dir: &std::path::Path, name: &str) -> bool {
        !git(dir, &["for-each-ref", "--format=%(refname)", name]).is_empty()
    }

    #[test]
    fn scratch_removal_reports_a_refused_probe_instead_of_calling_it_gone() {
        let tmp = repo();
        let refs = BritRefManager::new(tmp.path()).expect("repository");
        let head = git(tmp.path(), &["rev-parse", "HEAD"]);

        let absent = super::Scratch {
            refs: &refs,
            name: format!("{}1-1-0a", super::SCRATCH_PREFIX),
        };
        assert_eq!(absent.remove(), Ok(()), "a scratch ref that never existed is gone");
        std::mem::forget(absent);

        let present = super::Scratch {
            refs: &refs,
            name: format!("{}1-1-0b", super::SCRATCH_PREFIX),
        };
        git(tmp.path(), &["update-ref", &present.name, &head]);
        assert_eq!(present.remove(), Ok(()));
        assert!(!exists(tmp.path(), &present.name), "a present scratch ref is deleted");
        std::mem::forget(present);

        let kept = super::Scratch {
            refs: &refs,
            name: format!("{}1-1-0c", super::SCRATCH_PREFIX),
        };
        git(tmp.path(), &["update-ref", &kept.name, &head]);
        git(tmp.path(), &["config", "core.repositoryformatversion", "99"]);
        let reason = kept.remove().expect_err("git refused both the delete and the probe");
        assert!(
            reason.contains(&kept.name) && reason.contains("repo version"),
            "the report names the ref and git's refusal: {reason}"
        );
        std::mem::forget(kept);
        // Git refuses the repository itself now, so restore its format through the file.
        git(
            tmp.path(),
            &["config", "--file", ".git/config", "core.repositoryformatversion", "0"],
        );
        assert!(
            exists(tmp.path(), &format!("{}1-1-0c", super::SCRATCH_PREFIX)),
            "the refused scratch ref really is still there; calling it gone would leak it silently"
        );
    }

    #[test]
    fn a_stale_scratch_ref_that_cannot_be_deleted_is_reported() {
        let tmp = repo();
        let refs = BritRefManager::new(tmp.path()).expect("repository");
        let head = git(tmp.path(), &["rev-parse", "HEAD"]);
        let stale = format!("{}424242-{}-0123abcd", super::SCRATCH_PREFIX, super::unix_now() - 7200);
        git(tmp.path(), &["update-ref", &stale, &head]);
        // A held packed-refs lock makes the delete fail while the ref stays.
        git(tmp.path(), &["config", "core.packedRefsTimeout", "0"]);
        let lock = tmp.path().join(".git/packed-refs.lock");
        std::fs::write(&lock, "").expect("lock file");

        let failures = refs.sweep_stale_scratch().expect("git runs");
        assert_eq!(failures.len(), 1, "the failed delete is reported: {failures:?}");
        assert!(
            failures[0].contains(&stale) && failures[0].contains("packed-refs.lock"),
            "the report names the ref and git's reason: {}",
            failures[0]
        );
        assert!(exists(tmp.path(), &stale));

        std::fs::remove_file(&lock).expect("unlock");
        assert_eq!(refs.sweep_stale_scratch().expect("git runs"), Vec::<String>::new());
        assert!(
            !exists(tmp.path(), &stale),
            "once the lock is released the sweep deletes it"
        );
    }
}
