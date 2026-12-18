//! Verified reads through the `brit-build-ref` CLI: a stored record is returned only when it
//! decodes strictly, its signature verifies against its own `agentId`, and it binds to the ref it
//! was found under. An unverifiable record is reported on stderr and never printed as a result;
//! a failed git read exits non-zero instead of reading as absence.
//!
//! `BRIT_BUILD_REF_BIN` selects the binary under test (default: this package's build).

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

use brit_epr::{
    elohim::{
        attestation::{
            build::{BuildAttestationContentNode, BuildBody, BuildNote},
            covenant::{decode_covenant_record, CovenantClauseKind},
        },
        refs::{read_verified, Admission, BritRefManager, Lookup},
    },
    engine::{cid::BritCid, content_node::ContentNode, signing::AgentKey},
};
use serde_json::Value;

const STEP: &str = "gate:elohim-storage";
const STEP_REF: &str = "refs/notes/brit/build/gate%3Aelohim-storage";

fn bin() -> PathBuf {
    std::env::var_os("BRIT_BUILD_REF_BIN")
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_brit-build-ref")), PathBuf::from)
}

fn git_bytes(repo: &Path, args: &[&str]) -> Vec<u8> {
    let out = gix_testtools::git_command(repo)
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
    out.stdout
}

fn git(repo: &Path, args: &[&str]) -> String {
    String::from_utf8(git_bytes(repo, args))
        .expect("git output is UTF-8")
        .trim()
        .to_string()
}

fn git_stdin(repo: &Path, args: &[&str], input: &[u8]) -> String {
    use std::io::Write;
    let mut child = gix_testtools::git_command(repo)
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("git spawns");
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(input)
        .expect("stdin accepts input");
    let out = child.wait_with_output().expect("git exits");
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout)
        .expect("git output is UTF-8")
        .trim()
        .to_string()
}

fn repo() -> tempfile::TempDir {
    let tmp = tempfile::TempDir::new().expect("temporary repository");
    git(tmp.path(), &["init", "-q", "--initial-branch=main"]);
    git(tmp.path(), &["commit", "-q", "--allow-empty", "-m", "init"]);
    tmp
}

fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["commit", "-q", "--allow-empty", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

fn brit(repo: &Path, args: &[&str]) -> Output {
    brit_command(repo).args(args).output().expect("brit-build-ref runs")
}

fn brit_command(repo: &Path) -> Command {
    let mut command = Command::new(bin());
    gix_testtools::configure_git_environment(&mut command, repo)
        .env_remove("BRIT_BUILD_EPOCH")
        .arg("--repo")
        .arg(repo);
    command
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("stderr is UTF-8")
}

fn put_build(repo: &Path, step: &str, inputs: &str, success: bool, rev: &str) {
    put_build_output(repo, step, inputs, success, rev, &[]);
}

fn put_build_output(repo: &Path, step: &str, inputs: &str, success: bool, rev: &str, flags: &[&str]) -> Output {
    let out = run_build_put(&mut brit_command(repo), step, inputs, success, rev, flags);
    assert!(out.status.success(), "build put: {}", stderr(&out));
    out
}

fn run_build_put(command: &mut Command, step: &str, inputs: &str, success: bool, rev: &str, flags: &[&str]) -> Output {
    let manifest = BritCid::compute_raw(b"manifest").to_string();
    let output = BritCid::compute_raw(b"output").to_string();
    command
        .args([
            "build",
            "put",
            "--step",
            step,
            "--manifest",
            &manifest,
            "--output",
            &output,
            "--inputs-hash",
            inputs,
            "--success",
            if success { "true" } else { "false" },
            "--commit",
            rev,
        ])
        .args(flags)
        .output()
        .expect("brit-build-ref runs")
}

/// The note on `commit` under `notes_ref`, as stored.
fn note(repo: &Path, notes_ref: &str, commit: &str) -> Value {
    serde_json::from_str(&git(repo, &["notes", "--ref", notes_ref, "show", commit])).expect("note is JSON")
}

/// Replace (or create) the note on `commit` with exactly `bytes`.
fn write_note_bytes(repo: &Path, notes_ref: &str, commit: &str, bytes: &[u8]) {
    let blob = git_stdin(repo, &["hash-object", "-w", "--stdin"], bytes);
    git(repo, &["notes", "--ref", notes_ref, "add", "-f", "-C", &blob, commit]);
}

fn write_note(repo: &Path, notes_ref: &str, commit: &str, value: &Value) {
    write_note_bytes(
        repo,
        notes_ref,
        commit,
        &serde_json::to_vec(value).expect("JSON encodes"),
    );
}

/// The signed fields of a stored note: its `body` in the envelope format, the note itself in the
/// frozen legacy format. Tampering goes here, so a test changes what was signed.
fn body_mut(v: &mut Value) -> &mut Value {
    if v.get("body").is_some() {
        return &mut v["body"];
    }
    v
}

fn find(repo: &Path, step: &str, inputs: &str) -> (Vec<Value>, String) {
    let out = brit(repo, &["build", "find", "--step", step, "--inputs-hash", inputs]);
    assert!(out.status.success(), "find exits 0: {}", stderr(&out));
    let rows: Value = serde_json::from_str(&stdout(&out)).expect("find prints one JSON document");
    (rows.as_array().expect("find prints an array").clone(), stderr(&out))
}

fn unverifiable_lines(err: &str) -> Vec<&str> {
    err.lines().filter(|l| l.starts_with("unverifiable: ")).collect()
}

/// A signed build node for `step`, by `key`.
fn signed_build(key: &AgentKey, step: &str, inputs: &str, success: bool) -> BuildAttestationContentNode {
    let mut node = BuildAttestationContentNode {
        manifest_cid: BritCid::compute_raw(b"manifest"),
        step_name: step.to_string(),
        inputs_hash: inputs.to_string(),
        output_cid: BritCid::compute_raw(b"output"),
        agent_id: key.agent_id(),
        hardware_profile: serde_json::json!({"arch": "x86_64"}),
        build_duration_ms: 7,
        built_at: "2026-10-29T00:00:00Z".to_string(),
        success,
        signature: String::new(),
    };
    node.signature = key.sign(&node.canonical_bytes().expect("node encodes"));
    node
}

fn verified_build(bytes: &[u8], step: &str) -> BuildNote {
    match read_verified(bytes, |body: &BuildBody| {
        if body.step_name == step {
            Ok(())
        } else {
            Err(format!("expected the note for {step}, got {}", body.step_name))
        }
    }) {
        Admission::Verified(note) => note,
        other => panic!("the build note must verify: {other:?}"),
    }
}

#[test]
fn build_put_defaults_to_epoch_two_and_prints_only_the_verified_notes_cid() -> gix_testtools::TestResult {
    let tmp = repo();
    let out = put_build_output(tmp.path(), STEP, "closure-1", true, "HEAD", &[]);
    let stored = git(tmp.path(), &["notes", "--ref", STEP_REF, "show", "HEAD"]);
    let wire: Value = serde_json::from_str(&stored)?;
    assert_eq!(wire["epoch"], 2, "the default writes the epoch-2 envelope");
    assert!(wire.get("commit").is_none(), "the envelope omits commit");
    assert!(wire["body"].get("commit").is_none(), "the epoch-2 body omits commit");
    assert!(
        out.stderr.is_empty(),
        "default put is silent on stderr: {}",
        stderr(&out)
    );
    let cid = verified_build(stored.as_bytes(), STEP).compute_cid()?;
    assert_eq!(
        stdout(&out),
        format!("{cid}\n"),
        "bare put prints exactly one line with the canonical CID of the verified note"
    );
    Ok(())
}

#[test]
fn build_put_json_reports_the_same_cid_as_verified_reads() -> gix_testtools::TestResult {
    let tmp = repo();
    let repo = tmp.path();
    let commit_id = git(repo, &["rev-parse", "HEAD"]);
    commit(repo, "advance HEAD");
    let out = put_build_output(repo, STEP, "closure-1", true, "HEAD~1", &["--epoch", "3", "--json"]);
    assert!(
        out.stderr.is_empty(),
        "epoch-3 put is silent on stderr: {}",
        stderr(&out)
    );
    let line = stdout(&out);
    assert!(line.ends_with('\n'), "JSON output is newline terminated");
    assert_eq!(line.lines().count(), 1, "JSON output fits on one line");
    let receipt: Value = serde_json::from_str(&line)?;
    let stored = git(repo, &["notes", "--ref", STEP_REF, "show", &commit_id]);
    let wire: Value = serde_json::from_str(&stored)?;
    assert_eq!(wire["epoch"], 3, "put writes epoch 3");
    assert_eq!(wire["body"]["commit"], commit_id, "epoch 3 signs the full commit ID");
    let note = verified_build(stored.as_bytes(), STEP);
    let body = note.body();
    let cid = note.compute_cid()?.to_string();
    assert_eq!(
        receipt,
        serde_json::json!({
            "cid": cid,
            "agentId": body.agent_id,
            "builtAt": body.built_at,
            "step": STEP,
            "commit": commit_id,
        }),
        "put reports the canonical CID used by bare put and the metadata of the attached note"
    );

    let out = brit(repo, &["build", "get", "--step", STEP, "--commit", &commit_id]);
    assert!(out.status.success(), "get succeeds: {}", stderr(&out));
    let attestation: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(attestation["cid"], receipt["cid"], "get identifies the note put wrote");
    assert_eq!(attestation["commit"], commit_id, "get exposes the signed commit");

    let (rows, err) = find(repo, STEP, "closure-1");
    assert!(err.is_empty(), "find emits no diagnostic: {err}");
    assert_eq!(
        rows,
        [serde_json::json!({"commit": commit_id, "attestation": attestation})],
        "find identifies the same commit and attestation as get"
    );
    Ok(())
}

#[test]
fn build_put_epoch_two_preserves_the_wire_and_output_contracts() -> gix_testtools::TestResult {
    let tmp = repo();
    let repo = tmp.path();
    let commit_id = git(repo, &["rev-parse", "HEAD"]);
    commit(repo, "advance HEAD");
    let out = put_build_output(repo, STEP, "closure-1", true, "HEAD~1", &["--epoch", "2"]);
    let stored = git(repo, &["notes", "--ref", STEP_REF, "show", &commit_id]);
    let wire: Value = serde_json::from_str(&stored)?;
    assert_eq!(wire["epoch"], 2, "the flag selects the epoch-2 envelope");
    assert!(wire["body"].get("commit").is_none(), "the epoch-2 body omits commit");
    let cid = verified_build(stored.as_bytes(), STEP).compute_cid()?.to_string();
    assert_eq!(stdout(&out), format!("{cid}\n"), "bare put prints exactly the CID line");
    assert!(
        out.stderr.is_empty(),
        "epoch-2 put is silent on stderr: {}",
        stderr(&out)
    );

    let out = brit(repo, &["build", "get", "--step", STEP, "--commit", &commit_id]);
    assert!(out.status.success() && out.stderr.is_empty(), "get: {}", stderr(&out));
    let attestation: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(attestation["cid"], cid, "get returns the verified note");
    let (rows, err) = find(repo, STEP, "closure-1");
    assert!(err.is_empty(), "find emits no diagnostic: {err}");
    assert_eq!(
        rows,
        [serde_json::json!({"commit": commit_id, "attestation": attestation})],
        "find returns the same verified note"
    );

    let out = put_build_output(repo, STEP, "closure-1", true, "HEAD~1", &["--epoch", "2", "--json"]);
    let stored = git(repo, &["notes", "--ref", STEP_REF, "show", &commit_id]);
    let note = verified_build(stored.as_bytes(), STEP);
    let body = note.body();
    let line = stdout(&out);
    assert!(
        line.ends_with('\n') && line.lines().count() == 1,
        "JSON output is exactly one line"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&line)?,
        serde_json::json!({
            "cid": note.compute_cid()?.to_string(),
            "agentId": body.agent_id,
            "builtAt": body.built_at,
            "step": STEP,
            "commit": commit_id,
        }),
        "the epoch-2 JSON receipt still contains all five fields and the resolved commit ID"
    );
    assert!(
        out.stderr.is_empty(),
        "epoch-2 JSON put is silent on stderr: {}",
        stderr(&out)
    );
    Ok(())
}

#[test]
fn build_put_refuses_to_replace_a_newer_epoch() -> gix_testtools::TestResult {
    let tmp = repo();
    let repo = tmp.path();
    let commit_id = git(repo, &["rev-parse", "HEAD"]);
    put_build_output(repo, STEP, "original", true, &commit_id, &["--epoch", "3"]);
    let raw_note = || git_bytes(repo, &["notes", "--ref", STEP_REF, "show", &commit_id]);
    let before = raw_note();
    let objects = git(repo, &["count-objects"]);
    let store = brit_epr::engine::object_store::LocalObjectStore::for_git_dir(&repo.join(".git"));
    let mut stored_before = store.list()?;
    stored_before.sort_unstable();

    for flags in [&[][..], &["--json"][..]] {
        let out = run_build_put(&mut brit_command(repo), STEP, "replacement", false, "HEAD", flags);
        assert_eq!(out.status.code(), Some(3), "downgrade {flags:?}: {}", stderr(&out));
        assert!(out.stdout.is_empty(), "a refused put {flags:?} prints no receipt");
        assert_eq!(
            stderr(&out),
            format!("brit build put: refusing to replace a brit.build@3 note on {commit_id} with brit.build@2; the existing note is newer\n"),
            "the refusal is the only diagnostic in {flags:?} mode"
        );
        assert_eq!(raw_note(), before, "the raw note bytes are unchanged after {flags:?}");
    }
    assert_eq!(git(repo, &["count-objects"]), objects, "refusal creates no Git objects");
    let mut stored_after = store.list()?;
    stored_after.sort_unstable();
    assert_eq!(stored_after, stored_before, "refusal stores no attestation");

    let out = brit(repo, &["build", "get", "--step", STEP, "--commit", &commit_id]);
    assert!(out.status.success() && out.stderr.is_empty(), "get: {}", stderr(&out));
    let view: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(view["epoch"], 3, "get still returns the newer view");
    assert_eq!(view["commit"], commit_id, "the newer view binds the commit");
    assert_eq!(view["inputsHash"], "original", "the original attestation survives");
    Ok(())
}

