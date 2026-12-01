use std::process::Command;

use gix_testtools::TestResult;

#[test]
fn version_output_is_stable_in_text_and_json() -> TestResult {
    let fixture = gix_testtools::tempfile::tempdir()?;
    let invoke = |args: &[&str]| -> TestResult<String> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
        gix_testtools::configure_git_environment(&mut command, fixture.path());
        let out = command
            .current_dir(fixture.path())
            .env_remove("EPR_FEEDBACK_ROOT")
            .args(args)
            .output()?;
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{args:?} only writes to stdout");
        Ok(String::from_utf8(out.stdout)?)
    };

    let version = env!("CARGO_PKG_VERSION");
    let commit = env!("BRIT_GIT_SHA");
    let state = env!("BRIT_SOURCE_STATE");
    let features = env!("BRIT_FEATURES");
    assert!(
        commit == "unavailable" || (commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit())),
        "builds report a full commit ID or the source-archive fallback: {commit}"
    );
    assert_eq!(invoke(&["-V"])?, format!("brit {version}\n"), "short version");
    assert_eq!(
        invoke(&["--version"])?,
        format!("brit {version}\nsource HEAD: {commit}\nsource state: {state}\nfrontend presets: {features}\n"),
        "long version"
    );

    let presets: Vec<_> = features.split_terminator(',').collect();
    let json = invoke(&["--version", "--json"])?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json)?,
        serde_json::json!({
            "id": "brit",
            "version": version,
            "sourceCommit": commit,
            "sourceState": state,
            "frontendPresets": presets
        }),
        "version JSON has exactly the identity fields"
    );
    assert_eq!(
        json,
        format!(
            "{{\"id\":\"brit\",\"version\":{version},\"sourceCommit\":{commit},\"sourceState\":{state},\"frontendPresets\":{presets}}}\n",
            version = serde_json::to_string(version)?,
            commit = serde_json::to_string(commit)?,
            state = serde_json::to_string(state)?,
            presets = serde_json::to_string(&presets)?,
        ),
        "version JSON is one compact line in wire order"
    );
    for args in [
        &["--json", "--version"][..],
        &["-V", "--json"][..],
        &["--json", "-V"][..],
    ] {
        assert_eq!(invoke(args)?, json, "{args:?} emits identical JSON");
    }
    Ok(())
}
