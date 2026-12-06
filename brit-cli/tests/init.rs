//! Real CLI contracts for local founding and the explicit Git-compatible initializer.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use gix_testtools::TestResult;
use serde_json::Value;

fn brit(dir: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
    gix_testtools::configure_git_environment(&mut command, dir);
    command.current_dir(dir).args(args).output().expect("execute Brit")
}

fn ok(dir: &Path, args: &[&str]) -> Vec<u8> {
    let result = brit(dir, args);
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

#[test]
fn native_genesis_matches_the_identity_primitive_and_retries_a_failed_store_write() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let dir = scratch.path();
    ok(dir, &["peer", "identity", "key", "--create", "--key", "steward"]);
    fs::write(dir.join("objects"), "occupies the requested store path")?;
    let args = ["init", "new", "--key", "steward", "--store", "objects"];
    assert!(
        !brit(dir, &["init", "new", "--key", "steward", "--store", "new/.git/objects"])
            .status
            .success()
    );
    assert!(!dir.join("new").exists());
    assert!(!brit(dir, &args).status.success());
    assert!(!dir.join("new").exists(), "invalid store must refuse before founding");
    fs::remove_file(dir.join("objects"))?;
    let created: Value = serde_json::from_slice(&ok(dir, &args))?;
    let repo = gix::open(dir.join("new"))?;
    let genesis = repo.head_commit()?;
    assert!(genesis.parent_ids().next().is_none());
    assert_eq!(genesis.tree_id()?, repo.empty_tree().id());
    let pointer = fs::read_to_string(repo.git_dir().join("brit/founding"))?;
    // Directory preflight succeeds, but the immutable object's destination cannot be published.
    // A failed store delivery must preserve the checkout and allow the same root to be copied again.
    let object = dir.join("objects").join(pointer.trim());
    fs::remove_file(&object)?;
    fs::create_dir(&object)?;
    assert!(!brit(dir, &args).status.success());
    assert_eq!(fs::read_to_string(repo.git_dir().join("brit/founding"))?, pointer);
    fs::remove_dir(&object)?;
    let receipt: Value = serde_json::from_slice(&ok(dir, &args))?;
    assert_eq!(receipt, created);
    assert_eq!(receipt["genesis"]["oid"], genesis.id.to_string());
    assert_eq!(receipt["root"], pointer.trim());
    let again: Value = serde_json::from_slice(&ok(dir, &args))?;
    assert_eq!(receipt, again);
    let tag = format!("{}:{}", genesis.id.kind(), genesis.id);
    let primitive: Value = serde_json::from_slice(&ok(
        dir,
        &[
            "peer",
            "identity",
            "found",
            "--key",
            "steward",
            "--store",
            "objects",
            "--genesis",
            &tag,
        ],
    ))?;
    assert_eq!(primitive["root"], receipt["root"]);
    ok(dir, &["peer", "identity", "key", "--create", "--key", "different"]);
    assert!(!brit(dir, &["init", "new", "--key", "different", "--store", "refused"])
        .status
        .success());
    assert!(!dir.join("refused").exists());
    let next: Value = serde_json::from_slice(&ok(dir, &["init", "other", "--key", "steward", "--store", "objects"]))?;
    assert_ne!(next["root"], receipt["root"]);
    Ok(())
}

#[test]
fn compatibility_initializes_an_unborn_repository_and_preserves_it_on_reinit() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let dir = scratch.path();
    let reference = gix_testtools::git_command(dir)
        .args(["init", "-b", "trunk", "git-reference"])
        .output()?;
    assert!(reference.status.success(), "{reference:?}");
    ok(dir, &["--compat=git", "init", "-b", "trunk", "plain"]);
    let repo = gix::open(dir.join("plain"))?;
    assert!(repo.head()?.is_unborn());
    assert_eq!(
        fs::read(dir.join("git-reference/.git/HEAD"))?,
        fs::read(repo.git_dir().join("HEAD"))?
    );
    assert_eq!(fs::read(repo.git_dir().join("HEAD"))?, b"ref: refs/heads/trunk\n");
    assert!(!repo.git_dir().join("brit/founding").exists());
    ok(dir, &["--compat=git", "init", "-b", "ignored", "plain"]);
    assert_eq!(fs::read(repo.git_dir().join("HEAD"))?, b"ref: refs/heads/trunk\n");
    ok(dir, &["--compat=git", "init", "--bare", "-b", "public", "bare"]);
    let bare = gix::open(dir.join("bare"))?;
    assert!(bare.is_bare());
    assert!(bare.head()?.is_unborn());
    ok(dir, &["--compat=git", "init", "--bare", "bare"]);
    ok(dir, &["peer", "identity", "key", "--create", "--key", "key"]);
    assert!(!brit(dir, &["init", "plain", "--store", "store", "--key", "key"])
        .status
        .success());
    assert!(repo.head()?.is_unborn());
    assert!(!dir.join("store").exists());
    Ok(())
}

