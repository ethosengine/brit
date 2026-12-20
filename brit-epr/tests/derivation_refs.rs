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

const DEVICE: &str = "did:key:z6MkTestDevice";
const KEY: &str = "bafyreiderivationkey";
const REF: &str = "refs/notes/brit/devices/did%3Akey%3Az6MkTestDevice/derivation";

/// Commit raw bytes at `<KEY>/<cid>` in the device's derivation ref, bypassing every check.
fn plant(dir: &std::path::Path, cid: &str, bytes: &[u8]) {
    let blob_path = dir.join("planted.bin");
    std::fs::write(&blob_path, bytes).unwrap();
    let blob = git(dir, &["hash-object", "-w", blob_path.to_str().unwrap()]);
    let index = dir.join("planted.index");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .env("GIT_INDEX_FILE", &index)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let tip = Command::new("git")
        .args(["rev-parse", "--verify", "-q", REF])
        .current_dir(dir)
        .output()
        .unwrap();
    let tip = String::from_utf8_lossy(&tip.stdout).trim().to_string();
    if tip.is_empty() {
        run(&["read-tree", "--empty"]);
    } else {
        run(&["read-tree", &tip]);
    }
    run(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},{KEY}/{cid}"),
    ]);
    let tree = run(&["write-tree"]);
    let mut args = vec!["commit-tree", tree.as_str(), "-m", "planted"];
    if !tip.is_empty() {
        args.extend(["-p", tip.as_str()]);
    }
    let commit = run(&args);
    git(dir, &["update-ref", REF, &commit]);
}

#[test]
fn put_then_get_verifies_and_carries_the_exact_body() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let body = b"\xa1\x61x\x01 not decoded by brit".to_vec();
    let note = DerivationNote::sign(body.clone(), &key(&tmp));
    let cid = mgr.put_derivation_note(DEVICE, KEY, &note).unwrap();
    match mgr.get_derivation_note(DEVICE, KEY, &cid).unwrap() {
        Lookup::Verified(back) => assert_eq!(back.body, body),
        other => panic!("expected verified, got {other:?}"),
    }
}

#[test]
fn putting_the_same_note_twice_is_a_no_op() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    let first = mgr.put_derivation_note(DEVICE, KEY, &note).unwrap();
    assert_eq!(mgr.put_derivation_note(DEVICE, KEY, &note).unwrap(), first);
}

#[test]
fn a_stored_note_is_never_replaced() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let k = key(&tmp);
    let note = DerivationNote::sign(b"body".to_vec(), &k);
    let cid = mgr.put_derivation_note(DEVICE, KEY, &note).unwrap();
    // Other bytes already at that ref: the write refuses instead of moving it.
    let other = DerivationNote::sign(b"other".to_vec(), &k);
    let other_bytes = serde_ipld_dagcbor::to_vec(&other).unwrap();
    plant(tmp.path(), &cid, &other_bytes);
    assert!(matches!(
        mgr.put_derivation_note(DEVICE, KEY, &note),
        Err(RefError::Exists(_))
    ));
}

#[test]
fn absent_cid_is_absent() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    assert_eq!(
        mgr.get_derivation_note(DEVICE, KEY, "bafyreimissing").unwrap(),
        Lookup::Absent
    );
}

#[test]
fn a_note_under_another_cid_does_not_verify() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    let bytes = serde_ipld_dagcbor::to_vec(&note).unwrap();
    plant(tmp.path(), "bafyreiwrongplace", &bytes);
    assert!(matches!(
        mgr.get_derivation_note(DEVICE, KEY, "bafyreiwrongplace").unwrap(),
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
        mgr.get_derivation_note(DEVICE, KEY, &cid).unwrap(),
        Lookup::Unverifiable { .. }
    ));
    assert!(matches!(
        mgr.put_derivation_note(DEVICE, KEY, &note),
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
        mgr.get_derivation_note(DEVICE, KEY, &cid).unwrap(),
        Lookup::Held {
            reason: HeldReason::Epoch(9),
            ..
        }
    ));
}