#[test]
fn build_put_allows_equal_epochs_and_upgrades_with_different_signers() -> gix_testtools::TestResult {
    let tmp = repo();
    let repo = tmp.path();
    let key_path = repo.join(".git/brit/agent-key");
    let mut previous_signer = None;
    for (epoch, inputs) in [(2, "first @2"), (2, "second @2"), (3, "upgrade"), (3, "second @3")] {
        let key = AgentKey::generate(&key_path)?;
        let signer = key.agent_id();
        assert_ne!(
            previous_signer.as_ref(),
            Some(&signer),
            "each writer uses a different key"
        );
        let out = put_build_output(repo, STEP, inputs, true, "HEAD", &["--epoch", &epoch.to_string()]);
        assert_eq!(out.status.code(), Some(0), "the write by a new signer succeeds");
        let stored = git(repo, &["notes", "--ref", STEP_REF, "show", "HEAD"]);
        let wire: Value = serde_json::from_str(&stored)?;
        assert_eq!(wire["epoch"], epoch, "put stores the requested epoch");
        let note = verified_build(stored.as_bytes(), STEP);
        assert_eq!(note.body().agent_id, signer, "the new signer's note stands");
        assert_eq!(note.body().inputs_hash, inputs, "put stores the replacement");
        previous_signer = Some(signer);
        std::fs::remove_file(&key_path)?;
    }
    Ok(())
}

#[test]
fn build_put_epoch_flag_overrides_the_environment() {
    let tmp = repo();
    let repo = tmp.path();
    for (flags, epoch) in [(&["--epoch", "2"][..], 2), (&[][..], 3)] {
        let out = run_build_put(
            brit_command(repo).env("BRIT_BUILD_EPOCH", "3"),
            STEP,
            "closure-1",
            true,
            "HEAD",
            flags,
        );
        assert!(out.status.success(), "build put {flags:?}: {}", stderr(&out));
        assert_eq!(
            note(repo, STEP_REF, "HEAD")["epoch"],
            epoch,
            "the environment selects epoch 3 unless overridden by the flag"
        );
        assert!(
            out.stderr.is_empty(),
            "put {flags:?} is silent on stderr: {}",
            stderr(&out)
        );
    }
}

#[test]
fn build_put_help_documents_exit_statuses() {
    let tmp = repo();
    let out = brit(tmp.path(), &["build", "put", "--help"]);
    assert_eq!(out.status.code(), Some(0), "help succeeds: {}", stderr(&out));
    let help = stdout(&out);
    for line in [
        "Exit status:",
        "0  Note written",
        "3  A newer-epoch note stands at this commit and nothing was written",
        "2  Usage error",
        "1  Any other failure",
    ] {
        assert!(help.contains(line), "build put help includes {line:?}");
    }
}

#[test]
fn build_put_reports_other_failures_with_exit_one() {
    let tmp = repo();
    let out = run_build_put(&mut brit_command(tmp.path()), STEP, "closure-1", true, "missing", &[]);
    assert_eq!(out.status.code(), Some(1), "unresolvable commit: {}", stderr(&out));
    assert!(out.stdout.is_empty(), "a failed put prints no receipt");
}

#[test]
fn build_put_rejects_invalid_epochs_without_writes() {
    let tmp = repo();
    let repo = tmp.path();
    let objects = git(repo, &["count-objects"]);
    for (value, flags) in [
        (None, &["--epoch", "4"][..]),
        (Some("1"), &[][..]),
        (None, &["--epoch", "junk"][..]),
    ] {
        let mut command = brit_command(repo);
        if let Some(value) = value {
            command.env("BRIT_BUILD_EPOCH", value);
        }
        let out = run_build_put(&mut command, STEP, "closure-1", true, "HEAD", flags);
        assert_eq!(out.status.code(), Some(2), "invalid epoch: {}", stderr(&out));
        assert!(
            stderr(&out).contains("--epoch"),
            "the error identifies the epoch option"
        );
        assert!(out.stdout.is_empty(), "an invalid epoch prints no receipt");
        assert!(
            git(repo, &["for-each-ref", "refs/notes/brit/build/"]).is_empty(),
            "no build refs were written"
        );
        assert_eq!(git(repo, &["count-objects"]), objects, "no Git objects were written");
        assert!(!repo.join(".git/brit").exists(), "no brit state was written");
    }
}

#[test]
fn copied_build_note_is_misplaced_only_when_it_signs_the_commit() -> gix_testtools::TestResult {
    let tmp = repo();
    let repo = tmp.path();
    let source = git(repo, &["rev-parse", "HEAD"]);
    let target = commit(repo, "same input closure");
    let refs = BritRefManager::new(repo)?;
    put_build_output(repo, STEP, "closure-1", true, &source, &["--epoch", "3"]);
    git(repo, &["notes", "--ref", STEP_REF, "copy", &source, &target]);
    let misplaced = refs.get_build_ref(STEP, &target)?;
    assert!(
        matches!(misplaced, Lookup::MisplacedAttestation { ref at, ref reason }
            if at == &target && reason.signed_commit == source),
        "the copied signed note is misplaced: {misplaced:?}"
    );

    let out = brit(repo, &["build", "get", "--step", STEP, "--commit", &target]);
    assert!(
        out.status.success() && out.stdout.is_empty(),
        "get returns no attestation"
    );
    let expected = format!("misplaced-attestation: {target} signed commit {source}");
    assert!(stderr(&out).contains(&expected), "{}", stderr(&out));
    let (rows, err) = find(repo, STEP, "closure-1");
    assert_eq!(rows.len(), 1, "only the original attachment is returned");
    assert_eq!(rows[0]["commit"], source);
    assert_eq!(err.trim(), expected);

    let old = include_bytes!("fixtures/epoch2-orchestrator-note.json");
    let old_wire: Value = serde_json::from_slice(old)?;
    let old_step = "gate:orchestrator";
    let old_ref = "refs/notes/brit/build/gate%3Aorchestrator";
    write_note_bytes(repo, old_ref, &source, old);
    git(repo, &["notes", "--ref", old_ref, "copy", &source, &target]);
    let out = brit(repo, &["build", "get", "--step", old_step, "--commit", &target]);
    assert!(out.status.success() && out.stderr.is_empty(), "{}", stderr(&out));
    let old_view: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(old_view["epoch"], 2, "the copied epoch-2 note still verifies");
    assert!(old_view.get("commit").is_none(), "an epoch-2 body names no commit");
    let inputs = old_wire["body"]["inputsHash"]
        .as_str()
        .expect("fixture records its inputs");
    let (rows, err) = find(repo, old_step, inputs);
    assert!(err.is_empty(), "{err}");
    assert_eq!(rows.len(), 2, "both locations of the epoch-2 note verify");
    Ok(())
}

