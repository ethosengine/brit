//! Initialize a submodule in a fresh linked worktree and update it to the index pin.
use anyhow::{ensure, Result};
use cli_journey::support::{
    runner::{brit_bin, BritInvocation, Capture},
    test_repo::TestRepo,
};
use std::{fs, path::Path};

fn brit(repo: &Path, args: &[&str]) -> Result<Capture> {
    BritInvocation::new(brit_bin().expect("built Brit binary"))
        .current_dir(repo)
        .args(args.iter().copied())
        .run()
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = gix_testtools::git_command(repo).args(args).output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn stage_pin(repo: &Path, commit: &str) -> Result<()> {
    git(
        repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{commit},deps/child"),
        ],
    )?;
    Ok(())
}

fn commit_submodule(parent: &TestRepo, child: &TestRepo, commit_id: &str) -> Result<()> {
    let url = child.path().to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    stage_pin(parent.path(), commit_id)?;
    parent.commit_file(
        ".gitmodules",
        &format!(
            "[submodule \"child-name\"]
    path = deps/child
    url = {url}
"
        ),
    )?;
    Ok(())
}

#[test]
fn fetches_pins_reachable_only_from_tags() -> gix_testtools::TestResult {
    let child = TestRepo::new("tagged-submodule-origin")?;
    for key in [
        "uploadpack.allowAnySHA1InWant",
        "uploadpack.allowReachableSHA1InWant",
        "uploadpack.allowTipSHA1InWant",
    ] {
        git(child.path(), &["config", key, "false"])?;
    }
    git(child.path(), &["switch", "--detach"])?;
    let first_commit_id = child.commit_file("tracked", "first pinned commit\n")?;
    child.commit_file("tracked", "first tag tip\n")?;
    git(child.path(), &["tag", "first-release"])?;
    git(child.path(), &["switch", "main"])?;
    assert!(
        git(child.path(), &["branch", "--contains", &first_commit_id])?.is_empty(),
        "the first pin is reachable only from the tag"
    );

    let parent = TestRepo::new("tagged-submodule-parent")?;
    commit_submodule(&parent, &child, &first_commit_id)?;
    let checkout = parent.path().join("deps/child");
    let args = ["submodule", "update", "--init", "deps/child"];
    let result = brit(parent.path(), &args)?;
    assert!(result.status.success(), "fresh submodule update: {}", result.stderr);
    let git_dir = git(&checkout, &["rev-parse", "--absolute-git-dir"])?;
    let head = Path::new(&git_dir).join("HEAD");
    assert_eq!(
        fs::read_to_string(&head)?.trim(),
        first_commit_id,
        "fresh HEAD is detached at the pin"
    );
    assert_eq!(fs::read(checkout.join("tracked"))?, b"first pinned commit\n");

    // Publish a second tag after cloning. The pin is an ancestor of the tag tip,
    // so its object ID is absent from the server's v0 advertisement.
    git(child.path(), &["switch", "--detach"])?;
    let next_commit_id = child.commit_file("tracked", "second pinned commit\n")?;
    let tag_tip_id = child.commit_file("tracked", "second tag tip\n")?;
    git(child.path(), &["tag", "second-release"])?;
    git(child.path(), &["switch", "main"])?;
    assert!(
        git(child.path(), &["branch", "--contains", &next_commit_id])?.is_empty(),
        "the second pin is reachable only from the new tag"
    );
    git(&checkout, &["config", "protocol.version", "0"])?;
    git(&checkout, &["config", "remote.origin.tagOpt", "--no-tags"])?;
    assert!(
        !gix_testtools::git_command(&checkout)
            .args(["cat-file", "-e", &next_commit_id])
            .output()?
            .status
            .success(),
        "the initialized checkout lacks the new pin"
    );
    // A local tag of the same name points elsewhere; the fallback must not rewrite it.
    // It names a tree, so no remote tag can fast-forward it.
    let local_tag_id = git(&checkout, &["rev-parse", "HEAD^{tree}"])?;
    git(&checkout, &["tag", "second-release", &local_tag_id])?;
    stage_pin(parent.path(), &next_commit_id)?;
    let result = brit(parent.path(), &args)?;
    assert!(result.status.success(), "existing submodule update: {}", result.stderr);
    assert_eq!(
        fs::read_to_string(&head)?.trim(),
        next_commit_id,
        "updated HEAD is detached at the pin"
    );
    assert_eq!(fs::read(checkout.join("tracked"))?, b"second pinned commit\n");
    assert_eq!(
        git(&checkout, &["rev-parse", "refs/tags/second-release"])?,
        local_tag_id,
        "the fallback fetch does not force a differing local tag"
    );
    assert_ne!(local_tag_id, tag_tip_id, "the local and remote tags differ");
    Ok(())
}

