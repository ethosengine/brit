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
    let both = read(&a, &state, &["status", "--json"]);
    assert_eq!(both["gitlinks"][0]["representation"], "mixed");
    assert_eq!(both["gitlinks"][0]["associations"].as_array().unwrap().len(), 2);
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

#[test]
fn ambiguous_locators_fork_cutover_and_rollback_preserve_each_checkout() {
    use std::os::unix::fs::PermissionsExt;
    let temp = gix_testtools::tempfile::tempdir().unwrap();
    let base = temp.path();
    let producer = base.join("producer");
    let consumer = base.join("consumer");
    let sibling = base.join("sibling");
    let private = base.join("state");
    for root in [&producer, &consumer] {
        fs::create_dir(root).unwrap();
        fixture(root, &["init", "-q"]);
    }
    fs::write(producer.join("lib"), "first").unwrap();
    fixture(&producer, &["add", "lib"]);
    fixture(&producer, &["commit", "-qm", "first"]);
    let first = fixture(&producer, &["rev-parse", "HEAD"]);
    fixture(base, &["clone", "-q", "producer", "sibling"]);
    for name in ["dep", "mirror"] {
        fixture(
            &consumer,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                producer.to_str().unwrap(),
                name,
            ],
        );
    }
    fs::write(
        consumer.join("check"),
        r#"#!/bin/sh
set -eu
case "$1" in nested) input="$PWD/dep/lib";; *) input="$BRIT_PEER_ROOT/lib";; esac
test "$(cat "$input")" = "$2"
printf '{"loadedPath":"%s","loadedBlob":"%s"}\n' "$input" "$(git hash-object "$input")"
"#,
    )
    .unwrap();
    fs::set_permissions(consumer.join("check"), fs::Permissions::from_mode(0o755)).unwrap();
    fixture(&consumer, &["add", "check"]);
    fixture(&consumer, &["commit", "-qm", "ship dependency"]);
    let shipped = fixture(&consumer, &["rev-parse", "HEAD"]);
    let pair = |args: &[&str]| read(&consumer, &private, args);
    pair(&["attach", "../sibling"]);
    let member = &pair(&["status", "--json"])["pairs"][0]["members"][0];
    assert!(member["gitlinks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|l| l["association"] == "ambiguous-origin"));
    assert!(!call(&consumer, &private, &["diff", "../sibling"]).status.success());
    pair(&["attach", "../sibling", "--gitlink", "dep"]);
    pair(&["check", "--peer", "../sibling", "--", "check", "peer", "first"]);
    assert!(!call(
        &consumer,
        &private,
        &["check", "--peer", "../sibling", "--", "check", "nested", "first"]
    )
    .status
    .success());
    fs::write(sibling.join("lib"), "fork").unwrap();
    fixture(&sibling, &["commit", "-qam", "fork"]);
    let fork = fixture(&sibling, &["rev-parse", "HEAD"]);
    fs::write(producer.join("lib"), "second").unwrap();
    fixture(&producer, &["commit", "-qam", "second"]);
    let second = fixture(&producer, &["rev-parse", "HEAD"]);
    fixture(&sibling, &["fetch", "-q", "origin"]);
    fixture(&consumer, &["update-index", "--cacheinfo", "160000", &second, "dep"]);
    fixture(&consumer, &["commit", "-qm", "select second"]);
    fixture(&sibling, &["remote", "set-url", "origin", "unused-private-alias"]);
    let diff = pair(&["diff", "../sibling"]);
    assert_eq!(diff["gitlink"]["association"], "explicit");
    assert_eq!(diff["commits"]["candidateOnly"], serde_json::json!([fork]));
    assert_eq!(diff["commits"]["selectedOnly"], serde_json::json!([second]));
    pair(&["check", "--peer", "../sibling", "--", "check", "peer", "fork"]);
    fixture(
        base,
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "-q",
            "--recursive",
            "consumer",
            "plain",
        ],
    );
    assert_eq!(fs::read(base.join("plain/dep/lib")).unwrap(), b"second");
    fixture(&consumer, &["update-index", "--cacheinfo", "160000", &first, "dep"]);
    fixture(&consumer, &["commit", "-qm", "restore selected release"]);
    assert_eq!(pair(&["diff", "../sibling"])["gitlink"]["commit"], first);
    fixture(&consumer, &["mv", "dep", "renamed"]);
    fixture(&consumer, &["commit", "-qm", "rename gitlink"]);
    assert_eq!(pair(&["diff", "../sibling"])["gitlink"]["representation"], "peer-only");
    pair(&["attach", "../sibling", "--gitlink", "renamed"]);
    assert_eq!(pair(&["diff", "../sibling"])["gitlink"]["path"], "renamed");
    fixture(&consumer, &["rm", "-fq", "renamed"]);
    fixture(
        &consumer,
        &["commit", "-qm", "fixture consumer retires nested dependency"],
    );
    assert_eq!(pair(&["diff", "../sibling"])["gitlink"]["representation"], "peer-only");
    pair(&["detach", "../sibling"]);
    pair(&["attach", "../sibling"]);
    assert_eq!(
        pair(&["status", "--json"])["pairs"][0]["representations"][0],
        "peer-only"
    );
    assert_eq!(fixture(&sibling, &["rev-parse", "HEAD"]), fork);
    fixture(&base.join("plain"), &["checkout", "-q", &shipped]);
    fixture(
        &base.join("plain"),
        &["-c", "protocol.file.allow=always", "submodule", "update", "--init"],
    );
    assert_eq!(fs::read(base.join("plain/dep/lib")).unwrap(), b"first");
}