#[test]
fn records_side_by_side_under_one_key_both_stay_and_the_ref_only_moves_forward() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let k = key(&tmp);
    let first = mgr
        .put_derivation_note(DEVICE, KEY, &DerivationNote::sign(b"one".to_vec(), &k))
        .unwrap();
    let tip = git(tmp.path(), &["rev-parse", REF]);
    let second = mgr
        .put_derivation_note(DEVICE, KEY, &DerivationNote::sign(b"two".to_vec(), &k))
        .unwrap();
    git(tmp.path(), &["merge-base", "--is-ancestor", &tip, REF]);
    let scan = mgr.list_derivation_notes(DEVICE, KEY).unwrap();
    let mut cids: Vec<_> = scan
        .verified
        .iter()
        .map(|(at, _)| at.rsplit('/').next().unwrap().to_string())
        .collect();
    cids.sort();
    let mut want = vec![first, second];
    want.sort();
    assert_eq!(cids, want);
}

#[test]
fn a_malformed_device_or_key_is_refused() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    assert!(mgr.put_derivation_note("not-a-did", KEY, &note).is_err());
    assert!(mgr.put_derivation_note("did:key:a/b", KEY, &note).is_err());
    assert!(mgr.put_derivation_note(DEVICE, "../escape", &note).is_err());
    // `%` would let two DIDs share one ref name (`a:b` and `a%3Ab`).
    assert!(mgr.put_derivation_note("did:key:a%3Ab", KEY, &note).is_err());
}

#[test]
fn appends_under_another_key_keep_every_earlier_key() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let k = key(&tmp);
    let first = mgr
        .put_derivation_note(DEVICE, KEY, &DerivationNote::sign(b"one".to_vec(), &k))
        .unwrap();
    mgr.put_derivation_note(DEVICE, "bafyreiotherkey", &DerivationNote::sign(b"two".to_vec(), &k))
        .unwrap();
    assert!(matches!(
        mgr.get_derivation_note(DEVICE, KEY, &first).unwrap(),
        Lookup::Verified(_)
    ));
}

#[test]
fn future_frame_with_an_extra_field_is_held_before_strict_decode() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let mut note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    note.epoch = 9;
    let mut bytes = serde_ipld_dagcbor::to_vec(&note).unwrap();
    // Canonical six-entry map with a new one-letter field before "key".
    assert_eq!(bytes[0], 0xa5);
    bytes.splice(..1, [0xa6, 0x61, b'x', 1]);
    let cid = brit_epr::engine::cid::BritCid::compute(&bytes).to_string();
    plant(tmp.path(), &cid, &bytes);
    assert!(matches!(
        mgr.get_derivation_note(DEVICE, KEY, &cid).unwrap(),
        Lookup::Held {
            reason: HeldReason::Epoch(9),
            ..
        }
    ));
}

#[test]
fn current_frame_rejects_unsigned_ext_and_unknown_fields() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let k = key(&tmp);
    let note = DerivationNote::sign(b"body".to_vec(), &k);
    for field in [b"ext", b"foo"] {
        let mut bytes = serde_ipld_dagcbor::to_vec(&note).unwrap();
        bytes.splice(..1, [0xa6, 0x63, field[0], field[1], field[2], 0xa0]);
        let cid = brit_epr::engine::cid::BritCid::compute(&bytes).to_string();
        plant(tmp.path(), &cid, &bytes);
        assert!(matches!(
            mgr.get_derivation_note(DEVICE, KEY, &cid).unwrap(),
            Lookup::Unverifiable { .. }
        ));
    }
    // An unrelated invalid entry cannot occupy the valid note's own path.
    let cid = mgr.put_derivation_note(DEVICE, KEY, &note).unwrap();
    assert!(matches!(mgr.get_derivation_note(DEVICE, KEY, &cid).unwrap(), Lookup::Verified(back) if back == note));
}

#[test]
fn repeated_epoch_is_invalid_even_when_the_first_epoch_is_unknown() {
    let tmp = repo();
    let mgr = BritRefManager::new(tmp.path()).unwrap();
    let note = DerivationNote::sign(b"body".to_vec(), &key(&tmp));
    let mut bytes = serde_ipld_dagcbor::to_vec(&note).unwrap();
    bytes.splice(..1, [0xa6, 0x65, b'e', b'p', b'o', b'c', b'h', 9]);
    let cid = brit_epr::engine::cid::BritCid::compute(&bytes).to_string();
    plant(tmp.path(), &cid, &bytes);
    assert!(matches!(
        mgr.get_derivation_note(DEVICE, KEY, &cid).unwrap(),
        Lookup::Unverifiable { .. }
    ));
}