#[test]
fn unreachable_pin_refuses_without_changing_the_parent_checkout() -> gix_testtools::TestResult {
    let child = TestRepo::new("missing-submodule-origin")?;
    let missing_commit_id = "1111111111111111111111111111111111111111";
    let parent = TestRepo::new("missing-submodule-parent")?;
    commit_submodule(&parent, &child, missing_commit_id)?;
    let root = parent.path();
    let head = parent.head_id()?;
    let index = fs::read(root.join(".git/index"))?;
    let gitmodules = fs::read(root.join(".gitmodules"))?;
    let status = git(root, &["--no-optional-locks", "status", "--porcelain"])?;
    // Protocol v0 advertises the branch even though the tag refspec has no matches.
    let result = brit(
        root,
        &[
            "-c",
            "protocol.version=0",
            "submodule",
            "update",
            "--init",
            "deps/child",
        ],
    )?;
    assert!(!result.status.success(), "an unavailable pin must refuse");
    assert!(
        result.stderr.contains(&format!(
            "No ref the remote serves contains pinned commit {missing_commit_id}"
        )),
        "{}",
        result.stderr
    );
    // The server may close the connection before its refusal is read, which surfaces as an
    // IO error (seen as "Broken pipe" on linux-arm and macOS runners); either way the
    // transport error stays in the source chain under the pin message.
    assert!(
        result
            .stderr
            .contains(&format!("upload-pack: not our ref {missing_commit_id}"))
            || result
                .stderr
                .contains("An IO error occurred when talking to the server"),
        "the transport error remains in the source chain: {}",
        result.stderr
    );
    assert_eq!(parent.head_id()?, head, "the parent HEAD is untouched");
    assert_eq!(
        fs::read(root.join(".git/index"))?,
        index,
        "the parent index is untouched"
    );
    assert_eq!(
        fs::read(root.join(".gitmodules"))?,
        gitmodules,
        "the parent files are untouched"
    );
    assert_eq!(git(root, &["--no-optional-locks", "status", "--porcelain"])?, status);
    assert!(!root.join("deps/child").exists(), "no submodule checkout was published");
    Ok(())
}