#[test]
fn both_focuses_read_accepted_consumer_release_separately_from_head_and_index() {
    let tmp = gix_testtools::tempfile::tempdir().unwrap();
    let base = tmp.path();
    let consumer = base.join("consumer");
    let producer = base.join("producer");
    let private = base.join("private");
    for root in [&consumer, &producer] {
        fs::create_dir(root).unwrap();
        fixture(root, &["init", "-q"]);
    }
    let mut revisions = Vec::new();
    for name in ["released", "proposed", "staged"] {
        fs::write(producer.join("lib"), name).unwrap();
        fixture(&producer, &["add", "lib"]);
        fixture(&producer, &["commit", "-qm", name]);
        revisions.push(fixture(&producer, &["rev-parse", "HEAD"]));
    }
    let [released, proposed, staged] = &revisions[..] else {
        unreachable!()
    };
    let pin = |value: &str| {
        fixture(
            &consumer,
            &["update-index", "--add", "--cacheinfo", "160000", value, "dep"],
        );
    };
    pin(released);
    let reg =
        serde_json::json!({"tools":{"producer":{"source":{"repo":"producer","kind":"peer","path":"release.json"}}}});
    fs::write(consumer.join("registry.json"), reg.to_string()).unwrap();
    fs::write(
        consumer.join("release.json"),
        serde_json::json!({"repo":"producer","commit":released}).to_string(),
    )
    .unwrap();
    fixture(&consumer, &["add", "registry.json", "release.json"]);
    fixture(&consumer, &["commit", "-qm", "consumer accepts release"]);
    let accepted = fixture(&consumer, &["rev-parse", "HEAD"]);
    fixture(&consumer, &["branch", "accepted"]);
    fixture(&consumer, &["config", "epr.reviewTarget", "refs/heads/accepted"]);
    pin(proposed);
    fixture(&consumer, &["commit", "-qm", "developer previews newer pin"]);
    let conflict = fixture(&consumer, &["rev-parse", "HEAD"]);
    pin(staged);
    let scope = base.join("scope.json");
    let producer_cache = consumer.join("..").join("producer");
    fs::write(&scope,serde_json::json!({"repositories":{"consumer":{"cache":consumer,"acceptedRef":"refs/heads/accepted"},"producer":{"cache":producer_cache}},
        "edges":[{"from":"consumer","to":"producer","path":"dep","registry":"registry.json","tool":"producer"}]}).to_string()).unwrap();
    read(&consumer, &private, &["attach", "../producer", "--gitlink", "dep"]);
    let status = |root: &Path| {
        read(
            root,
            &private,
            &["status", "--json", "--scope", scope.to_str().unwrap()],
        )
    };
    let from_consumer = status(&consumer);
    let from_producer = status(&producer);
    assert_eq!(from_consumer["pairs"], from_producer["pairs"]);
    let edge = &from_consumer["pairs"][0]["acceptedSelections"]["edges"][0];
    assert_eq!(edge["acceptedRef"], "refs/heads/accepted");
    assert_eq!(edge["acceptedRevision"], accepted);
    assert_eq!(edge["releaseCommit"], *released);
    assert_eq!(edge["gitlinkCommit"], *released);
    assert_eq!(edge["declaredCommit"], *released);
    assert_eq!(from_consumer["gitlinks"][0]["commit"], *proposed);
    assert_eq!(from_consumer["gitlinks"][0]["indexCommit"], *staged);
    fixture(&consumer, &["branch", "-f", "accepted", &conflict]);
    let held = status(&producer);
    let edge = &held["pairs"][0]["acceptedSelections"]["edges"][0];
    assert_eq!(edge["status"], "held");
    assert_eq!(edge["declaredCommit"], *released);
    assert_eq!(edge["gitlinkCommit"], *proposed);
    assert!(edge["releaseCommit"].is_null());
    fixture(&consumer, &["branch", "-f", "accepted", &accepted]);
    let producer_root = producer.canonicalize().expect("attached producer root");
    let moved = base.join("offline-producer");
    fs::rename(&producer, &moved).unwrap();
    let offline = status(&consumer);
    let pair = &offline["pairs"][0];
    assert_eq!(pair["status"], "unavailable");
    assert_eq!(offline["gitlinks"][0]["representation"], "parallel-sibling");
    assert_eq!(offline["gitlinks"][0]["associations"][0]["association"], "explicit");
    assert_eq!(offline["gitlinks"][0]["associations"][0]["peerAvailable"], false);
    let edge = &pair["acceptedSelections"]["edges"][0];
    assert_eq!(edge["acceptedRevision"], accepted);
    assert_eq!(edge["releaseCommit"], *released);
    let absent = pair["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["root"] == serde_json::json!(producer_root))
        .unwrap();
    assert_eq!(absent["available"], false);
    assert!(absent.get("commit").is_none());
    fixture(base, &["clone", moved.to_str().unwrap(), producer.to_str().unwrap()]);
    let replacement = status(&producer);
    assert!(replacement["pairs"][0].get("members").is_none());
    assert!(replacement["pairs"][0].get("acceptedSelections").is_none());
    assert_eq!(
        status(&consumer)["gitlinks"][0]["associations"][0]["peerAvailable"],
        false
    );
    // The original producer cannot take a consumer decision from a substitute at its old path.
    fs::rename(&producer, base.join("substitute-producer")).unwrap();
    fs::rename(&moved, &producer).unwrap();
    let offline_consumer = base.join("offline-consumer");
    fs::rename(&consumer, &offline_consumer).unwrap();
    fixture(
        base,
        &["clone", offline_consumer.to_str().unwrap(), consumer.to_str().unwrap()],
    );
    let held = status(&producer);
    let pair = &held["pairs"][0];
    assert_eq!(pair["attachment"]["path"], "dep");
    assert_eq!(pair["acceptedSelections"]["edges"][0]["status"], "held");
    assert!(pair["acceptedSelections"]["edges"][0].get("releaseCommit").is_none());
    assert!(status(&consumer)["pairs"][0].get("attachment").is_none());
    fs::rename(&consumer, base.join("substitute-consumer")).unwrap();
    fs::rename(&offline_consumer, &consumer).unwrap();
    fs::rename(&producer, &moved).unwrap();
    read(&consumer, &private, &["detach", "../producer"]);
    let detached = status(&consumer);
    assert_eq!(detached["gitlinks"][0]["representation"], "gitlink-only");
    assert!(detached["pairs"].as_array().unwrap().is_empty());
}
