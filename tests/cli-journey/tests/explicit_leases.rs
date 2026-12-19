//! Explicit leases compare the receive-pack advertisement and retain its old OID.
//! Each oracle runs against its own disposable repository and bare remote.
use std::{fs, path::Path};

use anyhow::{ensure, Result};
use cli_journey::support::{
    runner::{brit_bin, BritInvocation},
    test_repo::TestRepo,
};

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = gix_testtools::git_command(repo).args(args).output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn push(repo: &Path, stock: bool, args: &[&str], success: bool) -> Result<String> {
    let (ok, stderr) = if stock {
        let output = gix_testtools::git_command(repo).arg("push").args(args).output()?;
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    } else {
        let output = BritInvocation::new(brit_bin().expect("required binary"))
            .arg("push")
            .args(args.iter().copied())
            .current_dir(repo)
            .run()?;
        (output.status.success(), output.stderr)
    };
    ensure!(
        ok == success,
        "stock={stock}, args={args:?}, expected success={success}: {stderr}"
    );
    Ok(stderr)
}

fn fixture() -> Result<(TestRepo, tempfile::TempDir, String, String)> {
    let repo = TestRepo::new("explicit-lease")?;
    let remote = tempfile::tempdir()?;
    git(remote.path(), &["init", "--bare", "-q"])?;
    git(
        repo.path(),
        &["remote", "add", "origin", remote.path().to_str().expect("temp path")],
    )?;
    let base = repo.head_id()?;
    let old = repo.commit_file("remote", "remote work")?;
    git(repo.path(), &["push", "origin", "main:main"])?;
    git(repo.path(), &["reset", "--hard", &base])?;
    repo.commit_file("local", "replacement work")?;
    Ok((repo, remote, old, base))
}

