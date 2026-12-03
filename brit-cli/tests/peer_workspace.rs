//! Two independent checkout roots, observed from both ends through the public CLI.
#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

use serde_json::Value;

fn cli(state: &Path, repo: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
    gix_testtools::configure_git_environment(&mut command, repo);
    command.current_dir(repo).env("XDG_STATE_HOME", state).arg("peer");
    command
}

fn run(state: &Path, repo: &Path, args: &[&str]) -> std::process::Output {
    cli(state, repo).args(args).output().expect("run brit peer")
}

#[test]
fn attach_check_and_observe_from_either_repo() -> gix_testtools::Result<()> {
    let temp = gix_testtools::tempfile::tempdir()?;
    let state = temp.path().join("state");
    let a = temp.path().join("team-a");
    let b = temp.path().join("team-b");
    for dir in [&a, &b] {
        fs::create_dir(dir)?;
        gix_testtools::git(dir, "init")?;
        fs::write(
            dir.join("identity"),
            dir.file_name().expect("team name").as_encoded_bytes(),
        )?;
        fs::write(dir.join("lib"), "hello\n")?;
        fs::write(
            dir.join("check"),
            r#"#!/bin/sh
set -eu
lib="$BRIT_PEER_ROOT/lib"
test "$(cat "$lib")" = hello
printf '{"loadedPath":"%s","loadedBlob":"%s"}\n' "$lib" "$(git hash-object "$lib")"
"#,
        )?;
        fs::set_permissions(dir.join("check"), fs::Permissions::from_mode(0o755))?;
        fs::write(
            dir.join("wrong"),
            "#!/bin/sh\nprintf '{\"loadedPath\":\"/bin/sh\",\"loadedBlob\":\"\"}'\n",
        )?;
        fs::set_permissions(dir.join("wrong"), fs::Permissions::from_mode(0o755))?;
        fs::write(dir.join("multi"), "#!/bin/sh\nprintf '%s' \"$PEER_TEST_REPORT\"\n")?;
        fs::set_permissions(dir.join("multi"), fs::Permissions::from_mode(0o755))?;
        gix_testtools::git(dir, "add .")?;
        gix_testtools::git(dir, "commit -m init")?;
    }
    let invoke = |repo: &Path, args: &[&str]| {
        let output = run(&state, repo, args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).expect("peer JSON")
    };
    invoke(&a, &["attach", "../team-b"]);
    invoke(&b, &["attach", "../team-a"]);
    assert!(!run(&state, &a, &["attach", "."]).status.success());
    let before = invoke(&b, &["status", "--json"]);
    assert_eq!(before["pairs"].as_array().expect("pairs").len(), 1);
    assert!(before["pairs"][0]["lastCheck"].is_null());
    assert!(before["pairs"][0]["members"][0].get("reviewLookupElapsedMs").is_none());
    let timed = invoke(
        &b,
        &[
            "status",
            "--target",
            "refs/heads/main",
            "--source",
            "refs/heads/change",
            "--json",
        ],
    );
    for member in timed["pairs"][0]["members"].as_array().expect("members") {
        assert!(member["reviewLookupElapsedMs"].as_f64().is_some_and(|ms| ms >= 0.0));
        assert!(member["review"].get("reviewLookupElapsedMs").is_none());
    }
    let entry = |name: &str| -> serde_json::Value {
        let bytes = fs::read(b.join(name)).expect("tracked input");
        let blob = gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, &bytes).expect("blob");
        serde_json::json!({"path": b.join(name), "blob": blob.to_string()})
    };
    let multi = |loaded: Value, subject: &str| {
        cli(&state, &a)
            .env("PEER_TEST_REPORT", loaded.to_string())
            .args(["check", "--peer", "../team-b", "--subject", subject, "--", "multi"])
            .output()
            .expect("execute check")
    };
    let first = entry("lib");
    let second = entry("identity");
    let subject = "a".repeat(64);
    let verify = |inputs: Value, subject: &str| {
        let out = multi(serde_json::json!({"loaded":inputs}), subject);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<Value>(&out.stdout).expect("receipt")
    };
    let forward = verify(serde_json::json!([first, second]), &subject);
    assert_eq!(forward["receipt"]["version"], 2);
    assert_eq!(forward["receipt"]["subject"], subject);
    assert_eq!(forward["receipt"]["loaded"][0]["path"], "identity");
    assert_eq!(verify(serde_json::json!([second, first]), &subject), forward);
    assert_ne!(
        verify(serde_json::json!([first, second]), forward["cid"].as_str().unwrap())["cid"],
        forward["cid"]
    );
    for repo in [&a, &b] {
        assert_eq!(
            invoke(repo, &["status", "--json"])["pairs"][0]["lastCheck"]["current"],
            true
        );
    }
    gix_testtools::git(&b, "update-index --assume-unchanged lib")?;
    fs::write(b.join("lib"), "different")?;
    assert_eq!(
        invoke(&b, &["status", "--json"])["pairs"][0]["lastCheck"]["current"],
        false
    );
    fs::write(b.join("lib"), "hello\n")?;
    gix_testtools::git(&b, "update-index --no-assume-unchanged lib")?;
    let mut wrong = first.clone();
    wrong["blob"] = second["blob"].clone();
    let mut outside = first.clone();
    outside["path"] = serde_json::json!(a.join("lib"));
    for invalid in [
        serde_json::json!({"loaded":[]}),
        serde_json::json!({"loaded":[first, first]}),
        serde_json::json!({"loaded":[second, wrong]}),
        serde_json::json!({"loaded":[first, outside]}),
        serde_json::json!({"loaded":[first],"loadedPath":b.join("lib"),"loadedBlob":first["blob"]}),
    ] {
        assert!(!multi(invalid, &subject).status.success());
        assert!(invoke(&b, &["status", "--json"])["pairs"][0]["lastCheck"].is_null());
    }
    invoke(&a, &["check", "--peer", "../team-b", "--", "check"]);
    let checked = invoke(&b, &["status", "--json"]);
    let evidence = &checked["pairs"][0]["lastCheck"];
    assert_eq!(evidence["current"], true);
    let receipt = &evidence["receipt"];
    assert_ne!(receipt["focusCommit"], receipt["peerCommit"]);
    let object = state
        .join("brit/peers")
        .join(evidence["cid"].as_str().expect("receipt CID"));
    assert_eq!(
        brit_epr::BritCid::compute_bytes(&fs::read(object)?).to_string(),
        evidence["cid"]
    );
    assert!(!receipt.to_string().contains(temp.path().to_str().expect("temp path")));
    // A fresh clone at the old path shares every commit, but cannot consume this attachment.
    let moved = temp.path().join("z-moved");
    fs::rename(&a, &moved)?;
    gix_testtools::git(temp.path(), "clone z-moved team-a")?;
    // Even copying the old administrative marker cannot turn the clone into the moved worktree.
    fs::copy(
        moved.join(".git/brit-peer-checkout-id"),
        a.join(".git/brit-peer-checkout-id"),
    )?;
    assert!(!run(&state, &b, &["attach", "../z-moved"]).status.success());
    let refused = run(
        &state,
        &a,
        &[
            "share",
            "../team-b",
            "--to",
            "x",
            "--listen",
            "127.0.0.1:0",
            "--left-ref",
            "refs/heads/main",
            "--right-ref",
            "refs/heads/main",
        ],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("attach the checkout first"));
    assert!(invoke(&a, &["status", "--json"])["pairs"][0]["lastCheck"].is_null());
    let history = invoke(&b, &["status", "--json"]);
    assert_eq!(history["pairs"][0]["status"], "unavailable");
    assert_eq!(history["pairs"][0]["lastCheck"]["cid"], evidence["cid"]);
    assert_eq!(history["pairs"][0]["lastCheck"]["current"], false);
    assert!(!run(&state, &a, &["check", "--peer", "../team-b", "--", "check"])
        .status
        .success());
    assert!(!run(&state, &b, &["rebind", "../team-a", "../team-a"]).status.success());
    invoke(&b, &["rebind", "../team-a", "../z-moved"]);
    let rebound = invoke(&moved, &["status", "--json"]);
    assert_eq!(rebound["pairs"][0]["lastCheck"], *evidence);
    assert!(invoke(&a, &["status", "--json"])["pairs"]
        .as_array()
        .expect("pairs")
        .is_empty());
    let replacement = a;
    // Continue exercising the original receipt in its moved checkout.
    let a = moved;
    let inspector = temp.path().join("test-epr");
    fs::create_dir(&inspector)?;
    fs::write(inspector.join("epr"), "#!/bin/sh\nprintf '%s\\n' \"$@\"\n")?;
    fs::set_permissions(inspector.join("epr"), fs::Permissions::from_mode(0o755))?;
    let share_carries_evidence = || {
        let result = cli(&state, &a)
            .env("PATH", &inspector)
            .args([
                "share",
                "../team-b",
                "--to",
                "fixture",
                "--listen",
                "127.0.0.1:0",
                "--left-ref",
                "refs/heads/main",
                "--right-ref",
                "refs/heads/main",
            ])
            .output()
            .expect("inspect forwarded share arguments");
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        String::from_utf8(result.stdout)
            .expect("UTF-8 arguments")
            .lines()
            .any(|arg| arg == "--evidence")
    };
    assert!(share_carries_evidence());
    // A Git-clean sparse worktree can omit or replace precisely the input the check used.
    gix_testtools::git(&b, "update-index --skip-worktree lib")?;
    fs::write(b.join("lib"), "different")?;
    assert_eq!(
        invoke(&a, &["status", "--json"])["pairs"][0]["lastCheck"]["current"],
        false
    );
    assert!(!share_carries_evidence());
    fs::remove_file(b.join("lib"))?;
    assert_eq!(
        invoke(&b, &["status", "--json"])["pairs"][0]["lastCheck"]["current"],
        false
    );
    fs::write(b.join("lib"), "hello\n")?;
    gix_testtools::git(&b, "update-index --no-skip-worktree lib")?;
    gix_testtools::git(&a, "update-index --skip-worktree check")?;
    fs::set_permissions(a.join("check"), fs::Permissions::from_mode(0o644))?;
    assert_eq!(
        invoke(&a, &["status", "--json"])["pairs"][0]["lastCheck"]["current"],
        false
    );
    fs::set_permissions(a.join("check"), fs::Permissions::from_mode(0o755))?;
    gix_testtools::git(&a, "update-index --no-skip-worktree check")?;
    assert_eq!(
        invoke(&a, &["status", "--json"])["pairs"][0]["lastCheck"]["current"],
        true
    );
    fs::write(b.join("untracked"), "local")?;
    assert_eq!(
        invoke(&a, &["status", "--json"])["pairs"][0]["lastCheck"]["current"],
        false
    );
    let dirty = invoke(&a, &["check", "--peer", "../team-b", "--", "check"]);
    assert_eq!(dirty["receipt"]["clean"], false);
    fs::remove_file(b.join("untracked"))?;
    assert_eq!(
        invoke(&a, &["status", "--json"])["pairs"][0]["lastCheck"]["current"],
        false
    );
    let wrong = run(&state, &a, &["check", "--peer", "../team-b", "--", "wrong"]);
    assert!(!wrong.status.success());
    assert!(invoke(&b, &["status", "--json"])["pairs"][0]["lastCheck"].is_null());
    fs::rename(&a, temp.path().join("moved"))?;
    assert_eq!(invoke(&b, &["status", "--json"])["pairs"][0]["status"], "unavailable");
    invoke(&replacement, &["attach", "../team-b"]);
    assert!(invoke(&replacement, &["status", "--json"])["pairs"][0]["lastCheck"].is_null());
    let legacy = serde_json::json!({"roots":[replacement.canonicalize()?,b.canonicalize()?]});
    fs::write(state.join("brit/peers/legacy.json"), serde_json::to_vec(&legacy)?)?;
    assert!(invoke(&replacement, &["status", "--json"])["pairs"]
        .as_array()
        .expect("pairs")
        .iter()
        .any(|pair| pair["status"] == "unavailable" && pair["reason"].as_str().is_some_and(|r| r.contains("legacy"))));
    Ok(())
}