// ─── build find ──────────────────────────────────────────────────────────────

/// Captured verbatim from Elohim's `refs/notes/brit/build/gate%3Aorchestrator`,
/// on commit 293da567277d5b8153c0f5eea3bcad1148dc25b9; note blob
/// 1bdf5cbe7498f185b9cfad86b79646271dbd30ff. No signing key is needed to read it.
#[test]
fn real_epoch_two_gate_note_reads_without_diagnostics() -> gix_testtools::TestResult {
    let bytes = include_bytes!("fixtures/epoch2-orchestrator-note.json");
    let stored: Value = serde_json::from_slice(bytes).expect("captured note is JSON");
    assert_eq!(stored["epoch"], 2, "exercise the reported envelope epoch");
    let step = stored["body"]["stepName"].as_str().expect("note names its step");
    let inputs = stored["body"]["inputsHash"].as_str().expect("note names its inputs");
    let tmp = repo();
    let commit_id = git(tmp.path(), &["rev-parse", "HEAD"]);
    write_note_bytes(
        tmp.path(),
        "refs/notes/brit/build/gate%3Aorchestrator",
        &commit_id,
        bytes,
    );

    let mut expected = stored["body"].clone();
    for field in ["epoch", "scheme", "key", "sig"] {
        expected[field] = stored[field].clone();
    }
    expected["cid"] = verified_build(bytes, step).compute_cid()?.to_string().into();
    let out = brit(tmp.path(), &["build", "get", "--step", step, "--commit", &commit_id]);
    assert!(out.status.success(), "get succeeds: {}", stderr(&out));
    assert!(out.stderr.is_empty(), "no unverifiable or held line: {}", stderr(&out));
    let actual: Value = serde_json::from_slice(&out.stdout).expect("get prints a verified note");
    assert_eq!(actual, expected, "the real note's signed fields survive verification");

    let (rows, err) = find(tmp.path(), step, inputs);
    assert!(err.is_empty(), "find emits no unverifiable or held line: {err}");
    assert_eq!(
        rows,
        [serde_json::json!({"commit": commit_id, "attestation": expected})]
    );
    Ok(())
}

#[test]
fn find_drops_a_note_whose_success_was_flipped() {
    let tmp = repo();
    let red = commit(tmp.path(), "red");
    put_build(tmp.path(), STEP, "closure-1", false, &red);
    let mut v = note(tmp.path(), STEP_REF, &red);
    assert_eq!(v["epoch"], 2, "the default writes the epoch-2 envelope");
    body_mut(&mut v)["success"] = Value::Bool(true);
    write_note(tmp.path(), STEP_REF, &red, &v);

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert!(rows.is_empty(), "a flipped verdict is never returned: {rows:?}");
    let lines = unverifiable_lines(&err);
    assert_eq!(lines.len(), 1, "{err}");
    assert!(lines[0].starts_with(&format!("unverifiable: {red} ")), "{err}");
}

#[test]
fn find_drops_a_note_copied_under_another_step() {
    let tmp = repo();
    let c = commit(tmp.path(), "c");
    put_build(tmp.path(), "gate:other", "closure-1", true, &c);
    let other = note(tmp.path(), "refs/notes/brit/build/gate%3Aother", &c);
    write_note(tmp.path(), STEP_REF, &c, &other);

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert!(
        rows.is_empty(),
        "a note bound to another step is not this step's: {rows:?}"
    );
    assert_eq!(unverifiable_lines(&err).len(), 1, "{err}");
    let (rows, err) = find(tmp.path(), "gate:other", "closure-1");
    assert_eq!(rows.len(), 1, "the original still reads where it was written: {err}");
}

#[test]
fn find_drops_a_note_with_an_appended_field() {
    let tmp = repo();
    let c = commit(tmp.path(), "c");
    put_build(tmp.path(), STEP, "closure-1", true, &c);
    let stored = note(tmp.path(), STEP_REF, &c);
    let mut v = stored.clone();
    v["admitted"] = Value::Bool(true);
    write_note(tmp.path(), STEP_REF, &c, &v);
    let d = commit(tmp.path(), "d");
    let mut v = stored;
    body_mut(&mut v)["admitted"] = Value::Bool(true);
    write_note(tmp.path(), STEP_REF, &d, &v);

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert!(rows.is_empty(), "an unknown field is not decoded away: {rows:?}");
    assert_eq!(
        unverifiable_lines(&err).len(),
        2,
        "beside the envelope and inside its body: {err}"
    );
}

#[test]
fn find_returns_a_foreign_key_note_under_its_own_agent_id_and_no_standing() {
    let tmp = repo();
    let c = commit(tmp.path(), "c");
    let keys = tempfile::TempDir::new().expect("foreign key dir");
    let foreign = AgentKey::generate(&keys.path().join("foreign")).expect("foreign key");
    let node = signed_build(&foreign, STEP, "closure-1", true);
    write_note(
        tmp.path(),
        STEP_REF,
        &c,
        &serde_json::to_value(&node).expect("node encodes"),
    );

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert!(unverifiable_lines(&err).is_empty(), "{err}");
    assert_eq!(rows.len(), 1);
    let row = rows[0].as_object().expect("row is an object");
    let mut row_keys: Vec<&str> = row.keys().map(String::as_str).collect();
    row_keys.sort_unstable();
    assert_eq!(
        row_keys,
        ["attestation", "commit"],
        "no verdict flag rides beside the row"
    );
    assert_eq!(row["commit"], c.as_str());
    let att = row["attestation"].as_object().expect("attestation is an object");
    assert_eq!(
        att["agentId"],
        foreign.agent_id().as_str(),
        "provenance is the signer's own key"
    );
    let mut keys: Vec<&str> = att.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agentId",
            "buildDurationMs",
            "builtAt",
            "cid",
            "hardwareProfile",
            "inputsHash",
            "manifestCid",
            "outputCid",
            "signature",
            "stepName",
            "success"
        ],
        "the legacy fields and the canonical CID"
    );
}

