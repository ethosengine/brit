//! `brit-build-ref derivation put|show`: the body is signed and returned byte for byte.

use std::{path::PathBuf, process::Command};

fn bin() -> PathBuf {
    std::env::var_os("BRIT_BUILD_REF_BIN")
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_brit-build-ref")), PathBuf::from)
}

fn git(repo: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn put_then_show_returns_the_exact_body() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    git(repo, &["init", "--initial-branch=main"]);
    git(repo, &["commit", "--allow-empty", "-m", "init"]);
    let body: &[u8] = b"\xa2\x61a\x01\x61b\xf6 arbitrary bytes, never decoded";
    let body_in = repo.join("body.bin");
    std::fs::write(&body_in, body).unwrap();

    let put = Command::new(bin())
        .args(["--repo"])
        .arg(repo)
        .args([
            "derivation",
            "put",
            "--device",
            "did:key:z6MkT",
            "--key",
            "bafyreikey",
            "--body-file",
        ])
        .arg(&body_in)
        .output()
        .unwrap();
    assert!(put.status.success(), "put: {}", String::from_utf8_lossy(&put.stderr));
    let cid = String::from_utf8(put.stdout).unwrap().trim().to_string();
    assert!(cid.starts_with("bafy"), "cid: {cid}");

    let body_out = repo.join("out.bin");
    let show = Command::new(bin())
        .args(["--repo"])
        .arg(repo)
        .args([
            "derivation",
            "show",
            "--device",
            "did:key:z6MkT",
            "--key",
            "bafyreikey",
            &cid,
            "--body-out",
        ])
        .arg(&body_out)
        .output()
        .unwrap();
    assert!(show.status.success(), "show: {}", String::from_utf8_lossy(&show.stderr));
    let row: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(row["cid"], cid.as_str());
    assert_eq!(row["bodyLen"], body.len());
    assert_eq!(std::fs::read(&body_out).unwrap(), body);
    let hex: String = body
        .iter()
        .flat_map(|b| [b >> 4, b & 0xf])
        .map(|n| char::from_digit(n.into(), 16).unwrap())
        .collect();
    assert_eq!(row["bodyHex"], hex.as_str());
}

#[test]
fn show_of_an_unknown_cid_fails() {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), &["init", "--initial-branch=main"]);
    let show = Command::new(bin())
        .args(["--repo"])
        .arg(tmp.path())
        .args([
            "derivation",
            "show",
            "--device",
            "did:key:z6MkT",
            "--key",
            "bafyreikey",
            "bafyreimissing",
        ])
        .output()
        .unwrap();
    assert!(!show.status.success());
}

#[test]
fn stdin_signature_preserves_noncanonical_body_and_help_limits_the_claim() {
    use std::{io::Write, process::Stdio};
    let help = Command::new(bin())
        .args(["derivation", "put", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .contains("does not prove execution"));
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    git(repo, &["init", "--initial-branch=main"]);
    git(repo, &["commit", "--allow-empty", "-m", "init"]);
    // CBOR integer 1 in a non-minimal representation.
    let body = [0x18, 0x01];
    let scope = ["--device", "did:key:z6MkT", "--key", "bafyreikey"];
    let mut child = Command::new(bin())
        .arg("--repo")
        .arg(repo)
        .args(["derivation", "put"])
        .args(scope)
        .args(["--body-file", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&body).unwrap();
    let put = child.wait_with_output().unwrap();
    assert!(put.status.success());
    let cid = String::from_utf8(put.stdout).unwrap();
    let verified = Command::new(bin())
        .arg("--repo")
        .arg(repo)
        .args(["derivation", "show"])
        .args(scope)
        .arg(cid.trim())
        .output()
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let row: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(row["bodyHex"], "1801");
}
