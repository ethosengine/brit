//! `build` subcommand — put/get/list build attestation refs.

use std::{path::Path, process::Command};

use anyhow::Context;
use brit_epr::{
    elohim::{
        attestation::{
            build::{BuildBody, BuildBodyV3, BuildNote},
            note::{EnvelopeBody, EnvelopeNote},
        },
        refs::BritRefManager,
    },
    engine::{content_node::ContentNode, object_store::LocalObjectStore, signing::AgentKey},
};

use crate::BuildEpoch;

/// Where the manifest CID comes from: given, or derived from the manifest file's bytes.
pub enum ManifestSource {
    Cid(String),
    File(std::path::PathBuf),
}

/// Where the output CID comes from: given, or the CID of a verdict node stored for a step
/// that produced no artifact (a gate records what it observed, addressed like anything else).
pub enum OutputSource {
    Cid(String),
    VerdictJson(String),
}

/// A step's observed verdict, stored so the output CID an attestation names resolves to the
/// bytes it describes. The value is whatever the gate chose to record (exit, seconds, jobs).
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GateVerdictContentNode {
    step_name: String,
    verdict: serde_json::Value,
}

impl ContentNode for GateVerdictContentNode {
    fn content_type(&self) -> &'static str {
        "brit.gate-verdict"
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one argument per CLI flag of the put verb; main.rs destructures them from clap"
)]
pub fn put(
    repo: &Path,
    step: &str,
    manifest: ManifestSource,
    output: OutputSource,
    inputs_hash: &str,
    success: bool,
    hardware: &str,
    duration_ms: u64,
    commit: &str,
    epoch: BuildEpoch,
    json: bool,
) -> anyhow::Result<()> {
    let refs = BritRefManager::new(repo)?;
    // Pin the signature and attachment to the same full ID even if the revision moves.
    let commit_id = resolve_commit(repo, commit)?;
    let writing = match epoch {
        BuildEpoch::Two => BuildBody::EPOCH,
        BuildEpoch::Three => BuildBodyV3::EPOCH,
    };
    let (cid, receipt) = refs.put_build_ref_with(step, &commit_id, writing, |commit_id| -> anyhow::Result<_> {
        let git_dir = crate::git_dir::common_git_dir(repo)?;
        let key_path = crate::git_dir::agent_key_path(repo)?;
        let agent_key = AgentKey::load_or_generate(&key_path)?;
        let store = LocalObjectStore::for_git_dir(&git_dir);

        let hardware_profile: serde_json::Value =
            serde_json::from_str(hardware).map_err(|e| anyhow::anyhow!("invalid --hardware JSON: {e}"))?;

        let manifest_cid: brit_epr::engine::cid::BritCid = match manifest {
            ManifestSource::Cid(cid) => cid
                .parse()
                .map_err(|e| anyhow::anyhow!("invalid --manifest CID: {e:?}"))?,
            ManifestSource::File(path) => {
                // A manifest file is payload bytes: the byte profile (`bafkr4i…`).
                std::fs::File::open(&path)
                    .and_then(brit_epr::engine::cid::BritCid::compute_bytes_reader)
                    .map_err(|e| anyhow::anyhow!("cannot read --manifest-path {}: {e}", path.display()))?
            }
        };
        let output_cid: brit_epr::engine::cid::BritCid = match output {
            OutputSource::Cid(cid) => cid
                .parse()
                .map_err(|e| anyhow::anyhow!("invalid --output CID: {e:?}"))?,
            OutputSource::VerdictJson(json) => {
                let verdict: serde_json::Value =
                    serde_json::from_str(&json).map_err(|e| anyhow::anyhow!("invalid --output-json: {e}"))?;
                store.put(&GateVerdictContentNode {
                    step_name: step.to_string(),
                    verdict,
                })?
            }
        };

        let built_at = chrono::Utc::now().to_rfc3339();

        let body = BuildBodyV3 {
            commit: commit_id.to_owned(),
            manifest_cid,
            step_name: step.to_string(),
            inputs_hash: inputs_hash.to_string(),
            output_cid,
            agent_id: agent_key.agent_id(),
            hardware_profile,
            build_duration_ms: duration_ms,
            built_at,
            success,
        };
        let (cid, note) = match epoch {
            BuildEpoch::Two => {
                let note = EnvelopeNote::sign(body.into(), &agent_key)?;
                (store.put(&note)?, BuildNote::Envelope(note))
            }
            BuildEpoch::Three => {
                let note = EnvelopeNote::sign(body, &agent_key)?;
                (store.put(&note)?, BuildNote::Next(note))
            }
        };

        let receipt = json.then(|| {
            let body = note.body();
            serde_json::json!({
                "cid": cid.to_string(),
                "agentId": body.agent_id,
                "builtAt": body.built_at,
                "step": body.step_name,
                "commit": commit_id,
            })
        });
        Ok((note, (cid, receipt)))
    })?;
    if matches!(epoch, BuildEpoch::Two) {
        eprintln!(
            "brit build put: writing brit.build@2 by request (--epoch 2 / BRIT_BUILD_EPOCH=2); this opt-down is temporary and will be removed in a later release"
        );
    }
    if let Some(receipt) = receipt {
        brit_epr::outln!("{receipt}")?;
    } else {
        brit_epr::outln!("{cid}")?;
    }
    Ok(())
}

