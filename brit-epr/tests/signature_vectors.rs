//! Frozen Ed25519 evidence from brit 0.3.15 with ed25519-dalek 2.2.0.
//!
//! A one-off integration test loaded a 32-byte seed of repeated `0x07`, built the
//! fixed `build_body` below, and signed it with `EnvelopeNote::sign`. It called
//! `BuildNote::compute_cid` on the signed note and `BritRefManager::put_build_ref`
//! on an empty commit in a disposable repository. It copied the stdout of
//! `git notes --ref refs/notes/brit/build/test%3Asignature-vectors show HEAD`
//! verbatim to `build-note.json`, including the final newline, and saved the
//! CID and the signing transcript alongside it.
#![cfg(feature = "elohim-protocol")]

use brit_epr::{
    elohim::{
        attestation::{
            build::{BuildBody, BuildNote},
            note::NoteBody,
        },
        refs::{read_verified, Admission},
    },
    engine::{
        cid::BritCid,
        content_node::ContentNode,
        signing::{verify_signature, AgentKey},
    },
};
use elohim_epr::signature::{signing_transcript, Multikey};
use gix_error::TestResult;
use serde_json::json;
use tempfile::TempDir;

const STEP: &str = "test:signature-vectors";
const FROZEN_NOTE: &[u8] = include_bytes!("fixtures/frozen-v2/build-note.json");
const FROZEN_PREIMAGE: &[u8] = include_bytes!("fixtures/frozen-v2/build-note.preimage.bin");
const ORIGIN_NOTE: &[u8] = include_bytes!("fixtures/frozen-v2/origin-ci-elohim-eprfs.json");

fn seeded_key(dir: &TempDir, seed: &[u8]) -> TestResult<AgentKey> {
    let path = dir.path().join("agent-key");
    std::fs::write(&path, seed)?;
    Ok(AgentKey::load(&path)?)
}

fn build_body(agent_id: &str) -> BuildBody {
    BuildBody {
        manifest_cid: BritCid::compute_bytes(b"manifest"),
        step_name: STEP.into(),
        inputs_hash: "closure-1".into(),
        output_cid: BritCid::compute(&[0xa0]),
        agent_id: agent_id.into(),
        hardware_profile: json!({"arch": "x86_64"}),
        build_duration_ms: 1200,
        built_at: "2026-11-06T00:00:00Z".into(),
        success: true,
    }
}

fn build_preimage(body: &BuildBody, key: &AgentKey) -> TestResult<Vec<u8>> {
    let multikey = Multikey::ed25519(&key.public_key_bytes());
    let body_cbor = serde_ipld_dagcbor::to_vec(body)?;
    Ok(signing_transcript(
        BuildBody::DOMAIN,
        2,
        0,
        multikey.as_bytes(),
        &body_cbor,
    )?)
}

fn check_vector(key: &AgentKey, payload: &[u8], pubkey_hex: &str, signature_hex: &str) -> TestResult {
    assert_eq!(
        hex::encode(key.verifying_key().to_bytes()),
        pubkey_hex,
        "the seed derives the frozen public key"
    );
    assert_eq!(key.sign(payload), signature_hex, "the hex signature is deterministic");
    assert_eq!(
        hex::encode(key.sign_raw(payload)),
        signature_hex,
        "the raw signature matches the same frozen bytes"
    );
    assert!(
        verify_signature(payload, signature_hex, pubkey_hex)?,
        "the frozen signature verifies"
    );

    let mut changed_signature = hex::decode(signature_hex)?;
    changed_signature[0] ^= 1;
    assert!(
        !verify_signature(payload, &hex::encode(changed_signature), pubkey_hex)?,
        "flipping one signature bit invalidates it"
    );

    let mut changed_payload = payload.to_vec();
    if let Some(first) = changed_payload.first_mut() {
        *first ^= 1;
    } else {
        // The empty message has no bit to flip. Supply a single set bit.
        changed_payload.push(1);
    }
    assert!(
        !verify_signature(&changed_payload, signature_hex, pubkey_hex)?,
        "the signature is invalid for the changed payload"
    );
    Ok(())
}

#[test]
fn rfc8032_test_1() -> TestResult {
    // https://www.rfc-editor.org/rfc/rfc8032.html#section-7.1
    let keys = TempDir::new()?;
    let seed = hex::decode(
        "9d61b19deffd5a60ba844af492ec2cc4\
         4449c5697b326919703bac031cae7f60",
    )?;
    let key = seeded_key(&keys, &seed)?;
    check_vector(
        &key,
        b"",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
         5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    )
}

#[test]
fn brit_message_vector() -> TestResult {
    let keys = TempDir::new()?;
    let key = seeded_key(&keys, &[0; 32])?;
    check_vector(
        &key,
        b"brit",
        "3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29",
        "a6008f2a288d506bcdeb6ba903021cb193276aad8ae486d7c3fc9468aebfeb713\
         cb6781f1c015cae0bbc1d72e8acff4df56f7a02535e8f482c107e35e308cd0f",
    )
}

#[test]
fn build_note_preimage_vector() -> TestResult {
    let keys = TempDir::new()?;
    let key = seeded_key(&keys, &[7; 32])?;
    let body = build_body(&key.agent_id());
    let preimage = build_preimage(&body, &key)?;
    assert_eq!(preimage, FROZEN_PREIMAGE, "the canonical signing transcript is frozen");
    check_vector(
        &key,
        &preimage,
        "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c",
        "23c00fb1a72dca3dfc5edd601ab189bb24eed28d7430b5b3d2bc6cfaa238464b1\
         23b5bc8d93dcea72968dc9f95c6fe6c4ee440b2dbc732ed4b94032eea175d00",
    )
}

fn read_build(bytes: &[u8], step: &str) -> Admission<BuildNote> {
    // This is the verified reader and step binding used by BritRefManager::get_build_ref.
    read_verified(bytes, |body: &BuildBody| {
        if body.step_name == step {
            Ok(())
        } else {
            Err(format!("stepName {:?} does not match {step:?}", body.step_name))
        }
    })
}

#[test]
fn frozen_build_note_verifies_and_keeps_its_cid() -> TestResult {
    let admission = read_build(FROZEN_NOTE, STEP);
    let Admission::Verified(BuildNote::Envelope(mut note)) = admission else {
        panic!("expected a verified envelope, got {admission:?}");
    };
    assert_eq!(note.epoch, 2, "the frozen note uses epoch 2");
    assert_eq!(
        note.compute_cid()?.to_string(),
        include_str!("fixtures/frozen-v2/build-note.cid").trim(),
        "the CID identifies the signed note"
    );

    note.body.success = !note.body.success;
    let tampered = serde_json::to_vec(&note)?;
    let admission = read_build(&tampered, STEP);
    assert!(
        matches!(&admission, Admission::Invalid { reason } if reason.starts_with("signature does not verify")),
        "altering a signed field must fail signature verification, got {admission:?}"
    );
    Ok(())
}

#[test]
fn origin_ci_build_note_verifies() {
    let admission = read_build(ORIGIN_NOTE, "ci:elohim-eprfs");
    let Admission::Verified(BuildNote::Envelope(note)) = admission else {
        panic!("expected a verified envelope, got {admission:?}");
    };
    assert_eq!(note.epoch, 2, "the CI note uses epoch 2");
}
