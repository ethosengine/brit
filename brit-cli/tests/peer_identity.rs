//! Addressed resolution is possible without Git; checkout enrollment is a separate verified act.
use brit_epr::{
    attestation::EnvelopeNote,
    elohim::repository::{RepoContentNode, RepositoryInvitation},
    engine::signing::AgentKey,
    BritCid, LocalObjectStore,
};
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn peer(dir: &Path, args: &[&str], ok: bool) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brit"));
    gix_testtools::configure_git_environment(&mut cmd, dir);
    let out = cmd
        .current_dir(dir)
        .env("XDG_STATE_HOME", dir.join("private-state"))
        .arg("peer")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    if ok {
        serde_json::from_slice(&out.stdout).unwrap()
    } else {
        Value::Null
    }
}
fn identity(dir: &Path, args: &[&str], ok: bool) -> Value {
    let mut all = vec!["identity"];
    all.extend(args);
    peer(dir, &all, ok)
}
fn string(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap().to_owned()
}
#[test]
fn cold_holders_and_checkout_verify_identity_before_and_after_succession() {
    let tmp = gix_testtools::tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let producer = dir.join("producer");
    fs::create_dir(&producer).unwrap();
    let fixture = |args: &str| gix_testtools::git(&producer, args).unwrap();
    fixture("init -b main");
    fixture("commit --allow-empty -m founding");
    let genesis = format!("sha1:{}", fixture("rev-parse HEAD").trim());
    fixture("commit --allow-empty -m release");
    let head = fixture("rev-parse HEAD").trim().to_owned();
    let selected = format!("refs/heads/main=sha1:{head}");
    for (name, seed) in [("a", 1), ("b", 2), ("reader", 3)] {
        fs::write(dir.join(name), [seed; 32]).unwrap();
    }
    let key = |name| string(&identity(dir, &["key", "--key", name], true), "publicKey");
    let a = key("a");
    let b = key("b");
    let recipient = key("reader");
    let found = |key| {
        string(
            &identity(
                dir,
                &["found", "--key", key, "--genesis", &genesis, "--store", "one"],
                true,
            ),
            "root",
        )
    };
    let root = found("a");
    assert_eq!(root, found("a"));
    assert_ne!(root, found("b"));
    let fork = string(
        &identity(
            dir,
            &[
                "found",
                "--key",
                "a",
                "--genesis",
                &genesis,
                "--store",
                "one",
                "--parent",
                &root,
                "--fork-nonce",
                "3d81db11-5a35-4e43-b2eb-ea7da86ec101",
            ],
            true,
        ),
        "root",
    );
    assert_ne!(root, fork);
    fs::write(
        dir.join("seed.json"),
        json!({"repo":root,"eprMetaVersion":1,"eprMetas":[],"exports":[{"kind":"capability","role":"export","ref":"fixture/build","cid":null,"drift":null,"desc":null}]}).to_string(),
    )
    .unwrap();
    let anchor = BritCid::compute_raw(b"fixture governing declaration").to_string();
    let make = |signer: &str, title: &str, prev: Option<&str>, next: Option<&str>, ok| {
        let mut args = vec![
            "envelope",
            "--key",
            signer,
            "--store",
            "one",
            "--root",
            &root,
            "--title",
            title,
            "--anchor",
            &anchor,
            "--head",
            &selected,
            "--seed",
            "seed.json",
        ];
        if let Some(p) = prev {
            args.extend(["--previous", p]);
        }
        if let Some(k) = next {
            args.extend(["--next-steward", k]);
        }
        identity(dir, &args, ok)
    };
    let original = string(&make("a", "Before", None, None, true), "envelope");
    let invite = |signer: &str, e: &str, to: &str, ok| {
        identity(
            dir,
            &["invite", "--key", signer, "--store", "one", "--envelope", e, "--to", to],
            ok,
        )
    };
    let old_invite = string(&invite("a", &original, &recipient, true), "invitation");
    let rotated = string(&make("a", "Handover", Some(&original), Some(&b), true), "envelope");
    make("a", "unappointed predecessor", Some(&rotated), None, false);
    let renamed = string(&make("b", "After rename", Some(&rotated), None, true), "envelope");
    invite("a", &renamed, &recipient, false);
    let inv = string(&invite("b", &renamed, &recipient, true), "invitation");
    let disclose = |key: &str, to: &str, ok| {
        identity(
            dir,
            &[
                "disclosure",
                "--store",
                "one",
                "--invitation",
                &inv,
                "--expect-root",
                &root,
                "--trust-founder",
                &a,
                "--to",
                to,
                "--key",
                key,
            ],
            ok,
        )
    };
    let allowed = disclose("b", &recipient, true);
    let records = allowed["records"].as_array().unwrap();
    assert_eq!(records.len(), 6); // founding, shared seed, three envelopes, exact invitation
    for id in [&root, &original, &rotated, &renamed, &inv] {
        assert!(records.contains(&json!(id)));
    }
    assert!(!records.contains(&json!(old_invite)));
    assert!(!records.contains(&json!(fork)));
    disclose("a", &recipient, false);
    disclose("b", &a, false);
    fs::create_dir(dir.join("two")).unwrap();
    for entry in fs::read_dir(dir.join("one")).unwrap() {
        let e = entry.unwrap();
        fs::copy(e.path(), dir.join("two").join(e.file_name())).unwrap();
    }
    let cold = |holder, root: &str, founder: &str, reader, ok| {
        peer(
            dir,
            &[
                "resolve",
                root,
                "--from",
                &inv,
                "--store",
                holder,
                "--trust-founder",
                founder,
                "--recipient-key",
                reader,
            ],
            ok,
        )
    };
    let direct = cold("one", &root, &a, "reader", true);
    assert_eq!(cold("two", &root, &a, "reader", true), direct);
    assert_eq!(direct["title"], "After rename");
    assert_eq!(direct["exports"][0]["ref"], "fixture/build");
    assert_eq!(direct["root"], root);
    assert_eq!(direct["steward"], b);
    cold("one", &fork, &a, "reader", false);
    cold("one", &root, &b, "reader", false);
    cold("one", &root, &a, "a", false);
    // A malicious holder can rehash and freshly sign records. An authentic
    // alien signature still cannot inherit the authority of a predecessor.
    let objects = LocalObjectStore::new(dir.join("two"));
    let attacker = AgentKey::load(&dir.join("reader")).unwrap();
    let mut false_node: EnvelopeNote<RepoContentNode> = objects.get(&renamed.parse().unwrap()).unwrap();
    false_node.body.steward = attacker.agent_id();
    false_node.body.next_steward = attacker.agent_id();
    let false_envelope = objects
        .put(&EnvelopeNote::sign(false_node.body, &attacker).unwrap())
        .unwrap();
    let replay = RepositoryInvitation {
        commit_metadata: None,
        steward: attacker.agent_id(),
        recipient: recipient.clone(),
        root: root.parse().unwrap(),
        envelope: false_envelope,
    };
    let false_inv = objects
        .put(&EnvelopeNote::sign(replay, &attacker).unwrap())
        .unwrap()
        .to_string();
    peer(
        dir,
        &[
            "resolve",
            &root,
            "--from",
            &false_inv,
            "--store",
            "two",
            "--trust-founder",
            &a,
            "--recipient-key",
            "reader",
        ],
        false,
    );
    let bind = |inv: &str, ok| {
        identity(
            dir,
            &[
                "bind",
                "--repo",
                "producer",
                "--branch",
                "refs/heads/main",
                "--invitation",
                inv,
                "--expect-root",
                &root,
                "--store",
                "one",
                "--trust-founder",
                &a,
                "--recipient-key",
                "reader",
            ],
            ok,
        )
    };
    bind(&old_invite, true);
    assert_eq!(bind(&inv, true), direct);
    bind(&old_invite, false);
    fs::rename(dir.join("one"), dir.join("unavailable-holder")).unwrap();
    assert_eq!(identity(dir, &["show", "--repo", "producer"], true), direct);
    let historical = identity(
        dir,
        &[
            "show",
            "--repo",
            "producer",
            "--at-branch",
            "refs/heads/main",
            "--at-revision",
            &head,
        ],
        true,
    );
    assert_eq!(historical["envelope"], renamed);
    identity(
        dir,
        &[
            "show",
            "--repo",
            "producer",
            "--at-branch",
            "refs/heads/absent",
            "--at-revision",
            &head,
        ],
        false,
    );
    let scope = dir.join("scope.json");
    fs::write(
        &scope,
        json!({"repositories":{"client":{"cache":producer,"acceptedRef":"refs/heads/main","repoCid":root}},"edges":[]})
            .to_string(),
    )
    .unwrap();
    let graph = peer(dir, &["graph", "--scope", "scope.json", "--focus", "client"], true);
    assert_eq!(graph["revision"], head);
    gix_testtools::git(dir, "clone -q producer companion").unwrap();
    peer(dir, &["attach", "companion", "--repo", "producer"], true);
    let from_peer = peer(dir, &["status", "--json", "--repo", "companion"], true);
    let members = from_peer["pairs"][0]["members"].as_array().unwrap();
    let producer_root = producer.canonicalize().expect("attached producer root");
    let bound = members
        .iter()
        .find(|m| m["root"] == json!(producer_root))
        .expect("producer member");
    assert_eq!(bound["repositoryIdentity"]["root"], root);
    assert_eq!(bound["repositoryIdentity"]["anchor"], anchor);
    assert_eq!(bound["repositoryIdentity"]["exports"][0]["ref"], "fixture/build");
    let corrupt = dir.join("two").join(&renamed);
    fs::write(corrupt, b"wrong object").unwrap();
    cold("two", &root, &a, "reader", false);
    gix_testtools::git(dir, "clone -q producer clone").unwrap();
    identity(dir, &["show", "--repo", "clone"], false);
}

