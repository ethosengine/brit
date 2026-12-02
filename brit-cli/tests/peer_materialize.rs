//! Public CLI replay across separately governed local repositories.
use gix_testtools::{git as fixture, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn init(dir: &Path, name: &str) -> Result<PathBuf> {
    let path = dir.join(name);
    fs::create_dir(&path)?;
    fixture(&path, "init -b main")?;
    fs::write(path.join("identity"), name)?;
    fixture(&path, "add identity")?;
    fixture(&path, "commit -m initial")?;
    Ok(path)
}

fn head(path: &Path) -> Result<String> {
    Ok(fixture(path, "rev-parse HEAD")?.trim().into())
}

fn pin(path: &Path, selector: &str, oid: &str) -> Result<()> {
    fixture(path, &format!("update-index --add --cacheinfo 160000,{oid},{selector}"))?;
    fixture(path, "commit -m select")?;
    Ok(())
}

fn entry(cache: &Path) -> Value {
    json!({"cache":cache,"acceptedRef":"refs/heads/main"})
}

fn invoke(dir: &Path, verb: &str, focus: &str, opts: &[&str], success: bool) -> Result<Value> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brit"));
    gix_testtools::configure_git_environment(&mut cmd, dir);
    let result = cmd
        .current_dir(dir)
        .args(["peer", verb, "--scope", "scope.json", "--focus", focus])
        .args(opts)
        .output()?;
    assert_eq!(
        result.status.success(),
        success,
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(serde_json::from_slice(&result.stdout)?)
}

fn checkout(root: &Path, reading: &Value, repo: &str, id: &str) -> PathBuf {
    let node = reading["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|node| node["repository"] == repo && node["commit"] == id)
        .expect("matching node");
    root.join(node["checkout"].as_str().expect("local checkout"))
}

#[test]
fn scoped_diamond_and_versioned_cycle_from_multiple_focuses() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let app = init(dir, "app")?;
    let first_app = head(&app)?;
    let b = init(dir, "b")?;
    let c = init(dir, "c")?;
    let lib = init(dir, "lib")?;
    let old = head(&lib)?;
    pin(&lib, "optional-app", &first_app)?;
    let new = head(&lib)?;
    pin(&b, "library", &old)?;
    pin(&c, "library", &new)?;
    pin(&app, "first", &head(&b)?)?;
    pin(&app, "second", &head(&c)?)?;
    pin(&app, "shared", &old)?;
    pin(&app, "unpublished-private-team", &new)?;
    let scope = json!({
      "repositories":{"app":entry(&app),"b":entry(&b),"c":entry(&c),"lib":entry(&lib)},
      "edges":[{"from":"app","path":"first","to":"b"},{"from":"app","path":"second","to":"c"},
      {"from":"app","path":"shared","to":"lib"},{"from":"b","path":"library","to":"lib"},
      {"from":"c","path":"library","to":"lib"},{"from":"lib","path":"optional-app","to":"app"}]
    });
    fs::write(dir.join("scope.json"), serde_json::to_vec(&scope)?)?;
    let graph = invoke(dir, "graph", "app", &[], true)?;
    assert!(!graph.to_string().contains("unpublished-private-team"));
    let nodes = graph["nodes"].as_array().expect("nodes");
    assert_eq!(nodes.len(), 6);
    assert!(nodes.iter().any(|n| n["commit"] == first_app));
    assert_eq!(nodes.iter().filter(|n| n["commit"] == old).count(), 1);
    assert!(nodes.iter().any(|n| n["commit"] == new));
    assert!(graph["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .any(|e| e["status"] == "visited"));
    let args = ["--into", "workspace"];
    fs::rename(&c, dir.join("offline-c"))?;
    let partial = invoke(dir, "materialize", "app", &args, false)?;
    assert!(partial["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .any(|n| n["repository"] == "c" && n["status"] == "unavailable"));
    fs::rename(dir.join("offline-c"), &c)?;
    let replay = invoke(dir, "materialize", "app", &args, true)?;
    assert_eq!(replay["nodes"].as_array().expect("nodes").len(), 6);
    let objects = dir.join("workspace");
    assert_eq!(head(&checkout(&objects, &replay, "lib", &old))?, old);
    assert_eq!(head(&checkout(&objects, &replay, "lib", &new))?, new);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let blob = fixture(&lib, "rev-parse HEAD:identity")?;
        let blob = blob.trim();
        let path = Path::new(".git/objects").join(&blob[..2]).join(&blob[2..]);
        assert_eq!(
            checkout(&objects, &replay, "lib", &old).join(&path).metadata()?.ino(),
            checkout(&objects, &replay, "lib", &new).join(&path).metadata()?.ino()
        );
    }
    let shallow = invoke(dir, "graph", "app", &["--depth", "1"], false)?;
    assert!(shallow["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .any(|e| e["status"] == "limit"));
    assert_eq!(
        invoke(dir, "graph", "lib", &[], true)?["nodes"]
            .as_array()
            .expect("nodes")
            .len(),
        2
    );
    assert_eq!(invoke(dir, "graph", "b", &[], true)?["nodes"][1]["commit"], old);
    assert_eq!(invoke(dir, "graph", "c", &[], true)?["nodes"][1]["commit"], new);
    Ok(())
}

#[test]
fn accepted_release_resume_missing_blob_and_replay_history() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let app = init(dir, "app")?;
    let lib = init(dir, "lib")?;
    let old = head(&lib)?;
    fs::write(lib.join("identity"), "second")?;
    fixture(&lib, "commit -am second")?;
    let new = head(&lib)?;
    let selector = |commit: &str| serde_json::to_vec(&json!({"repo":"upstream/library","commit":commit}));
    fs::write(
        app.join("tools.json"),
        serde_json::to_vec(
            &json!({"tools":{"library":{"source":{"kind":"peer","repo":"upstream/library","path":"selected.json"}}}}),
        )?,
    )?;
    fs::write(app.join("selected.json"), selector(&old)?)?;
    fixture(&app, "add selected.json tools.json")?;
    fixture(&app, "commit -m policy")?;
    let historic = head(&app)?;
    fs::write(app.join("selected.json"), selector(&new)?)?;
    fixture(&app, "commit -am update")?;
    let tip = head(&app)?;
    fs::write(lib.join("identity"), "uncommitted edits")?;
    let scope = json!({"repositories":{"consumer":entry(&app),"upstream/library":entry(&lib)},"edges":[{"from":"consumer","registry":"tools.json","tool":"library","path":"legacy","to":"upstream/library"}]});
    fs::write(dir.join("scope.json"), serde_json::to_vec(&scope)?)?;
    let blob = fixture(&lib, "rev-parse HEAD:identity")?;
    let blob = blob.trim();
    let object = lib.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    let saved = dir.join("unavailable");
    fs::rename(&object, &saved)?;
    let args = ["--into", "snapshots"];
    let missing = invoke(dir, "materialize", "consumer", &args, false)?;
    assert!(missing.to_string().contains(blob), "{missing}");
    let record = dir.join("snapshots/peer-materialization.json");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&record)?)?["reading"],
        missing
    );
    // A retry replays the recorded consumer even after its accepted ref advances.
    fs::write(app.join("later"), "newer consumer")?;
    fixture(&app, "add later")?;
    fixture(&app, "commit -m later")?;
    let advanced = head(&app)?;
    fs::rename(saved, object)?;
    let repaired = invoke(dir, "materialize", "consumer", &args, true)?;
    assert_eq!(repaired["nodes"][0]["status"], "reused");
    assert_eq!(repaired["revision"], tip);
    let target = checkout(&dir.join("snapshots"), &repaired, "upstream/library", &new);
    assert_eq!(head(&target)?, new);
    assert_eq!(fs::read_to_string(target.join("identity"))?, "second");
    let replay = invoke(
        dir,
        "materialize",
        "consumer",
        &["--revision", &historic, "--into", "snapshots"],
        true,
    )?;
    assert_eq!(replay["nodes"][1]["commit"], old);
    assert_eq!(
        fs::read_to_string(checkout(&dir.join("snapshots"), &replay, "upstream/library", &old).join("identity"))?,
        "lib"
    );
    assert_eq!(head(&app)?, advanced);
    assert_eq!(fs::read_to_string(lib.join("identity"))?, "uncommitted edits");
    fs::write(target.join("identity"), "work in snapshot")?;
    let dirty = invoke(dir, "materialize", "consumer", &args, false)?;
    assert!(dirty.to_string().contains("edits preserved"));
    assert_eq!(fs::read_to_string(target.join("identity"))?, "work in snapshot");
    pin(&app, "legacy", &old)?;
    let conflict = invoke(dir, "graph", "consumer", &[], false)?;
    let reason = conflict["edges"][0]["reason"].as_str().expect("conflict");
    assert!(reason.contains(&old) && reason.contains(&new));
    Ok(())
}

#[test]
fn identical_commits_have_independent_checkouts_and_leave_v1_edits_in_place() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let consumer = init(dir, "app")?;
    let first = init(dir, "library")?;
    fixture(dir, "clone -q library mirror")?;
    let id = head(&first)?;
    pin(&consumer, "a", &id)?;
    pin(&consumer, "b", &id)?;
    let scope = json!({"repositories":{"app":entry(&consumer),"team/a":entry(&first),"team/b":entry(&dir.join("mirror"))},
        "edges":[{"from":"app","path":"a","to":"team/a"},{"from":"app","path":"b","to":"team/b"}]});
    fs::write(dir.join("scope.json"), serde_json::to_vec(&scope)?)?;
    let workspace = dir.join("out");
    fs::create_dir_all(workspace.join(&id))?;
    fs::write(workspace.join(&id).join("private-edit"), "legacy")?;
    fs::write(
        workspace.join("peer-materialization.json"),
        r#"{"format":"brit-peer-materialization-v1","reading":{"complete":true}}"#,
    )?;
    let report = invoke(dir, "materialize", "app", &["--into", "out"], true)?;
    assert_eq!(report["legacyCheckoutsRetained"], true);
    let a = checkout(&workspace, &report, "team/a", &id);
    let b = checkout(&workspace, &report, "team/b", &id);
    assert_ne!(a, b);
    assert_eq!(head(&a)?, head(&b)?);
    fs::write(a.join("identity"), "only A")?;
    fixture(&a, "config private.test only-A")?;
    assert_eq!(fs::read_to_string(b.join("identity"))?, "library");
    assert!(!fs::read_to_string(b.join(".git/config"))?.contains("only-A"));
    assert_eq!(fs::read_to_string(workspace.join(&id).join("private-edit"))?, "legacy");
    let rerun = invoke(dir, "materialize", "app", &["--into", "out"], false)?;
    assert!(rerun["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .any(|n| n["repository"] == "team/b" && n["status"] == "reused"));
    Ok(())
}

#[test]
#[cfg(unix)]
fn offline_workspace_rebuilds_a_real_consumer_from_nested_gitlinks() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let app = init(dir, "app")?;
    let lib = init(dir, "library")?;
    let leaf = init(dir, "leaf")?;
    fs::write(leaf.join("answer.h"), "#define ANSWER 42\n")?;
    fixture(&leaf, "add answer.h")?;
    fixture(&leaf, "commit -m header")?;
    fs::write(lib.join("library.h"), "#include \"impl/answer.h\"\n")?;
    fs::write(
        lib.join(".gitmodules"),
        "[submodule \"impl\"]\n  path = impl\n  url = ../leaf\n",
    )?;
    fixture(&lib, "add library.h .gitmodules")?;
    fixture(&lib, "commit -m library")?;
    pin(&lib, "impl", &head(&leaf)?)?;
    fs::write(
        app.join("main.c"),
        "#include \"deps/lib/library.h\"\nint main(void) {return ANSWER == 42 ? 0 : 1;}\n",
    )?;
    fs::write(app.join(".gitmodules"), "[submodule \"lib\"]\n  path = deps/lib\n  url = ../library\n[submodule \"private\"]\n  path = private-library\n  url = ../undisclosed\n")?;
    fixture(&app, "add main.c .gitmodules")?;
    fixture(&app, "commit -m consumer")?;
    pin(&app, "deps/lib", &head(&lib)?)?;
    // A second committed edge is physically out of scope.
    pin(&app, "private-library", &head(&leaf)?)?;
    let mut scope = json!({"repositories":{"app":entry(&app),"lib":entry(&lib),"leaf":entry(&leaf)},"edges":[
        {"from":"app","path":"deps/lib","to":"lib"},{"from":"lib","path":"impl","to":"leaf"}]});
    fs::write(dir.join("scope.json"), serde_json::to_vec(&scope)?)?;
    let args = ["--into", "out"];
    let workspace = dir.join("out");
    let first = invoke(dir, "materialize", "app", &args, true)?;
    let build = workspace.join(first["buildRoot"].as_str().expect("ordinary build root"));
    let selected_header = fixture(&leaf, "rev-parse HEAD:answer.h")?.trim().to_owned();
    let library_header = fixture(&lib, "rev-parse HEAD:library.h")?.trim().to_owned();
    let compile = |root: &Path| -> Result<()> {
        let exe = dir.join("consumer-bin");
        let result = Command::new("cc")
            .current_dir(root)
            .args(["-MMD", "-MF"])
            .arg(dir.join("compiled.d"))
            .args(["main.c", "-o"])
            .arg(&exe)
            .output()?;
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let inputs = fs::read_to_string(dir.join("compiled.d"))?;
        assert!(inputs.contains("deps/lib/impl/answer.h") && inputs.contains("deps/lib/library.h"));
        assert_eq!(
            fixture(root, "hash-object deps/lib/impl/answer.h")?.trim(),
            selected_header
        );
        assert!(Command::new(exe).status()?.success());
        Ok(())
    };
    compile(&build)?;
    assert!(!build.join("private-library/answer.h").exists());
    for (name, repo) in [("app", &app), ("library", &lib), ("leaf", &leaf)] {
        fs::rename(repo, dir.join(format!("offline-{name}")))?;
    }
    // Remove one clean checkout in the test, requiring real object recovery from
    // the destination. The original repository remains completely disconnected.
    let old_library = workspace.join(first["nodes"][1]["checkout"].as_str().expect("library checkout"));
    fs::rename(&old_library, dir.join("removed-library-snapshot"))?;
    let retained = workspace
        .join("object-pool/sha1")
        .join(&library_header[..2])
        .join(&library_header[2..]);
    let unavailable = dir.join("held-back-object");
    fs::rename(&retained, &unavailable)?;
    let partial = invoke(dir, "materialize", "app", &args, false)?;
    assert!(partial.to_string().contains(&library_header));
    assert!(fs::read_dir(workspace.join("materialization-history"))?
        .filter_map(|entry| entry.ok())
        .any(|entry| fs::read(entry.path())
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|r| r["reading"] == first)));
    fs::rename(unavailable, retained)?;
    let replay = invoke(dir, "materialize", "app", &args, true)?;
    assert_eq!(replay["acceptedReading"], "previous-local-observation");
    assert_eq!(first["buildRoot"], replay["buildRoot"]);
    assert!(old_library.join("library.h").is_file());
    compile(&build)?;
    fs::write(build.join("deps/lib/impl/answer.h"), "#define ANSWER 7\n")?;
    let dirty = invoke(dir, "materialize", "app", &args, false)?;
    assert!(dirty["buildError"].as_str().is_some());
    assert_eq!(
        fs::read_to_string(build.join("deps/lib/impl/answer.h"))?,
        "#define ANSWER 7\n"
    );
    scope["edges"].as_array_mut().expect("edges").pop();
    fs::write(dir.join("scope.json"), serde_json::to_vec(&scope)?)?;
    let restricted = invoke(dir, "materialize", "app", &args, true)?;
    let narrower = workspace.join(restricted["buildRoot"].as_str().expect("re-scoped layout"));
    assert_ne!(build, narrower);
    assert!(!narrower.join("deps/lib/impl/answer.h").exists());
    // A receipt from a path-only scope is insufficient for a newly required signed identity.
    scope["repositories"]["lib"]["repoCid"] = json!("bafyreidqdfg3jo6fzo2xyx2icpclgp7xksy4kheq6qzdq6ibccojbcd3oa");
    fs::write(dir.join("scope.json"), serde_json::to_vec(&scope)?)?;
    let unbound = invoke(dir, "materialize", "app", &args, false)?;
    assert!(unbound.to_string().contains("identity observation"));
    fs::rename(dir.join("offline-library"), &lib)?;
    let mismatch = invoke(dir, "materialize", "app", &args, false)?;
    assert!(mismatch.to_string().contains("repoCid"));

    Ok(())
}