fn hook(repo: &Path, body: &str) -> Result<()> {
    let path = repo.join(".git/hooks/pre-push");
    fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

fn lease(oid: &str) -> String {
    format!("--force-with-lease=refs/heads/main:{oid}")
}
fn refs(remote: &Path) -> Result<String> {
    git(remote, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

#[test]
fn matching_lease_keeps_ancestry_protection_even_with_force() -> Result<()> {
    for stock in [true, false] {
        let (repo, remote, old, _) = fixture()?;
        hook(repo.path(), "echo invoked >hook-ran")?;
        let stderr = push(
            repo.path(),
            stock,
            &["--force", &lease(&old), "origin", "main:refs/heads/main"],
            stock,
        )?;
        if !stock {
            ensure!(stderr.contains("fast-forward"), "unexpected refusal: {stderr}");
            ensure!(!repo.path().join("hook-ran").exists());
            assert_eq!(git(remote.path(), &["rev-parse", "main"])?, old);
            continue;
        }
        assert_eq!(git(remote.path(), &["rev-parse", "main"])?, repo.head_id()?);
    }
    Ok(())
}

#[test]
fn ff_only_lease_refuses_non_fast_forward_and_keeps_remote() -> Result<()> {
    let (repo, remote, old, _) = fixture()?;
    let before = refs(remote.path())?;
    let stderr = push(
        repo.path(),
        false,
        &[&lease(&old), "--ff-only", "origin", "main:refs/heads/main"],
        false,
    )?;
    ensure!(stderr.contains("fast-forward"), "unexpected refusal: {stderr}");
    assert_eq!(refs(remote.path())?, before);
    Ok(())
}

#[test]
fn ff_only_lease_admits_a_fast_forward() -> Result<()> {
    let (repo, remote, old, _) = fixture()?;
    git(repo.path(), &["reset", "--hard", &old])?;
    repo.commit_file("next", "on top of the remote")?;
    push(
        repo.path(),
        false,
        &[&lease(&old), "--ff-only", "origin", "main:refs/heads/main"],
        true,
    )?;
    assert_eq!(git(remote.path(), &["rev-parse", "main"])?, repo.head_id()?);
    Ok(())
}

#[test]
fn ff_only_refuses_force() -> Result<()> {
    let (repo, remote, old, _) = fixture()?;
    let before = refs(remote.path())?;
    push(
        repo.path(),
        false,
        &[&lease(&old), "--ff-only", "--force", "origin", "main:refs/heads/main"],
        false,
    )?;
    assert_eq!(refs(remote.path())?, before);
    Ok(())
}

#[test]
fn ff_only_refuses_a_forcing_refspec() -> Result<()> {
    let (repo, remote, _, _) = fixture()?;
    let before = refs(remote.path())?;
    let stderr = push(
        repo.path(),
        false,
        &["--ff-only", "origin", "+main:refs/heads/main"],
        false,
    )?;
    ensure!(stderr.contains("+refspec"), "unexpected refusal: {stderr}");
    assert_eq!(refs(remote.path())?, before);
    Ok(())
}

#[test]
fn ff_only_refuses_mirror() -> Result<()> {
    let (repo, remote, _, _) = fixture()?;
    let before = refs(remote.path())?;
    let stderr = push(repo.path(), false, &["--ff-only", "--mirror", "origin"], false)?;
    ensure!(stderr.contains("--mirror"), "unexpected refusal: {stderr}");
    assert_eq!(refs(remote.path())?, before);
    Ok(())
}

#[test]
fn ff_only_refuses_a_deletion() -> Result<()> {
    for args in [
        vec!["--ff-only", "origin", ":refs/heads/main"],
        vec!["--ff-only", "--delete", "origin", "refs/heads/main"],
        vec!["--ff-only", "--prune", "origin", "refs/heads/*:refs/heads/*"],
    ] {
        let (repo, remote, _, _) = fixture()?;
        let before = refs(remote.path())?;
        let stderr = push(repo.path(), false, &args, false)?;
        ensure!(
            stderr.contains("--ff-only"),
            "unexpected refusal for {args:?}: {stderr}"
        );
        assert_eq!(refs(remote.path())?, before);
    }
    Ok(())
}

#[test]
fn stale_lease_refuses_before_hook_even_with_force_or_no_verify() -> Result<()> {
    for stock in [true, false] {
        for option in ["--force", "--no-verify", "--dry-run"] {
            let (repo, remote, _, base) = fixture()?;
            let before = refs(remote.path())?;
            hook(repo.path(), "echo invoked >hook-ran; cat >/dev/null")?;
            // Stock Git lets --force override a stale lease. Brit deliberately
            // treats an explicit expectation as binding even with --force.
            let stock_force = stock && option == "--force";
            push(
                repo.path(),
                stock,
                &[option, &lease(&base), "origin", "main:refs/heads/main"],
                stock_force,
            )?;
            if !stock {
                ensure!(!repo.path().join("hook-ran").exists(), "stale lease must precede hooks");
            }
            if stock_force {
                assert_eq!(refs(remote.path())?, format!("refs/heads/main {}", repo.head_id()?));
            } else {
                assert_eq!(refs(remote.path())?, before);
            }
        }
    }
    Ok(())
}

#[test]
fn missing_advertised_object_cannot_establish_ancestry() -> Result<()> {
    for stock in [true, false] {
        let (repo, remote, _, _) = fixture()?;
        repo.commit_file("local-second", "second unsent commit")?;
        repo.commit_file("local-third", "third unsent commit")?;
        let competitor = TestRepo::new("lease-absent-object")?;
        let expected = competitor.commit_file("absent", "only remote knows this")?;
        git(
            competitor.path(),
            &[
                "push",
                "--force",
                remote.path().to_str().expect("temp path"),
                "main:refs/heads/main",
            ],
        )?;
        let absent = gix_testtools::git_command(repo.path())
            .args(["cat-file", "-e", &expected])
            .output()?;
        ensure!(!absent.status.success(), "fixture must not contain expected object");
        hook(repo.path(), "echo invoked >hook-ran")?;
        let stderr = push(
            repo.path(),
            stock,
            &["--force", &lease(&expected), "origin", "main:refs/heads/main"],
            stock,
        )?;
        if !stock {
            ensure!(stderr.contains("fast-forward"), "unexpected refusal: {stderr}");
            ensure!(!repo.path().join("hook-ran").exists());
            assert_eq!(git(remote.path(), &["rev-parse", "main"])?, expected);
            continue;
        }
        assert_eq!(git(remote.path(), &["rev-parse", "main"])?, repo.head_id()?);
        git(remote.path(), &["fsck", "--full"])?;
        assert_eq!(
            git(remote.path(), &["show", "main:local-second"])?,
            "second unsent commit"
        );
    }
    Ok(())
}

#[test]
fn matching_dry_run_preserves_remote_and_runs_hook() -> Result<()> {
    for stock in [true, false] {
        let (repo, remote, old, _) = fixture()?;
        git(repo.path(), &["reset", "--hard", &old])?;
        repo.commit_file("next", "fast-forward")?;
        let before = refs(remote.path())?;
        hook(repo.path(), "cat >hook-input")?;
        push(
            repo.path(),
            stock,
            &["--dry-run", &lease(&old), "origin", "main:refs/heads/main"],
            true,
        )?;
        assert_eq!(refs(remote.path())?, before);
        assert_eq!(
            fs::read_to_string(repo.path().join("hook-input"))?,
            format!("refs/heads/main {} refs/heads/main {old}\n", repo.head_id()?)
        );
    }
    Ok(())
}

#[test]
fn matching_noop_runs_hook_with_empty_input() -> Result<()> {
    for stock in [true, false] {
        let (repo, remote, old, _) = fixture()?;
        git(repo.path(), &["reset", "--hard", &old])?;
        let before = refs(remote.path())?;
        hook(repo.path(), "cat >hook-input")?;
        push(
            repo.path(),
            stock,
            &[&lease(&old), "origin", "main:refs/heads/main"],
            true,
        )?;
        assert_eq!(fs::read(repo.path().join("hook-input"))?, b"");
        assert_eq!(refs(remote.path())?, before);
    }
    Ok(())
}

#[test]
fn stale_noop_refuses_before_hook_including_dry_run() -> Result<()> {
    // Git permits a stale lease when no update is needed. Brit deliberately validates
    // the explicit expectation even in that case, before hook side effects.
    for option in ["--dry-run", "--no-verify", "--force"] {
        let (repo, remote, old, base) = fixture()?;
        git(repo.path(), &["reset", "--hard", &old])?;
        let before = refs(remote.path())?;
        hook(repo.path(), "echo invoked >hook-ran")?;
        push(
            repo.path(),
            true,
            &[option, &lease(&base), "origin", "main:refs/heads/main"],
            true,
        )?;
        if repo.path().join("hook-ran").exists() {
            fs::remove_file(repo.path().join("hook-ran"))?;
        }
        push(
            repo.path(),
            false,
            &[option, &lease(&base), "origin", "main:refs/heads/main"],
            false,
        )?;
        ensure!(!repo.path().join("hook-ran").exists());
        assert_eq!(refs(remote.path())?, before);
    }
    Ok(())
}

#[test]
fn hook_rejection_preserves_remote_and_no_verify_only_bypasses_hook() -> Result<()> {
    for stock in [true, false] {
        let (repo, remote, old, _) = fixture()?;
        git(repo.path(), &["reset", "--hard", &old])?;
        repo.commit_file("next", "fast-forward")?;
        let before = refs(remote.path())?;
        hook(repo.path(), "cat >hook-input; echo invoked >hook-ran; exit 1")?;
        push(
            repo.path(),
            stock,
            &[&lease(&old), "origin", "main:refs/heads/main"],
            false,
        )?;
        assert_eq!(refs(remote.path())?, before);
        ensure!(repo.path().join("hook-ran").exists());
        fs::remove_file(repo.path().join("hook-ran"))?;
        push(
            repo.path(),
            stock,
            &["--no-verify", &lease(&old), "origin", "main:refs/heads/main"],
            true,
        )?;
        ensure!(!repo.path().join("hook-ran").exists());
        assert_eq!(git(remote.path(), &["rev-parse", "main"])?, repo.head_id()?);
    }
    Ok(())
}

#[test]
fn competing_writer_during_hook_is_rejected_by_transport() -> Result<()> {
    for stock in [true, false] {
        let (repo, remote, old, base) = fixture()?;
        git(repo.path(), &["reset", "--hard", &old])?;
        repo.commit_file("next", "fast-forward")?;
        // base is already in the remote object store. A competing writer advances
        // the ref after advertisement, in the hook, without a second push process.
        hook(
            repo.path(),
            &format!("cat >hook-input; git --git-dir=\"$2\" update-ref refs/heads/main {base} {old}"),
        )?;
        let stderr = push(
            repo.path(),
            stock,
            &[&lease(&old), "origin", "main:refs/heads/main"],
            false,
        )?;
        // Git leaves the race to receive-pack's compare-and-swap. Brit re-reads the
        // advertisement on a fresh connection after the hook and refuses before sending.
        if stock {
            ensure!(
                stderr.contains("cannot lock ref")
                    || stderr.contains("incorrect old value provided")
                    || stderr.contains("failed to update ref")
                    || (stderr.contains("is at") && stderr.contains("expected")),
                "race must fail at server CAS: {stderr}"
            );
        } else {
            ensure!(
                stderr.contains("remote moved while the before-send callback ran; nothing was sent")
                    && stderr.contains(&old)
                    && stderr.contains(&base),
                "race must be refused before sending, naming both ids: {stderr}"
            );
        }
        assert_eq!(git(remote.path(), &["rev-parse", "main"])?, base);
        ensure!(fs::read_to_string(repo.path().join("hook-input"))?.contains(&old));
        assert_eq!(refs(remote.path())?, format!("refs/heads/main {base}"));
    }
    Ok(())
}

#[test]
fn destination_mismatch_and_missing_remote_branch_refuse_before_hook() -> Result<()> {
    let (repo, remote, old, _) = fixture()?;
    let before = refs(remote.path())?;
    hook(repo.path(), "echo invoked >hook-ran")?;
    for (option, destination) in [
        (lease(&old), "main:refs/heads/other"),
        (
            format!("--force-with-lease=refs/heads/absent:{old}"),
            "main:refs/heads/absent",
        ),
    ] {
        push(repo.path(), false, &[&option, "origin", destination], false)?;
        ensure!(!repo.path().join("hook-ran").exists());
        assert_eq!(refs(remote.path())?, before);
    }
    Ok(())
}

#[test]
fn unsupported_lease_forms_refuse_without_remote_or_hook_changes() -> Result<()> {
    let (repo, remote, old, _) = fixture()?;
    let before = refs(remote.path())?;
    hook(repo.path(), "echo invoked >hook-ran")?;
    let forms = [
        "--force-with-lease".to_owned(),
        "--force-with-lease=refs/heads/main".to_owned(),
        "--force-with-lease=refs/heads/main:".to_owned(),
        format!("--force-with-lease=main:{old}"),
        format!("--force-with-lease=refs/tags/main:{old}"),
        format!("--force-with-lease=refs/heads/main:{}", &old[..12]),
        "--force-with-lease=refs/heads/main:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_owned(),
        "--force-with-lease=refs/heads/main:HEAD".to_owned(),
    ];
    for form in &forms {
        push(repo.path(), false, &[form, "origin", "main:refs/heads/main"], false)?;
    }
    let valid = lease(&old);
    for flag in ["--mirror", "--tags", "--prune", "--follow-tags"] {
        let stderr = push(
            repo.path(),
            false,
            &[&valid, flag, "origin", "main:refs/heads/main"],
            false,
        )?;
        ensure!(
            stderr.contains("explicit leases support only one existing branch update"),
            "{flag}: {stderr}"
        );
    }
    for args in [
        vec![valid.as_str(), "origin", ":refs/heads/main"],
        vec![valid.as_str(), "origin", "main:main"],
        vec![
            valid.as_str(),
            "origin",
            "main:refs/heads/main",
            "main:refs/heads/other",
        ],
        vec![valid.as_str(), "--force-if-includes", "origin", "main:refs/heads/main"],
        vec![valid.as_str(), "origin"],
        vec![valid.as_str(), "--all", "origin"],
        vec![
            valid.as_str(),
            "--recurse-submodules=only",
            "origin",
            "main:refs/heads/main",
        ],
    ] {
        push(repo.path(), false, &args, false)?;
    }
    ensure!(!repo.path().join("hook-ran").exists());
    assert_eq!(refs(remote.path())?, before);
    Ok(())
}

#[test]
fn matching_lease_alone_refuses_replacement_before_the_hook() -> Result<()> {
    let (repo, remote, old, _) = fixture()?;
    let before = refs(remote.path())?;
    hook(repo.path(), "echo invoked >hook-ran")?;
    for (extra, spec) in [
        (None, "main:refs/heads/main"),
        (None, "+main:refs/heads/main"),
        (Some("--force"), "+main:refs/heads/main"),
        (Some("--no-verify"), "main:refs/heads/main"),
        (Some("--dry-run"), "main:refs/heads/main"),
    ] {
        let expected = lease(&old);
        let mut args = vec![expected.as_str()];
        args.extend(extra);
        args.extend(["origin", spec]);
        let stderr = push(repo.path(), false, &args, false)?;
        ensure!(stderr.contains("fast-forward"), "unexpected refusal: {stderr}");
        assert_eq!(refs(remote.path())?, before);
        ensure!(!repo.path().join("hook-ran").exists());
    }
    Ok(())
}

#[test]
fn peer_lease_advances_once_with_the_forge_unavailable() -> Result<()> {
    let (repo, peer, old, _) = fixture()?;
    git(repo.path(), &["remote", "rename", "origin", "peer"])?;
    let unavailable = peer.path().join("missing-forge.git");
    git(
        repo.path(),
        &["remote", "add", "origin", unavailable.to_str().expect("temp path")],
    )?;
    git(repo.path(), &["reset", "--hard", &old])?;
    let next = repo.commit_file("next", "peer change")?;
    let expected = lease(&old);
    let args = ["--ff-only", &expected, "peer", "main:refs/heads/main"];
    push(repo.path(), false, &args, true)?;
    assert_eq!(git(peer.path(), &["rev-parse", "main"])?, next);
    repo.commit_file("later", "stale proposal")?;
    let stderr = push(repo.path(), false, &args, false)?;
    ensure!(stderr.contains("stale"), "unexpected refusal: {stderr}");
    assert_eq!(git(peer.path(), &["rev-parse", "main"])?, next);
    ensure!(!unavailable.exists());
    Ok(())
}

#[test]
fn divergent_branches_ignore_replacements_and_cached_ancestry() -> Result<()> {
    for graph in [false, true] {
        let (repo, remote, old, _) = fixture()?;
        let local = repo.head_id()?;
        if graph {
            git(repo.path(), &["commit-graph", "write", "--reachable"])?;
            repo.commit_file("newer", "outside the graph")?;
        }
        git(repo.path(), &["replace", "--graft", &local, &old])?;
        let before = refs(remote.path())?;
        for option in [None, Some(lease(&old))] {
            let mut args = vec!["origin", "main:refs/heads/main"];
            if let Some(arg) = &option {
                args.insert(0, arg);
            }
            let stderr = push(repo.path(), false, &args, false)?;
            ensure!(stderr.contains("fast-forward"), "unexpected refusal: {stderr}");
            assert_eq!(refs(remote.path())?, before);
        }
    }
    Ok(())
}

#[test]
fn cached_ancestry_alone_cannot_authorize_a_leased_branch_or_notes_update() -> Result<()> {
    // The graph contains a real chain, then its middle commit is lost. No replace
    // ref or shallow boundary can implicitly disable the cache in this fixture.
    for name in ["refs/heads/main", "refs/notes/brit/devices/fixture/build/x"] {
        let (repo, remote, old, _) = fixture()?;
        git(repo.path(), &["reset", "--hard", &old])?;
        git(remote.path(), &["update-ref", name, &old])?;
        let middle = repo.commit_file("middle", "lost commit")?;
        let tip = repo.commit_file("tip", "tip")?;
        git(repo.path(), &["update-ref", name, &tip])?;
        git(repo.path(), &["commit-graph", "write", "--reachable"])?;
        let objects = repo.path().join(".git/objects");
        ensure!(objects.join("info/commit-graph").is_file());
        fs::remove_file(objects.join(&middle[..2]).join(&middle[2..]))?;
        hook(repo.path(), "echo invoked >hook-ran")?;
        let before = refs(remote.path())?;
        let spec = format!("{name}:{name}");
        let expected = lease(&old);
        let mut args = vec!["origin", &spec];
        if name.starts_with("refs/heads/") {
            args.insert(0, &expected);
        }
        let stderr = push(repo.path(), false, &args, false)?;
        ensure!(stderr.contains("fast-forward"), "{name}: {stderr}");
        ensure!(!repo.path().join("hook-ran").exists());
        assert_eq!(refs(remote.path())?, before);
    }
    Ok(())
}

#[test]
fn fast_forward_packs_real_objects_despite_replacements() -> Result<()> {
    for leased in [false, true] {
        let (repo, remote, old, _) = fixture()?;
        let other = repo.head_id()?;
        git(repo.path(), &["reset", "--hard", &old])?;
        let tip = repo.commit_file("real", "real work")?;
        git(repo.path(), &["replace", &tip, &other])?;
        let expected = lease(&old);
        let mut args = vec!["--ff-only", "origin", "main:refs/heads/main"];
        if leased {
            args.insert(0, &expected);
        }
        push(repo.path(), false, &args, true)?;
        assert_eq!(git(remote.path(), &["rev-parse", "refs/heads/main"])?, tip);
        assert_eq!(git(remote.path(), &["show", "refs/heads/main:real"])?, "real work");
        git(remote.path(), &["fsck", "--strict"])?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn completed_receive_releases_quarantine_before_returning() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let (repo, remote, old, _) = fixture()?;
    git(repo.path(), &["reset", "--hard", &old])?;
    repo.commit_file("proposal", "new objects")?;
    let hook = remote.path().join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\ncat >/dev/null\nexit 1\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    let lease = format!("--force-with-lease=refs/heads/main:{old}");
    let args = ["--ff-only", lease.as_str(), "origin", "main:refs/heads/main"];
    for _ in 0..3 {
        let diagnostic = push(repo.path(), false, &args, false)?;
        ensure!(diagnostic.contains("pre-receive hook declined"), "{diagnostic}");
        ensure!(git(remote.path(), &["rev-parse", "main"])? == old);
        for entry in fs::read_dir(remote.path().join("objects"))? {
            ensure!(!entry?.file_name().to_string_lossy().starts_with("tmp_objdir-incoming-"));
        }
    }
    fs::remove_file(hook)?;
    let post = remote.path().join("hooks/post-receive");
    fs::write(
        &post,
        "#!/bin/sh\ncat >/dev/null\ndd if=/dev/zero bs=65536 count=16 2>/dev/null || exit 1\ntouch finished\n",
    )?;
    fs::set_permissions(&post, fs::Permissions::from_mode(0o755))?;
    push(repo.path(), false, &args, true)?;
    ensure!(remote.path().join("finished").exists());
    ensure!(git(remote.path(), &["rev-parse", "main"])? == repo.head_id()?);
    Ok(())
}