#[test]
fn state_directory_is_visible_before_attachment() -> gix_testtools::Result<()> {
    let tmp = gix_testtools::tempfile::tempdir()?;
    let home = tmp.path();
    let xdg = home.join("state");
    gix_testtools::git(home, "init")?;
    for (setting, expected, source) in [
        (Some(xdg.as_path()), xdg.join("brit/peers"), "xdg"),
        (
            Some(Path::new("relative")),
            home.join(".local/state/brit/peers"),
            "homeFallback",
        ),
        (None, home.join(".local/state/brit/peers"), "homeFallback"),
    ] {
        for json in [false, true] {
            let mut cmd = cli(&xdg, home);
            cmd.env("HOME", home).env_remove("XDG_STATE_HOME").arg("status");
            if let Some(value) = setting {
                cmd.env("XDG_STATE_HOME", value);
            }
            if json {
                cmd.arg("--json");
            }
            let out = cmd.output()?;
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            if json {
                let status: Value = serde_json::from_slice(&out.stdout)?;
                assert_eq!(status["stateRoot"], serde_json::json!(expected));
                assert_eq!(status["stateRootSource"], source);
                assert_eq!(status["pairs"], serde_json::json!([]));
            } else {
                let text = String::from_utf8(out.stdout)?;
                assert!(text.contains(expected.to_str().expect("temp path")) && text.contains(source));
            }
        }
    }
    Ok(())
}