#[test]
fn unsupported_contracts_and_invalid_inputs_refuse_before_creating_the_repository() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let dir = scratch.path();
    for args in [
        vec!["init", "target"],
        vec!["--compat=git", "init", "-b", "../invalid", "target"],
        vec!["--compat=git", "init", "--separate-git-dir", "other", "target"],
        vec!["init", "--bare", "target", "--key", "unknown", "--store", "store"],
        vec!["--compat=git", "init", "--key", "unknown", "--store", "store", "target"],
        vec!["--compat=git", "snapshot", "seal", "--store", "store"],
    ] {
        assert!(!brit(dir, &args).status.success(), "{args:?}");
        assert!(!dir.join("target").exists());
        assert!(!dir.join("store").exists());
    }
    Ok(())
}

#[test]
fn every_compiled_command_declares_its_contract_and_only_qualified_commands_offer_git() -> TestResult {
    let temp = tempfile::tempdir()?;
    let surface: Value = serde_json::from_slice(&ok(temp.path(), &["--cli-surface-json"]))?;
    let contracts = surface["commandContracts"].as_array().expect("command contracts");
    for sub in surface["command"]["subcommands"].as_array().expect("commands") {
        if sub["name"] != "help" {
            assert_eq!(contracts.iter().filter(|c| c["command"] == sub["name"]).count(), 1);
        }
    }
    let row = |name: &str| {
        contracts
            .iter()
            .find(|row| row["command"] == name)
            .expect("declared command")
    };
    assert_eq!(row("init")["gitCompat"], "supported-forms");
    assert_eq!(row("snapshot")["native"], "elohim");
    assert_eq!(row("snapshot")["gitCompat"], "undeclared");
    assert_eq!(row("stash")["native"], "external-git-guidance");
    Ok(())
}

#[test]
fn concurrent_founders_with_one_key_observe_one_root_and_preserve_untracked_files() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let dir = scratch.path();
    fs::create_dir(dir.join("new"))?;
    fs::write(dir.join("new/content"), "keep this file outside the genesis tree")?;
    ok(dir, &["peer", "identity", "key", "--create", "--key", "steward"]);
    let args = ["init", "new", "--key", "steward", "--store", "objects"];
    let start = std::sync::Barrier::new(4);
    let receipts = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    ok(dir, &args)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("join founder"))
            .collect::<Vec<_>>()
    });
    assert!(receipts.windows(2).all(|pair| pair[0] == pair[1]));
    assert_eq!(
        fs::read(dir.join("new/content"))?,
        b"keep this file outside the genesis tree"
    );
    Ok(())
}

#[test]
fn git_compat_populates_an_empty_metadata_directory_in_place() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let dir = scratch.path();
    for name in ["brit-work", "git-work"] {
        fs::create_dir_all(dir.join(name).join(".git"))?;
        fs::write(dir.join(name).join("untracked"), "keep")?;
    }
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&dir.join("brit-work/.git").metadata()?);
    let oracle = gix_testtools::git_command(dir)
        .args(["init", "-b", "demo", "git-work"])
        .output()?;
    assert!(oracle.status.success(), "{oracle:?}");
    ok(dir, &["--compat=git", "init", "-b", "demo", "brit-work"]);
    let meta = dir.join("brit-work/.git");
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::MetadataExt::ino(&meta.metadata()?), inode);
    assert_eq!(fs::read(meta.join("HEAD"))?, fs::read(dir.join("git-work/.git/HEAD"))?);
    assert_eq!(fs::read(dir.join("brit-work/untracked"))?, b"keep");
    assert!(gix::open(&meta)?.head()?.is_unborn());
    assert!(!meta.join("HEAD.lock").exists());
    Ok(())
}

#[test]
fn git_compat_refuses_partial_metadata_without_overwriting_it() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let meta = scratch.path().join("work/.git");
    fs::create_dir_all(&meta)?;
    fs::write(meta.join("config"), b"# preserve operator work\n")?;
    let out = brit(scratch.path(), &["--compat=git", "init", "work"]);
    assert!(!out.status.success());
    assert_eq!(fs::read(meta.join("config"))?, b"# preserve operator work\n");
    assert_eq!(fs::read_dir(&meta)?.count(), 1);
    Ok(())
}

#[test]
fn git_compat_reinit_reports_the_linked_worktree_metadata_and_keeps_head() -> TestResult {
    let fixture = tempfile::tempdir()?;
    let dir = fixture.path();
    let git = |args: &[&str]| gix_testtools::git_command(dir).args(args).output();
    assert!(git(&["init", "-b", "main"])?.status.success());
    assert!(git(&["commit", "--allow-empty", "-m", "first"])?.status.success());
    assert!(git(&["worktree", "add", "-b", "second", "linked"])?.status.success());
    let head = gix::open(dir.join("linked"))?.head_id()?.detach();
    let oracle = git(&["init", "linked"])?;
    assert!(oracle.status.success(), "{oracle:?}");
    assert_eq!(ok(dir, &["--compat=git", "init", "linked"]), oracle.stdout);
    assert_eq!(gix::open(dir.join("linked"))?.head_id()?.detach(), head);
    Ok(())
}