fn resolve_commit(repo: &Path, rev: &str) -> anyhow::Result<String> {
    let output = Command::new("git")
        .current_dir(repo)
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ])
        .output()
        .with_context(|| format!("failed to run git rev-parse for {rev}"))?;
    if !output.status.success() {
        anyhow::bail!(
            "cannot resolve commit {rev}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let commit_id = std::str::from_utf8(&output.stdout).context("git rev-parse did not return a UTF-8 commit ID")?;
    Ok(commit_id.trim().to_owned())
}

/// Print the verified build attestation with its canonical `cid` on `commit`, or the miss line.
pub fn get(repo: &Path, step: &str, commit: &str) -> anyhow::Result<()> {
    let refs = BritRefManager::new(repo)?;
    crate::lookup_out::print(
        refs.get_build_ref(step, commit)?,
        &format!("no build ref found for step={step} commit={commit}"),
    )
}

/// Print every verified attestation for `step` whose inputs hash equals `inputs_hash`, across
/// every commit that carried one, as a JSON array of `{commit, attestation}` — `[]` when none.
/// `attestation` is the note's view ([`brit_epr::elohim::attestation::note::VersionedNote::view`]):
/// a frozen note as stored; an envelope note as its body plus `epoch`, `scheme`, `key`, `sig`.
/// Both views also include the canonical `cid` of the verified note.
/// Each note that failed verification is dropped and named on stderr as
/// `unverifiable: <commit> <reason>`; each note this reader holds (an epoch or scheme it does not
/// implement) is dropped and named as `held: <commit> <reason>`. A note attached to a different
/// commit than it signed is dropped and named as `misplaced-attestation: <commit> <reason>`.
/// Exit 0 when Git answers the scan.
pub fn find(repo: &Path, step: &str, inputs_hash: &str) -> anyhow::Result<()> {
    let refs = BritRefManager::new(repo)?;
    let scan = refs.find_build_by_inputs(step, inputs_hash)?;
    let rows = scan
        .verified
        .into_iter()
        .map(|(commit, note)| {
            let attestation = crate::lookup_out::view_with_cid(&note)?;
            Ok(serde_json::json!({ "commit": commit, "attestation": attestation }))
        })
        .collect::<anyhow::Result<Vec<serde_json::Value>>>()?;
    brit_epr::outln!("{}", serde_json::to_string(&rows)?)?;
    for (commit, reason) in &scan.unverifiable {
        crate::lookup_out::unverifiable(commit, reason);
    }
    for (commit, reason) in &scan.held {
        crate::lookup_out::held(commit, *reason);
    }
    for (commit, reason) in &scan.misplaced {
        crate::lookup_out::misplaced_attestation(commit, reason);
    }
    Ok(())
}

pub fn list(repo: &Path) -> anyhow::Result<()> {
    let refs = BritRefManager::new(repo)?;
    for name in refs.list_build_refs(None)? {
        brit_epr::outln!("{name}")?;
    }
    Ok(())
}