#[test]
fn initializes_linked_worktree_and_refuses_to_overwrite_local_changes() -> Result<()> {
    let child = TestRepo::new("submodule-origin")?;
    let first = child.commit_file("tracked", "first\n")?;
    child.commit_file("tracked", "remote HEAD\n")?;
    let parent = TestRepo::new("submodule-parent")?;
    let url = child.path().to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    stage_pin(parent.path(), &first)?;
    parent.commit_file(
        ".gitmodules",
        &format!(
            "[submodule \"child-name\"]
    path = deps/child
    url = {url}
"
        ),
    )?;

    let destinations = tempfile::tempdir()?;
    let linked = destinations.path().join("linked");
    let linked_path = linked.to_str().expect("UTF-8 fixture path");
    let added = brit(parent.path(), &["worktree", "add", "--detach", linked_path])?;
    ensure!(added.status.success(), "worktree add: {}", added.stderr);

    let unknown = brit(&linked, &["submodule", "update", "--init", "unknown"])?;
    assert!(!unknown.status.success(), "unknown paths must refuse");
    assert!(unknown.stderr.contains("Unknown submodule path"), "{}", unknown.stderr);
    for flag in ["--recursive", "--remote"] {
        let refused = brit(
            parent.path(),
            &["-C", linked_path, "submodule", "update", "--init", flag],
        )?;
        assert!(!refused.status.success(), "{flag} must refuse");
        assert!(
            refused.stderr.contains(&format!("does not support {flag}")),
            "{}",
            refused.stderr
        );
    }

    let args = ["submodule", "update", "--init", "deps/child"];
    let result = brit(&linked, &args)?;
    ensure!(result.status.success(), "submodule update: {}", result.stderr);
    let checkout = linked.join("deps/child");
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"])?, first);
    assert_eq!(fs::read(checkout.join("tracked"))?, b"first\n");
    assert_eq!(git(&linked, &["config", "--local", "submodule.child-name.url"])?, url);
    assert!(checkout.join(".git").is_file(), "submodule must have a gitfile");
    let gitdir = git(&checkout, &["rev-parse", "--absolute-git-dir"])?;
    let expected = git(
        &linked,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "modules/child-name",
        ],
    )?;
    assert_eq!(Path::new(&gitdir).canonicalize()?, Path::new(&expected).canonicalize()?);
    let head = Path::new(&gitdir).join("HEAD");
    assert_eq!(fs::read_to_string(&head)?.trim(), first, "HEAD must be detached");

    let index = Path::new(&gitdir).join("index");
    let index_before = fs::metadata(&index)?.modified()?;
    git(&checkout, &["config", "remote.origin.url", "./offline"])?;
    let result = brit(&linked, &args)?;
    ensure!(result.status.success(), "repeat update: {}", result.stderr);
    assert_eq!(
        fs::metadata(&index)?.modified()?,
        index_before,
        "repeat must leave index untouched"
    );
    git(&checkout, &["config", "remote.origin.url", &url])?;

    git(child.path(), &["rm", "tracked"])?;
    child.commit_file("tracked/nested", "new gitlink\n")?;
    let next = child.commit_file("blocked", "remote file\n")?;
    stage_pin(&linked, &next)?;
    fs::write(checkout.join("tracked"), "local edits\n")?;
    let dirty = brit(&linked, &args)?;
    assert!(!dirty.status.success(), "dirty submodule must refuse");
    assert!(dirty.stderr.contains("local modifications"), "{}", dirty.stderr);
    assert_eq!(fs::read(checkout.join("tracked"))?, b"local edits\n");
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"])?, first);

    fs::write(checkout.join("tracked"), "first\n")?;
    fs::write(Path::new(&gitdir).join("info/exclude"), "/blocked\n")?;
    fs::write(checkout.join("blocked"), "ignored local file\n")?;
    let blocked = brit(&linked, &args)?;
    assert!(
        !blocked.status.success(),
        "update must refuse an ignored path collision"
    );
    assert!(blocked.stderr.contains("would overwrite"), "{}", blocked.stderr);
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"])?, first);
    assert_eq!(fs::read(checkout.join("tracked"))?, b"first\n");
    assert_eq!(fs::read(checkout.join("blocked"))?, b"ignored local file\n");
    assert_eq!(fs::metadata(&index)?.modified()?, index_before);
    fs::remove_file(checkout.join("blocked"))?;
    git(&checkout, &["config", "remote.origin.url", "./offline"])?;
    let result = brit(&linked, &["submodule", "update", "deps/child"])?;
    ensure!(result.status.success(), "fetch and update: {}", result.stderr);
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"])?, next);
    assert_eq!(fs::read(checkout.join("tracked/nested"))?, b"new gitlink\n");
    assert_eq!(fs::read(checkout.join("blocked"))?, b"remote file\n");
    Ok(())
}