#[test]
fn find_rows_carry_the_envelope_view_of_a_new_note() {
    let tmp = repo();
    let c = commit(tmp.path(), "c");
    put_build_output(tmp.path(), STEP, "closure-1", true, &c, &["--epoch", "3"]);
    let stored = note(tmp.path(), STEP_REF, &c);
    let mut stored_keys: Vec<&str> = stored
        .as_object()
        .expect("note is an object")
        .keys()
        .map(String::as_str)
        .collect();
    stored_keys.sort_unstable();
    assert_eq!(
        stored_keys,
        ["body", "epoch", "key", "scheme", "sig"],
        "stored in the @3 format"
    );
    assert_eq!(
        (stored["epoch"].as_u64(), stored["scheme"].as_u64()),
        (Some(3), Some(0))
    );

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert!(err.is_empty(), "{err}");
    assert_eq!(rows.len(), 1);
    let att = rows[0]["attestation"].as_object().expect("attestation is an object");
    let mut keys: Vec<&str> = att.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agentId",
            "buildDurationMs",
            "builtAt",
            "cid",
            "commit",
            "epoch",
            "hardwareProfile",
            "inputsHash",
            "key",
            "manifestCid",
            "outputCid",
            "scheme",
            "sig",
            "stepName",
            "success"
        ],
        "the body's signed fields, envelope metadata, and canonical CID"
    );
    assert_eq!(att["agentId"], stored["body"]["agentId"]);
    assert_eq!(att["sig"], stored["sig"]);
}

/// A note framed in a scheme or epoch this reader does not implement is HELD: named on stderr as
/// `held: <commit> <reason>`, never a row (so never a reuse candidate) and never an
/// `unverifiable:` line.
#[test]
fn find_and_get_report_held_notes_apart_and_never_as_rows() {
    let tmp = repo();
    let a = commit(tmp.path(), "a");
    put_build(tmp.path(), STEP, "closure-1", true, &a);
    let stored = note(tmp.path(), STEP_REF, &a);
    let s = commit(tmp.path(), "unknown scheme");
    let mut v = stored.clone();
    v["scheme"] = Value::from(0xfe01_u16);
    write_note(tmp.path(), STEP_REF, &s, &v);
    let e = commit(tmp.path(), "unknown epoch");
    let mut v = stored;
    v["epoch"] = Value::from(4);
    write_note(tmp.path(), STEP_REF, &e, &v);

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert_eq!(rows.len(), 1, "only the verified note is a candidate: {rows:?}");
    assert_eq!(rows[0]["commit"], a.as_str());
    assert!(unverifiable_lines(&err).is_empty(), "held is not unverifiable: {err}");
    let held: Vec<&str> = err.lines().filter(|l| l.starts_with("held: ")).collect();
    assert_eq!(held.len(), 2, "{err}");
    assert!(
        held.iter()
            .any(|l| l.starts_with(&format!("held: {s} signature scheme 65025 "))),
        "{err}"
    );
    assert!(
        held.iter().any(|l| l.starts_with(&format!("held: {e} note epoch 4 "))),
        "{err}"
    );

    let out = brit(tmp.path(), &["build", "get", "--step", STEP, "--commit", &s]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).is_empty(),
        "a held note is never printed: {}",
        stdout(&out)
    );
    let err = stderr(&out);
    let mut lines = err.lines();
    assert_eq!(
        lines.next(),
        Some(format!("no build ref found for step={STEP} commit={s}").as_str())
    );
    assert!(
        lines.next().is_some_and(|l| l.starts_with(&format!("held: {s} "))),
        "{err}"
    );
}

#[test]
fn find_returns_a_valid_red_attestation() {
    let tmp = repo();
    let c = commit(tmp.path(), "c");
    put_build(tmp.path(), STEP, "closure-1", false, &c);
    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert!(unverifiable_lines(&err).is_empty(), "{err}");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["attestation"]["success"], false);
}

#[test]
fn find_keeps_only_verified_rows_matching_both_step_and_input() {
    let tmp = repo();
    let a = commit(tmp.path(), "a");
    put_build(tmp.path(), STEP, "closure-1", true, &a);
    let b = commit(tmp.path(), "b");
    put_build(tmp.path(), STEP, "closure-2", true, &b);
    let other = commit(tmp.path(), "same input, different method");
    put_build(tmp.path(), "gate:other", "closure-1", true, &other);
    let (other_rows, _) = find(tmp.path(), "gate:other", "closure-1");
    assert_eq!(other_rows.len(), 1);
    assert_eq!(other_rows[0]["commit"], other.as_str());
    let t = commit(tmp.path(), "t");
    write_note_bytes(tmp.path(), STEP_REF, &t, b"not json at all");

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["commit"], a.as_str());
    let lines = unverifiable_lines(&err);
    assert_eq!(
        lines.len(),
        1,
        "a valid note for another closure is not unverifiable: {err}"
    );
    assert!(lines[0].starts_with(&format!("unverifiable: {t} ")), "{err}");
}

#[test]
fn find_drops_a_note_whose_signature_is_not_hex_and_keeps_its_siblings() {
    let tmp = repo();
    let a = commit(tmp.path(), "a");
    put_build(tmp.path(), STEP, "closure-1", true, &a);
    // The frozen format with a signature that is not hex, and the envelope format with signature
    // bytes of the wrong length.
    let z = commit(tmp.path(), "z");
    let keys = tempfile::TempDir::new().expect("key dir");
    let key = AgentKey::generate(&keys.path().join("k")).expect("key");
    let mut v = serde_json::to_value(signed_build(&key, STEP, "closure-1", true)).expect("node encodes");
    v["signature"] = Value::String("zz".to_string());
    write_note(tmp.path(), STEP_REF, &z, &v);
    let y = commit(tmp.path(), "y");
    let mut v = note(tmp.path(), STEP_REF, &a);
    v["sig"] = Value::from(vec![0u8; 63]);
    write_note(tmp.path(), STEP_REF, &y, &v);

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert_eq!(rows.len(), 1, "the valid note survives its siblings: {err}");
    assert_eq!(rows[0]["commit"], a.as_str());
    let lines = unverifiable_lines(&err);
    assert_eq!(lines.len(), 2, "{err}");
    for c in [&z, &y] {
        let line = lines
            .iter()
            .find(|l| l.starts_with(&format!("unverifiable: {c} ")))
            .unwrap_or_else(|| panic!("{c}: {err}"));
        assert!(line.contains("signature"), "{err}");
    }
}

#[test]
fn find_drops_a_note_signed_by_one_key_and_claiming_another() {
    let tmp = repo();
    let a = commit(tmp.path(), "a");
    put_build(tmp.path(), STEP, "closure-1", true, &a);
    let keys = tempfile::TempDir::new().expect("key dir");
    let signer = AgentKey::generate(&keys.path().join("signer")).expect("signer key");
    let claimed = AgentKey::generate(&keys.path().join("claimed")).expect("claimed key");
    let mut v = serde_json::to_value(signed_build(&signer, STEP, "closure-1", true)).expect("node encodes");
    v["agentId"] = Value::String(claimed.agent_id());
    let i = commit(tmp.path(), "i");
    write_note(tmp.path(), STEP_REF, &i, &v);

    let (rows, err) = find(tmp.path(), STEP, "closure-1");
    assert_eq!(rows.len(), 1, "{err}");
    assert_eq!(rows[0]["commit"], a.as_str());
    let lines = unverifiable_lines(&err);
    assert_eq!(lines.len(), 1, "{err}");
    assert!(lines[0].starts_with(&format!("unverifiable: {i} ")), "{err}");
    assert!(lines[0].contains("signature"), "{err}");
}

