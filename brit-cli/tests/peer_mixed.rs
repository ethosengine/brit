//! Public CLI observations of one consumer, its nested checkout and a parallel producer.
#![cfg(unix)]
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn fixture(root: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    gix_testtools::configure_git_environment(&mut cmd, root);
    let out = cmd.current_dir(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn call(root: &Path, state: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brit"));
    gix_testtools::configure_git_environment(&mut cmd, root);
    cmd.current_dir(root)
        .env("XDG_STATE_HOME", state)
        .arg("peer")
        .args(args)
        .output()
        .unwrap()
}
fn read(root: &Path, state: &Path, args: &[&str]) -> Value {
    let out = call(root, state, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn explicit_association_distinguishes_gitlink_index_checkout_and_candidate() {
    let tmp = gix_testtools::tempfile::tempdir().unwrap();
    let base = tmp.path();
    let a = base.join("consumer");
    let b = base.join("producer");
    let state = base.join("private");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fixture(&b, &["init", "-q"]);
    fs::write(b.join("lib"), "one").unwrap();
    fixture(&b, &["add", "lib"]);
    fixture(&b, &["commit", "-qm", "one"]);
    let first = fixture(&b, &["rev-parse", "HEAD"]);
    fixture(&a, &["init", "-q"]);
    fixture(
        &a,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            b.to_str().unwrap(),
            "dependency",
        ],
    );
    fixture(&a, &["commit", "-qm", "select one"]);
    let nested = a.join("dependency");
    let before = read(&a, &state, &["status", "--json"]);
    assert_eq!(before["gitlinks"][0]["representation"], "gitlink-only");
    assert!(before["pairs"].as_array().unwrap().is_empty());
    assert!(!call(&a, &state, &["attach", "dependency"]).status.success());
    read(&a, &state, &["attach", "dependency", "--gitlink", "dependency"]);
    let reverse = read(&nested, &state, &["status", "--json"]);
    assert_eq!(reverse["pairs"][0]["representations"][0], "linked-nested");
    read(&a, &state, &["attach", "../producer", "--gitlink", "dependency"]);
    fs::write(b.join("lib"), "two").unwrap();
    fixture(&b, &["commit", "-qam", "two"]);
    let second = fixture(&b, &["rev-parse", "HEAD"]);
    fixture(&a, &["update-index", "--cacheinfo", "160000", &second, "dependency"]);
    fs::write(nested.join("lib"), "local").unwrap();
    let diff = read(&b, &state, &["diff", "../consumer"]);
    assert_eq!(diff["gitlink"]["representation"], "parallel-sibling");
    assert_eq!(diff["gitlink"]["commit"], first);
    assert_eq!(diff["gitlink"]["indexCommit"], second);
    assert_eq!(diff["gitlink"]["nested"]["state"]["commit"], first);
    assert_eq!(diff["gitlink"]["nested"]["state"]["dirty"], true);
    assert_eq!(diff["commits"]["candidateOnly"], serde_json::json!([second]));
    assert!(diff["commits"]["selectedOnly"].as_array().unwrap().is_empty());

    fixture(&a, &["update-index", "--force-remove", "dependency"]);
    let mut cmd = Command::new("git");
    gix_testtools::configure_git_environment(&mut cmd, &a);
    let mut child = cmd
        .current_dir(&a)
        .args(["update-index", "--index-info"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "160000 {first} 1\tdependency\n160000 {second} 2\tdependency\n160000 {first} 3\tdependency"
    )
    .unwrap();
    assert!(child.wait().unwrap().success());
    let status = read(&a, &state, &["status", "--json"]);
    assert!(status["gitlinks"][0]["indexCommit"].is_null());
    assert_eq!(
        status["gitlinks"][0]["indexStages"],
        serde_json::json!({"base":first,"ours":second,"theirs":first})
    );
    fs::rename(&nested, base.join("disconnected")).unwrap();
    let status = read(&a, &state, &["status", "--json"]);
    assert_eq!(status["gitlinks"][0]["nested"]["available"], false);
    read(&a, &state, &["detach", "dependency"]);
    read(&a, &state, &["detach", "../producer"]);
    assert!(read(&a, &state, &["status", "--json"])["pairs"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(fs::read(base.join("disconnected/lib")).unwrap(), b"local");
    assert!(fixture(&a, &["ls-files", "--unmerged"]).contains(&second));
}