#[test]
fn first_parent_metadata_needs_explicit_recipient_policy_and_preserves_hidden_trees() {
    use brit_epr::elohim::repository::FirstParentProof;
    let tmp = gix_testtools::tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let producer = dir.join("producer");
    fs::create_dir(&producer).unwrap();
    let vcs = |args: &str| gix_testtools::git(&producer, args).unwrap().trim().to_owned();
    vcs("init -b main");
    fs::write(producer.join("private.txt"), "private old tree").unwrap();
    vcs("add private.txt");
    vcs("commit -m genesis");
    let genesis = vcs("rev-parse HEAD");
    let hidden = vcs("rev-parse HEAD:private.txt");
    vcs("rm private.txt");
    vcs("commit -m retirement");
    for (key, byte) in [("owner", 1), ("reader", 2), ("stranger", 3)] {
        fs::write(dir.join(key), [byte; 32]).unwrap();
    }
    let public = |key: &str| string(&identity(dir, &["key", "--key", key], true), "publicKey");
    let founder = public("owner");
    let reader = public("reader");
    let stranger = public("stranger");
    let root = string(
        &identity(
            dir,
            &[
                "found",
                "--store",
                "obj",
                "--key",
                "owner",
                "--genesis",
                &format!("sha1:{genesis}"),
            ],
            true,
        ),
        "root",
    );
    let meta = producer.join(".epr-meta");
    fs::create_dir(&meta).unwrap();
    fs::write(
        meta.join("review.json"),
        json!({"version":1,"firstParentMetadataRecipients":[reader]}).to_string(),
    )
    .unwrap();
    fs::write(meta.join("collective.json"), "fixture anchor").unwrap();
    vcs("add .epr-meta");
    vcs("commit -m target");
    let head = vcs("rev-parse HEAD");
    let branch = "refs/heads/main";
    fs::write(
        dir.join("seed"),
        json!({"repo":root,"eprMetaVersion":1,"eprMetas":[]}).to_string(),
    )
    .unwrap();
    let envelope = string(
        &identity(
            dir,
            &[
                "envelope",
                "--store",
                "obj",
                "--key",
                "owner",
                "--root",
                &root,
                "--seed",
                "seed",
                "--title",
                "fixture",
                "--anchor",
                &BritCid::compute_raw(b"fixture anchor").to_string(),
                "--head",
                &format!("{branch}=sha1:{head}"),
            ],
            true,
        ),
        "envelope",
    );
    let invite = |to: &str, ok| {
        identity(
            dir,
            &[
                "invite",
                "--store",
                "obj",
                "--key",
                "owner",
                "--envelope",
                &envelope,
                "--to",
                to,
                "--commit-metadata-for",
                branch,
                "--history-repo",
                "producer",
            ],
            ok,
        )
    };
    invite(&stranger, false);
    let invitation = string(&invite(&reader, true), "invitation");
    let mut disclose = vec![
        "disclosure",
        "--store",
        "obj",
        "--invitation",
        &invitation,
        "--expect-root",
        &root,
        "--trust-founder",
        &founder,
        "--to",
        &reader,
        "--key",
        "owner",
    ];
    let ordinary = identity(dir, &disclose, true);
    disclose.extend(["--include-commit-metadata", "--history-repo", "producer"]);
    let extra = identity(dir, &disclose, true);
    let only: Vec<_> = extra["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| !ordinary["records"].as_array().unwrap().contains(v))
        .collect();
    assert_eq!(only.len(), 1);
    let id: BritCid = only[0].as_str().unwrap().parse().unwrap();
    let proof: FirstParentProof = LocalObjectStore::new(dir.join("obj")).get(&id).unwrap();
    assert_eq!(proof.commits.len(), 3);
    for commit in &proof.commits {
        assert!(!commit
            .windows(b"private old tree".len())
            .any(|w| w == b"private old tree"));
    }
    let cold = |key: &str, ok| {
        peer(
            dir,
            &[
                "resolve",
                &root,
                "--from",
                &invitation,
                "--store",
                "obj",
                "--trust-founder",
                &founder,
                "--recipient-key",
                key,
                "--include-commit-metadata",
            ],
            ok,
        )
    };
    assert_eq!(cold("reader", true)["commitMetadata"]["commits"], 3);
    cold("stranger", false);
    let file = dir.join("obj").join(id.to_string());
    let bytes = fs::read(&file).unwrap();
    fs::write(&file, b"tampered").unwrap();
    cold("reader", false);
    fs::write(&file, bytes).unwrap();
    gix_testtools::git(dir, "clone --no-hardlinks producer receiver").unwrap();
    for object in [&genesis, &hidden] {
        fs::remove_file(dir.join("receiver/.git/objects").join(&object[..2]).join(&object[2..])).unwrap();
    }
    let mut bind = vec![
        "bind",
        "--repo",
        "receiver",
        "--branch",
        branch,
        "--store",
        "obj",
        "--invitation",
        &invitation,
        "--expect-root",
        &root,
        "--trust-founder",
        &founder,
        "--recipient-key",
        "reader",
    ];
    identity(dir, &bind, false);
    bind.push("--include-commit-metadata");
    identity(dir, &bind, true);
    assert!(!dir
        .join("receiver/.git/objects")
        .join(&hidden[..2])
        .join(&hidden[2..])
        .exists());
    vcs("commit --allow-empty -m moved");
    identity(dir, &disclose, false);
}