#[test]
fn find_on_a_step_without_notes_is_an_empty_answer() {
    let tmp = repo();
    let (rows, err) = find(tmp.path(), "no-such-step", "closure-1");
    assert!(rows.is_empty());
    assert!(err.is_empty(), "{err}");
}

#[test]
fn find_fails_when_git_cannot_read_the_notes() {
    let tmp = repo();
    let blob = git_stdin(tmp.path(), &["hash-object", "-w", "--stdin"], b"not a notes commit");
    git(tmp.path(), &["update-ref", STEP_REF, &blob]);
    let out = brit(
        tmp.path(),
        &["build", "find", "--step", STEP, "--inputs-hash", "closure-1"],
    );
    assert!(
        !out.status.success(),
        "a failed notes read is not an empty answer: stdout={}",
        stdout(&out)
    );
    assert!(stdout(&out).trim().is_empty(), "no result document on failure");
}

// ─── build get ───────────────────────────────────────────────────────────────

#[test]
fn get_miss_keeps_the_miss_line_and_exit_zero() {
    let tmp = repo();
    let out = brit(tmp.path(), &["build", "get", "--step", STEP]);
    assert!(out.status.success());
    assert!(stdout(&out).is_empty());
    assert_eq!(
        stderr(&out).lines().next(),
        Some(format!("no build ref found for step={STEP} commit=HEAD").as_str())
    );
}

#[test]
fn get_returns_a_verified_note() {
    let tmp = repo();
    put_build(tmp.path(), STEP, "closure-1", true, "HEAD");
    let out = brit(tmp.path(), &["build", "get", "--step", STEP]);
    assert!(out.status.success(), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).expect("get prints JSON");
    assert_eq!(v["stepName"], STEP);
    assert_eq!(v["inputsHash"], "closure-1");
}

#[test]
fn get_unverifiable_reads_as_the_miss_line_then_the_reason() {
    let tmp = repo();
    let head = git(tmp.path(), &["rev-parse", "HEAD"]);
    put_build(tmp.path(), STEP, "closure-1", false, "HEAD");
    let mut v = note(tmp.path(), STEP_REF, &head);
    body_mut(&mut v)["success"] = Value::Bool(true);
    write_note(tmp.path(), STEP_REF, &head, &v);

    let out = brit(tmp.path(), &["build", "get", "--step", STEP]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).is_empty(),
        "a tampered note is never printed: {}",
        stdout(&out)
    );
    let err = stderr(&out);
    let mut lines = err.lines();
    assert_eq!(
        lines.next(),
        Some(format!("no build ref found for step={STEP} commit=HEAD").as_str())
    );
    assert!(
        lines
            .next()
            .is_some_and(|l| l.starts_with(&format!("unverifiable: {head} "))),
        "{err}"
    );
}

#[test]
fn get_fails_when_git_cannot_read_the_notes() {
    let tmp = repo();
    let blob = git_stdin(tmp.path(), &["hash-object", "-w", "--stdin"], b"not a notes commit");
    git(tmp.path(), &["update-ref", STEP_REF, &blob]);
    let out = brit(tmp.path(), &["build", "get", "--step", STEP]);
    assert!(
        !out.status.success(),
        "a failed notes read is not a miss: {}",
        stderr(&out)
    );
}

// ─── deploy / validate get ───────────────────────────────────────────────────

