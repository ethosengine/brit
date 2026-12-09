//! Derivation notes stored as append-only blob refs (station C, slice C2).

use std::process::Command;

use brit_epr::{
    elohim::{
        attestation::derivation::DerivationNote,
        refs::{BritRefManager, HeldReason, Lookup, RefError},
    },
    engine::signing::AgentKey,
};
use tempfile::TempDir;

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.email=test@test.com", "-c", "user.name=test"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo() -> TempDir {
    let tmp = TempDir::new().unwrap();
    git(tmp.path(), &["init", "--initial-branch=main"]);
    git(tmp.path(), &["commit", "--allow-empty", "-m", "init"]);
    tmp
}

fn key(dir: &TempDir) -> AgentKey {
    AgentKey::generate(&dir.path().join("keys").join("k")).unwrap()
}

/// Write raw bytes as the blob behind `refs/notes/brit/derivation/<cid>`.
fn plant(dir: &std::path::Path, cid: &str, bytes: &[u8]) {
    let blob_path = dir.join("planted.bin");
    std::fs::write(&blob_path, bytes).unwrap();
    let oid = git(dir, &["hash-object", "-w", blob_path.to_str().unwrap()]);
    git(dir, &["update-ref", &format!("refs/notes/brit/derivation/{cid}"), &oid]);
}

#[test]
fn put_then_get_verifies_and_carries_the_exact_body() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let body = b"\xa1\x61x\x01 not decoded by brit".to_vec();
    let note = DerivationNote::sign(body.clone(), &key(&tmp));
    let cid = mgr.put_derivation_note(&note).unwrap();
    match mgr.get_derivation_note(&cid).unwrap() {
        Lookup::Verified(back) => assert_eq!(back.body, body),
        other => panic!("expected verified, got {other:?}"),
    }
}

#[test]
fn putting_the_same_note_twice_is_a_no_op() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    let first = mgr.put_derivation_note(&note).unwrap();
    assert_eq!(mgr.put_derivation_note(&note).unwrap(), first);
}

#[test]
fn a_stored_note_is_never_replaced() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let k = key(&tmp);
    let note = DerivationNote::sign(b"body".to_vec(), &k);
    let cid = mgr.put_derivation_note(&note).unwrap();
    // Other bytes already at that ref: the write refuses instead of moving it.
    let other = DerivationNote::sign(b"other".to_vec(), &k);
    let other_bytes = serde_ipld_dagcbor::to_vec(&other).unwrap();
    plant(tmp.path(), &cid, &other_bytes);
    assert!(matches!(mgr.put_derivation_note(&note), Err(RefError::Exists(_))));
}

#[test]
fn absent_cid_is_absent() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    assert_eq!(mgr.get_derivation_note("bafyreimissing").unwrap(), Lookup::Absent);
}

#[test]
fn a_note_under_another_cid_does_not_verify() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    let bytes = serde_ipld_dagcbor::to_vec(&note).unwrap();
    plant(tmp.path(), "bafyreiwrongplace", &bytes);
    assert!(matches!(
        mgr.get_derivation_note("bafyreiwrongplace").unwrap(),
        Lookup::Unverifiable { .. }
    ));
}

#[test]
fn a_tampered_body_does_not_verify() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let mut note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    note.body = b"BODY".to_vec();
    let cid = note.compute_cid().unwrap().to_string();
    plant(tmp.path(), &cid, &serde_ipld_dagcbor::to_vec(&note).unwrap());
    assert!(matches!(
        mgr.get_derivation_note(&cid).unwrap(),
        Lookup::Unverifiable { .. }
    ));
    assert!(matches!(
        mgr.put_derivation_note(&note),
        Err(RefError::WouldNotVerify { .. })
    ));
}

#[test]
fn an_unknown_epoch_is_held() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let mut note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    note.epoch = 9;
    let cid = note.compute_cid().unwrap().to_string();
    plant(tmp.path(), &cid, &serde_ipld_dagcbor::to_vec(&note).unwrap());
    assert!(matches!(
        mgr.get_derivation_note(&cid).unwrap(),
        Lookup::Held {
            reason: HeldReason::Epoch(9),
            ..
        }
    ));
}
