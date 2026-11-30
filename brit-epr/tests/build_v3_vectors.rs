//! Frozen Ed25519 evidence for the commit-bound build format.
#![cfg(feature = "elohim-protocol")]

use brit_epr::{
    elohim::{
        attestation::{
            build::{BuildBody, BuildBodyV3, BuildNote},
            note::EnvelopeNote,
        },
        refs::{read_verified, Admission},
    },
    engine::{cid::BritCid, signing::AgentKey},
};
use elohim_epr::signature::signing_transcript;
use gix_error::TestResult;
use serde_json::json;

const STEP: &str = "test:signature-vectors";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn fixed_note() -> TestResult<EnvelopeNote<BuildBodyV3>> {
    let keys = tempfile::TempDir::new()?;
    let path = keys.path().join("agent-key");
    std::fs::write(&path, [7; 32])?;
    let key = AgentKey::load(&path)?;
    Ok(EnvelopeNote::sign(
        BuildBodyV3 {
            commit: COMMIT.into(),
            manifest_cid: BritCid::compute_bytes(b"manifest"),
            step_name: STEP.into(),
            inputs_hash: "closure-1".into(),
            output_cid: BritCid::compute(&[0xa0]),
            agent_id: key.agent_id(),
            hardware_profile: json!({"arch": "x86_64"}),
            build_duration_ms: 1200,
            built_at: "2026-11-06T00:00:00Z".into(),
            success: true,
        },
        &key,
    )?)
}

#[test]
fn frozen_build_note_reproduces_transcript_bytes_and_cid() -> TestResult {
    let note = fixed_note()?;
    let transcript = signing_transcript(
        b"brit:build@3:",
        3,
        0,
        &note.key,
        &serde_ipld_dagcbor::to_vec(&note.body)?,
    )?;
    assert_eq!(
        transcript,
        include_bytes!("fixtures/frozen-v3/build-note.preimage.bin"),
        "the signing transcript is frozen"
    );

    let stored = include_bytes!("fixtures/frozen-v3/build-note.json");
    let encoded = format!("{}\n", serde_json::to_value(&note)?);
    assert_eq!(encoded.as_bytes(), stored, "the Git note blob is frozen");
    let admission = read_verified(stored, |_: &BuildBody| Ok(()));
    let Admission::Verified(note @ BuildNote::Next(_)) = admission else {
        panic!("expected a verified epoch-3 note, got {admission:?}");
    };
    assert_eq!(note.view()?["commit"], COMMIT, "the view exposes the signed commit");
    assert_eq!(
        note.compute_cid()?.to_string(),
        include_str!("fixtures/frozen-v3/build-note.cid").trim(),
        "the CID of the whole signed note is frozen"
    );
    Ok(())
}

#[test]
fn changing_the_signed_commit_invalidates_the_signature() -> TestResult {
    let mut note = fixed_note()?;
    note.body.commit = "fedcba9876543210fedcba9876543210fedcba98".into();
    let admission = read_verified(&serde_json::to_vec(&note)?, |_: &BuildBody| Ok(()));
    assert!(
        matches!(&admission, Admission::Invalid { reason } if reason.starts_with("signature does not verify")),
        "a changed signed commit must fail signature verification: {admission:?}"
    );
    Ok(())
}