#[test]
fn deploy_and_validate_get_drop_a_tampered_record() {
    let tmp = repo();
    let artifact = BritCid::compute_raw(b"artifact").to_string();
    let out = brit(
        tmp.path(),
        &[
            "deploy",
            "put",
            "--step",
            STEP,
            "--env",
            "staging",
            "--artifact",
            &artifact,
            "--endpoint",
            "https://x",
            "--health-check-epr",
            "epr:x/health",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let out = brit(
        tmp.path(),
        &[
            "validate",
            "put",
            "--step",
            STEP,
            "--check",
            "lint@v1",
            "--artifact",
            &artifact,
            "--result",
            "fail",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));

    let deploy = brit(tmp.path(), &["deploy", "get", "--step", STEP, "--env", "staging"]);
    assert!(deploy.status.success());
    let v: Value = serde_json::from_str(&stdout(&deploy)).expect("deploy get prints JSON");
    assert_eq!(v["environmentLabel"], "staging");
    let validate = brit(tmp.path(), &["validate", "get", "--step", STEP, "--check", "lint@v1"]);
    assert!(validate.status.success());
    let v: Value = serde_json::from_str(&stdout(&validate)).expect("validate get prints JSON");
    assert_eq!(v["result"], "fail", "a valid failing check is still returned");

    for (ref_name, field, value, args) in [
        (
            "refs/notes/brit/deploy/gate%3Aelohim-storage/staging",
            "healthStatus",
            "unreachable",
            vec!["deploy", "get", "--step", STEP, "--env", "staging"],
        ),
        (
            "refs/notes/brit/validate/gate%3Aelohim-storage/lint%40v1",
            "result",
            "pass",
            vec!["validate", "get", "--step", STEP, "--check", "lint@v1"],
        ),
    ] {
        let mut v: Value = serde_json::from_str(&git(tmp.path(), &["cat-file", "-p", ref_name])).expect("blob is JSON");
        assert_eq!(
            v["epoch"], 2,
            "{ref_name}: a new record is written in the envelope format"
        );
        body_mut(&mut v)[field] = Value::String(value.to_string());
        let blob = git_stdin(
            tmp.path(),
            &["hash-object", "-w", "--stdin"],
            &serde_json::to_vec(&v).expect("JSON encodes"),
        );
        git(tmp.path(), &["update-ref", ref_name, &blob]);
        let out = brit(tmp.path(), &args);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(
            stdout(&out).is_empty(),
            "{ref_name}: tampered record printed: {}",
            stdout(&out)
        );
        let err = stderr(&out);
        assert!(err.lines().next().is_some_and(|l| l.starts_with("no ")), "{err}");
        assert_eq!(unverifiable_lines(&err).len(), 1, "{err}");
    }
}

/// A valid deploy or validation record filed under a ref it was not signed for does not read as
/// that ref's answer: deploy binds step and environment, validation binds its check.
#[test]
fn deploy_and_validate_get_drop_a_record_filed_under_another_ref() {
    let tmp = repo();
    let artifact = BritCid::compute_raw(b"artifact").to_string();
    let out = brit(
        tmp.path(),
        &[
            "deploy",
            "put",
            "--step",
            STEP,
            "--env",
            "staging",
            "--artifact",
            &artifact,
            "--endpoint",
            "https://x",
            "--health-check-epr",
            "epr:x/health",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let out = brit(
        tmp.path(),
        &[
            "validate",
            "put",
            "--step",
            STEP,
            "--check",
            "lint@v1",
            "--artifact",
            &artifact,
            "--result",
            "pass",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));

    let deploy_oid = git(
        tmp.path(),
        &["rev-parse", "refs/notes/brit/deploy/gate%3Aelohim-storage/staging"],
    );
    let validate_oid = git(
        tmp.path(),
        &["rev-parse", "refs/notes/brit/validate/gate%3Aelohim-storage/lint%40v1"],
    );
    git(
        tmp.path(),
        &[
            "update-ref",
            "refs/notes/brit/deploy/gate%3Aelohim-storage/prod",
            &deploy_oid,
        ],
    );
    git(
        tmp.path(),
        &["update-ref", "refs/notes/brit/deploy/other-step/staging", &deploy_oid],
    );
    git(
        tmp.path(),
        &[
            "update-ref",
            "refs/notes/brit/validate/gate%3Aelohim-storage/other",
            &validate_oid,
        ],
    );

    for args in [
        vec!["deploy", "get", "--step", STEP, "--env", "prod"],
        vec!["deploy", "get", "--step", "other-step", "--env", "staging"],
        vec!["validate", "get", "--step", STEP, "--check", "other"],
    ] {
        let out = brit(tmp.path(), &args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        assert!(stdout(&out).is_empty(), "{args:?}: printed {}", stdout(&out));
        let err = stderr(&out);
        assert!(
            err.lines().next().is_some_and(|l| l.starts_with("no ")),
            "{args:?}: {err}"
        );
        assert_eq!(unverifiable_lines(&err).len(), 1, "{args:?}: {err}");
    }
}

// ─── covenant ────────────────────────────────────────────────────────────────

fn put_clause(repo: &Path, session: &str, quote: &str) -> Value {
    let out = brit(
        repo,
        &[
            "covenant",
            "put",
            "--session",
            session,
            "--kind",
            CovenantClauseKind::AffirmsStewardOfRecord.as_str(),
            "--party",
            "human:t",
            "--quote",
            quote,
            "--output-json",
        ],
    );
    assert!(out.status.success(), "covenant put: {}", stderr(&out));
    serde_json::from_str(&stdout(&out)).expect("covenant put prints JSON")
}

/// The record stored at `ref_name`, as stored.
fn stored_record(repo: &Path, ref_name: &str) -> Value {
    serde_json::from_str(&git(repo, &["cat-file", "-p", ref_name])).expect("record is JSON")
}

fn write_ref_json(repo: &Path, ref_name: &str, value: &Value) {
    let blob = git_stdin(
        repo,
        &["hash-object", "-w", "--stdin"],
        &serde_json::to_vec(value).expect("JSON encodes"),
    );
    git(repo, &["update-ref", ref_name, &blob]);
}

// Ed25519 multicodec prefix followed by 32 bytes of 0x2a.
const CARRY_PAYLOAD: &str =
    r#"{"runner":"did:key:z6MkhHrTbtosB4xyyJM217fS4ry35F7JhZ5oA9uVHErBJDL5","projects":["gate"],"refs":["self/*"]}"#;

fn put_carry(repo: &Path, session: &str, payload: &str, expiry: &[&str]) -> Output {
    let mut args = vec![
        "covenant",
        "put",
        "--session",
        session,
        "--kind",
        "grantsCarry",
        "--party",
        "human:t",
        "--quote",
        "carry this project",
        "--payload-json",
        payload,
        "--output-json",
    ];
    args.extend_from_slice(expiry);
    brit(repo, &args)
}

#[test]
fn covenant_put_refuses_invalid_carry_without_writes() {
    let tmp = repo();
    let objects = git(tmp.path(), &["count-objects"]);
    let within = (chrono::Utc::now() + chrono::TimeDelta::hours(1)).to_rfc3339();
    let too_late = (chrono::Utc::now() + chrono::TimeDelta::hours(25)).to_rfc3339();
    for (payload, expiry, reason) in [
        ("{}", &["--valid-until", within.as_str()][..], "invalid payload"),
        (CARRY_PAYLOAD, &[][..], "validUntil is required"),
        (CARRY_PAYLOAD, &["--valid-until", too_late.as_str()][..], "24 hours"),
        (
            CARRY_PAYLOAD,
            &["--valid-until", "2000-01-01T00:00:00Z"][..],
            "before validFrom",
        ),
    ] {
        let out = put_carry(tmp.path(), "s1", payload, expiry);
        assert!(!out.status.success(), "put must refuse {reason}");
        assert!(stdout(&out).is_empty(), "a refusal prints no successful result");
        assert!(stderr(&out).contains(reason), "{}", stderr(&out));
    }
    assert!(
        !tmp.path().join(".git/brit").exists(),
        "refused puts create no brit state"
    );
    assert_eq!(
        git(tmp.path(), &["count-objects"]),
        objects,
        "no Git objects were written"
    );
    assert!(
        git(tmp.path(), &["for-each-ref", "refs/notes/brit/covenant/"]).is_empty(),
        "no covenant refs were written"
    );
}

#[test]
fn covenant_unknown_kind_fails_decode_and_is_listed_as_unverifiable() -> gix_testtools::TestResult {
    let tmp = repo();
    let row = put_clause(tmp.path(), "s1", "yes");
    let cid = row["cid"].as_str().expect("cid");
    let ref_name = format!("refs/notes/brit/covenant/s1/{cid}");
    let mut stored = stored_record(tmp.path(), &ref_name);
    body_mut(&mut stored["clause"])["kind"] = Value::String("grantsCarryV2".into());
    let reason = decode_covenant_record(&serde_json::to_vec(&stored)?).expect_err("unknown kinds must fail decoding");
    assert!(reason.contains("unknown variant `grantsCarryV2`"), "{reason}");
    write_ref_json(tmp.path(), &ref_name, &stored);

    for filter in [["--session", "s1"], ["--kind", "affirmsStewardOfRecord"]] {
        let out = brit(tmp.path(), &["covenant", "list", filter[0], filter[1], "--output-json"]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(stdout(&out).trim(), "[]", "unknown kinds are never returned");
        let err = stderr(&out);
        let lines = unverifiable_lines(&err);
        assert_eq!(lines.len(), 1, "{err}");
        assert!(
            lines[0].contains(&ref_name) && lines[0].contains("grantsCarryV2"),
            "{err}"
        );
    }
    Ok(())
}

#[test]
fn covenant_list_filters_grants_carry_across_sessions_and_within_one() -> gix_testtools::TestResult {
    let tmp = repo();
    let until = (chrono::Utc::now() + chrono::TimeDelta::hours(1)).to_rfc3339();
    let put = |session| -> serde_json::Result<Value> {
        let out = put_carry(tmp.path(), session, CARRY_PAYLOAD, &["--valid-until", &until]);
        assert!(out.status.success(), "{}", stderr(&out));
        serde_json::from_str(&stdout(&out))
    };
    let first = put("z/1")?;
    let second = put("a")?;
    put_clause(tmp.path(), "z/1", "yes");
    put_clause(tmp.path(), "a", "yes");

    let cid = first["cid"].as_str().expect("cid");
    let duplicate = stored_record(tmp.path(), &format!("refs/notes/brit/covenant/z%2F1/{cid}"));
    write_ref_json(tmp.path(), &format!("refs/notes/brit/covenant/z/1/{cid}"), &duplicate);

    let list = |filter: &[&str]| -> serde_json::Result<Vec<Value>> {
        let mut args = vec!["covenant", "list", "--kind", "grantsCarry", "--output-json"];
        args.extend_from_slice(filter);
        let out = brit(tmp.path(), &args);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(stderr(&out).is_empty(), "{}", stderr(&out));
        serde_json::from_str(&stdout(&out))
    };
    let mut expected = [first.clone(), second];
    expected.sort_by_cached_key(|row| (row["clause"]["validFrom"].to_string(), row["cid"].to_string()));
    assert_eq!(
        list(&[])?,
        expected,
        "list both sessions by (validFrom, CID), once per CID"
    );
    assert_eq!(list(&["--session", "z/1"])?, [first], "list only the requested session");

    let out = brit(tmp.path(), &["covenant", "list", "--kind", "grantsCarry"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let rows: Vec<_> = expected
        .iter()
        .map(|row| {
            let clause = &row["clause"];
            format!(
                "{} {} grantsCarry human:t",
                row["cid"].as_str().expect("cid"),
                clause["validFrom"].as_str().expect("validFrom")
            )
        })
        .collect();
    assert_eq!(
        stdout(&out),
        format!("{}\n", rows.join("\n")),
        "list uses the usual text rows"
    );
    Ok(())
}

#[test]
fn covenant_list_requires_session_or_kind() {
    let tmp = repo();
    let out = brit(tmp.path(), &["covenant", "list"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("Usage:"), "{}", stderr(&out));
}

#[test]
fn covenant_reads_drop_records_that_do_not_verify_or_bind() {
    let tmp = repo();
    let good = put_clause(tmp.path(), "s1", "yes");
    let other = put_clause(tmp.path(), "s2", "also yes");
    let good_cid = good["cid"].as_str().expect("cid").to_string();
    let other_cid = other["cid"].as_str().expect("cid").to_string();
    let stored = stored_record(tmp.path(), &format!("refs/notes/brit/covenant/s1/{good_cid}"));
    assert_eq!(
        stored["clause"]["epoch"], 2,
        "a new clause is written in the envelope format"
    );

    // A valid record filed under a CID that is not its clause's.
    let mut wrong_cid = stored.clone();
    wrong_cid["cid"] = Value::String(other_cid.clone());
    write_ref_json(
        tmp.path(),
        &format!("refs/notes/brit/covenant/s1/{other_cid}"),
        &wrong_cid,
    );
    // A clause whose words changed after signing, under its own CID.
    let mut tampered = stored;
    body_mut(&mut tampered["clause"])["quote"] = Value::String("no".into());
    let tampered_cid = BritCid::compute(b"tampered").to_string();
    tampered["cid"] = Value::String(tampered_cid.clone());
    write_ref_json(
        tmp.path(),
        &format!("refs/notes/brit/covenant/s1/{tampered_cid}"),
        &tampered,
    );

    let out = brit(tmp.path(), &["covenant", "list", "--session", "s1", "--output-json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let rows: Value = serde_json::from_str(&stdout(&out)).expect("list prints JSON");
    let rows = rows.as_array().expect("list prints an array");
    assert_eq!(rows.len(), 1, "only the verified clause: {rows:?}");
    assert_eq!(rows[0]["cid"], good_cid.as_str());
    assert_eq!(
        rows[0], good,
        "the row is the stored record, emitted from its typed form"
    );
    assert_eq!(unverifiable_lines(&stderr(&out)).len(), 2, "{}", stderr(&out));

    let show = brit(
        tmp.path(),
        &["covenant", "show", "--cid", &tampered_cid, "--output-json"],
    );
    assert!(!show.status.success(), "a tampered clause is not shown");
    assert!(stdout(&show).trim().is_empty());
    let show = brit(tmp.path(), &["covenant", "show", "--cid", &good_cid, "--output-json"]);
    assert!(show.status.success(), "{}", stderr(&show));
}

#[test]
fn covenant_list_drops_a_clause_filed_under_another_session() {
    let tmp = repo();
    let other = put_clause(tmp.path(), "s2", "mine");
    let cid = other["cid"].as_str().expect("cid").to_string();
    let stored = stored_record(tmp.path(), &format!("refs/notes/brit/covenant/s2/{cid}"));
    write_ref_json(tmp.path(), &format!("refs/notes/brit/covenant/s1/{cid}"), &stored);
    let out = brit(tmp.path(), &["covenant", "list", "--session", "s1", "--output-json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "[]");
    assert_eq!(unverifiable_lines(&stderr(&out)).len(), 1, "{}", stderr(&out));
}

#[test]
fn covenant_list_never_returns_a_clause_put_under_another_label() {
    let tmp = repo();
    let own = put_clause(tmp.path(), "victim", "mine");
    let others: Vec<(&str, Value)> = ["victim/x", "victim%2Fx", "victim/", "victim%"]
        .into_iter()
        .map(|label| (label, put_clause(tmp.path(), label, "not victim's")))
        .collect();
    let colon = put_clause(tmp.path(), "a:b", "colon");
    let percent = put_clause(tmp.path(), "a%3Ab", "percent");

    let list = |session: &str| {
        let out = brit(tmp.path(), &["covenant", "list", "--session", session, "--output-json"]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(unverifiable_lines(&stderr(&out)).is_empty(), "{}", stderr(&out));
        let rows: Value = serde_json::from_str(&stdout(&out)).expect("list prints JSON");
        rows.as_array().expect("list prints an array").clone()
    };
    assert_eq!(list("victim"), [own]);
    for (label, row) in others {
        assert_eq!(list(label), [row], "{label} lists only its own clause");
    }
    assert_eq!(list("a:b"), [colon]);
    assert_eq!(list("a%3Ab"), [percent]);
    assert_eq!(
        git(
            tmp.path(),
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/notes/brit/covenant/victim/"
            ]
        )
        .lines()
        .count(),
        1,
        "no other label's clause lies under victim's ref directory"
    );
}

// ─── reach is gone ───────────────────────────────────────────────────────────

#[test]
fn reach_is_a_usage_error() {
    let tmp = repo();
    for verb in ["compute", "get"] {
        let out = brit(tmp.path(), &["reach", verb, "--step", STEP]);
        assert_eq!(out.status.code(), Some(2), "reach {verb}: {}", stderr(&out));
        assert!(stdout(&out).is_empty());
    }
    let refs = git(tmp.path(), &["for-each-ref", "refs/notes/brit/reach/"]);
    assert!(refs.is_empty(), "nothing was stamped: {refs}");
}
