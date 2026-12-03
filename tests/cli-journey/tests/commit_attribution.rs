//! Checked-in passive EPR adapter through public commits and stock Git.
#![cfg(unix)]

use anyhow::{ensure, Result};
use cli_journey::support::{runner::brit_bin, test_repo::TestRepo};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

const HOOK: &str = include_str!("../../../.githooks/prepare-commit-msg");
const MEASURED: &str = r#"{"status":"measured","trailers":[["Co-Authored-By","Test Agent <agent@example.com>"],["Codex-Session","fixture-session"]]}"#;
const MESSAGE: &str = "Scoped change\n\nBody.\n\nCo-Authored-By: Existing Human <human@example.com>\n";
const DECORATED: &str = "Scoped change\n\nBody.\n\nCo-Authored-By: Existing Human <human@example.com>\nCo-Authored-By: Test Agent <agent@example.com>\nCodex-Session: fixture-session\n";
const OLD_EPR: &str = "#!/bin/sh
case \"$*\" in
  --version) echo 'epr 0.1.0';;
  'session commit-trailers --json') echo 'epr session: unknown session command commit-trailers' >&2; exit 2;;
  *) exit 12;;
esac
";
const LOOKUP_WARNING: &str =
    "Brit attribution UNMEASURED: EPR lookup failed or timed out (requires session commit-trailers --json)";

fn executable(path: &Path, text: &str) -> Result<()> {
    fs::write(path, text)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn command(root: &Path, native: bool) -> Command {
    let mut cmd = if native {
        let mut cmd = Command::new(brit_bin().expect("required Brit binary"));
        gix_testtools::configure_git_environment(&mut cmd, root);
        cmd.current_dir(root);
        cmd
    } else {
        gix_testtools::git_command(root)
    };
    cmd.env("GIT_CONFIG_GLOBAL", root.join("absent-global"))
        .env("GIT_AUTHOR_NAME", "Attribution Author")
        .env("GIT_AUTHOR_EMAIL", "author@example.com")
        .env("GIT_COMMITTER_NAME", "Attribution Committer")
        .env("GIT_COMMITTER_EMAIL", "committer@example.com")
        .env_remove("EPR_BIN");
    cmd
}

fn success(output: Output) -> Result<Vec<u8>> {
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(output.stdout)
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    success(command(root, false).args(args).output()?)
}

struct Fixture {
    _repo: TestRepo,
    root: PathBuf,
    hook: PathBuf,
    epr: PathBuf,
}

impl Fixture {
    fn new(linked: bool) -> Result<Self> {
        let repo = TestRepo::new("attribution with spaces")?;
        repo.commit_file("selected", "original\n")?;
        let root = if linked {
            git(repo.path(), &["worktree", "add", "-b", "linked", "linked space"])?;
            repo.path().join("linked space")
        } else {
            repo.path().to_path_buf()
        };
        let hooks = root.join("test hooks");
        fs::create_dir(&hooks)?;
        let hook = hooks.join("prepare-commit-msg");
        executable(&hook, HOOK)?;
        git(
            &root,
            &["config", "core.hooksPath", hooks.to_str().expect("UTF-8 fixture")],
        )?;
        let epr = root.join("fake epr");
        executable(
            &epr,
            &format!(
                "#!/bin/sh\n[ \"$*\" = 'session commit-trailers --json' ] || exit 12\nprintf '%s\\n' '{MEASURED}'\n"
            ),
        )?;
        Ok(Self {
            _repo: repo,
            root,
            hook,
            epr,
        })
    }

    fn commit(&self, native: bool, args: &[&str]) -> Result<Output> {
        Ok(command(&self.root, native)
            .env("EPR_BIN", &self.epr)
            .args(args)
            .output()?)
    }

    fn hook_command(&self, message: &Path) -> Command {
        let mut cmd = Command::new("bash");
        gix_testtools::configure_git_environment(&mut cmd, &self.root);
        cmd.current_dir(&self.root)
            .arg(&self.hook)
            .arg(message)
            .env("EPR_BIN", &self.epr);
        cmd
    }
}

#[test]
fn public_commits_preserve_scope_and_exact_attribution_in_main_and_linked_worktrees() -> Result<()> {
    for native in [true, false] {
        for linked in [false, true] {
            for shape in ["ordinary", "empty", "amend", "merge", "no-verify"] {
                let fixture = Fixture::new(linked)?;
                let root = &fixture.root;
                if shape == "merge" {
                    let branch = if linked { "linked" } else { "main" };
                    git(root, &["checkout", "-b", "side"])?;
                    fs::write(root.join("selected"), "side\n")?;
                    git(root, &["add", "selected"])?;
                    success(fixture.commit(false, &["commit", "-m", "side"])?)?;
                    git(root, &["checkout", branch])?;
                    fs::write(root.join("selected"), "main\n")?;
                    git(root, &["add", "selected"])?;
                    success(fixture.commit(false, &["commit", "-m", "main"])?)?;
                    let conflict = command(root, false).args(["merge", "--no-commit", "side"]).output()?;
                    assert!(!conflict.status.success(), "fixture must have a real merge conflict");
                }
                if shape != "empty" {
                    fs::write(root.join("selected"), "staged resolution\n")?;
                    git(root, &["add", "selected"])?;
                }
                fs::write(root.join("selected"), "unstaged neighbor\n")?;
                fs::write(root.join("private"), "untracked neighbor\n")?;
                let staged_tree = git(root, &["write-tree"])?;
                let mut args = vec!["commit", "-m", MESSAGE];
                if shape == "empty" {
                    args.push("--allow-empty");
                }
                if shape == "amend" {
                    args.push("--amend");
                }
                if shape == "no-verify" {
                    executable(&fixture.hook.with_file_name("pre-commit"), "#!/bin/sh\nexit 1\n")?;
                    args.push("--no-verify");
                }
                success(fixture.commit(native, &args)?)?;
                assert_eq!(
                    git(root, &["show", "-s", "--format=%B", "HEAD"])?,
                    format!("{DECORATED}\n").as_bytes(),
                    "native={native}, linked={linked}, shape={shape}"
                );
                assert_eq!(
                    git(root, &["rev-parse", "HEAD^{tree}"])?,
                    staged_tree,
                    "only staged bytes are committed"
                );
                assert_eq!(git(root, &["write-tree"])?, staged_tree, "staged scope is unchanged");
                assert_eq!(fs::read(root.join("selected"))?, b"unstaged neighbor\n");
                assert_eq!(fs::read(root.join("private"))?, b"untracked neighbor\n");
                if shape == "merge" {
                    let parents = git(root, &["show", "-s", "--format=%P"])?;
                    assert_eq!(String::from_utf8(parents)?.split_whitespace().count(), 2);
                }
                success(fixture.commit(
                    native,
                    &["commit", "--amend", "--no-edit", "--no-verify", "--allow-empty"],
                )?)?;
                assert_eq!(
                    git(root, &["show", "-s", "--format=%B", "HEAD"])?,
                    format!("{DECORATED}\n").as_bytes(),
                    "amending preserves contributors without duplicates"
                );
            }
        }
    }
    Ok(())
}

fn message(fixture: &Fixture) -> Result<PathBuf> {
    let path = fixture.root.join("message with spaces");
    fs::write(&path, MESSAGE)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
    Ok(path)
}

fn preserved(fixture: &Fixture, path: &Path, output: Output, warning: bool) -> Result<()> {
    assert!(
        output.status.success(),
        "attribution must never gate the commit: {output:?}"
    );
    assert_eq!(
        fs::read(path)?,
        MESSAGE.as_bytes(),
        "failure preserves every original byte"
    );
    assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o640);
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).contains("UNMEASURED"),
        warning,
        "{output:?}"
    );
    assert!(
        !fs::read_dir(&fixture.root)?.any(|entry| entry
            .expect("directory entry")
            .file_name()
            .to_string_lossy()
            .contains(".attribution.")),
        "owned temporary files are cleaned"
    );
    Ok(())
}

#[test]
fn absent_incompatible_and_malformed_responses_are_passive_and_atomic() -> Result<()> {
    let fixture = Fixture::new(false)?;
    let path = message(&fixture)?;
    for response in [
        "",
        "not-json",
        "{}",
        r#"{"status":"unmeasured","trailers":[]}"#,
        r#"{"status":"measured","trailers":[]}"#,
        r#"{"status":"measured","trailers":[["Valid","ok"],["Bad","injected\nTrailer: bad"]]}"#,
        r#"{"status":"measured","trailers":[["Key","nul\u0000value"]]}"#,
        r#"{"status":"measured","trailers":[["Key","tab\tvalue"]]}"#,
        r#"{"status":"measured","trailers":[["Key","cr\rvalue"]]}"#,
        r#"{"status":"measured","trailers":[["Key","del\u007fvalue"]]}"#,
        r#"{"status":"measured","trailers":[["Key","c1\u0085value"]]}"#,
        r#"{"status":"measured","trailers":[["Bad:Key","value"]]}"#,
        r#"{"status":"measured","trailers":[["Key",12]]}"#,
        r#"{"status":"measured","trailers":[["Key","value","extra"]]}"#,
        r#"{"status":"measured","trailers":[["Key","   "]]}"#,
        r#"{"status":"not-applicable"} {"status":"measured"}"#,
    ] {
        fs::write(fixture.root.join("response"), response)?;
        executable(&fixture.epr, "#!/bin/sh\ncat response\n")?;
        preserved(&fixture, &path, fixture.hook_command(&path).output()?, true)?;
    }
    executable(
        &fixture.epr,
        "#!/bin/sh\nprintf '%s\\n' '{\"status\":\"not-applicable\",\"trailers\":[]}'\n",
    )?;
    preserved(&fixture, &path, fixture.hook_command(&path).output()?, false)?;
    executable(&fixture.epr, "#!/bin/sh\necho 'unknown command' >&2\nexit 2\n")?;
    preserved(&fixture, &path, fixture.hook_command(&path).output()?, true)?;
    fs::remove_file(&fixture.epr)?;
    preserved(&fixture, &path, fixture.hook_command(&path).output()?, true)?;
    preserved(
        &fixture,
        &path,
        fixture.hook_command(&path).env("EPR_BIN", "").output()?,
        true,
    )?;
    Ok(())
}

// A narrow PATH makes dependency absence deterministic without touching the host.
fn tool_path(fixture: &Fixture, omit: &str, gtimeout: bool) -> Result<PathBuf> {
    let directory = fixture.root.join(format!("tools-{omit}-{gtimeout}"));
    fs::create_dir(&directory)?;
    for tool in ["bash", "jq", "git", "timeout", "mktemp", "cp", "mv", "rm", "readlink"] {
        if tool == omit {
            continue;
        }
        let mut cmd = Command::new("bash");
        gix_testtools::configure_git_environment(&mut cmd, &fixture.root);
        let lookup = if tool == "timeout" {
            "command -v timeout || command -v gtimeout"
        } else {
            "command -v \"$1\""
        };
        let located = success(cmd.args(["-c", lookup, "lookup", tool]).output()?)?;
        let source = String::from_utf8(located)?;
        if tool == "timeout" {
            // Ubuntu's coreutils requires argv[0] to match /proc/self/exe.
            // Delegate to the host's timer name, also supporting Homebrew gtimeout.
            executable(
                &directory.join(if gtimeout { "gtimeout" } else { "timeout" }),
                &format!("#!/bin/sh\nexec '{}' \"$@\"\n", source.trim().replace('\'', "'\\''")),
            )?;
        } else {
            symlink(source.trim(), directory.join(tool))?;
        }
    }
    symlink(&fixture.epr, directory.join("epr"))?;
    Ok(directory)
}

fn install_head(store: &Path, cid: &str, script: &str) -> Result<PathBuf> {
    let release = store.join(cid);
    fs::create_dir_all(&release)?;
    let head = release.join("epr");
    executable(&head, script)?;
    fs::write(store.join("current.json"), format!(r#"{{"cid":"{cid}"}}"#))?;
    Ok(head)
}

const NEW_EPR: &str = "#!/bin/sh
: > device-head-ran
exit 12
";

fn assert_unmeasured_commit(fixture: &Fixture, cmd: &mut Command, expected: &str) -> Result<()> {
    let output = cmd.args(["commit", "--allow-empty", "-m", MESSAGE]).output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.strip_suffix("\x1b[2K\r").unwrap_or(&stderr).to_owned();
    let stdout = success(output)?;
    assert_eq!(
        stderr,
        format!("{LOOKUP_WARNING}; {expected}\n"),
        "one warning on stderr"
    );
    assert!(
        !String::from_utf8_lossy(&stdout).contains("UNMEASURED"),
        "stdout contains no warning"
    );
    assert_eq!(
        git(&fixture.root, &["show", "-s", "--format=%B", "HEAD"])?,
        format!("{MESSAGE}\n").as_bytes(),
        "the commit keeps its original message without adding attribution trailers"
    );
    assert!(
        !fixture.root.join("device-head-ran").exists(),
        "head inspection never runs epr"
    );
    Ok(())
}

fn isolated_attribution_command(fixture: &Fixture, tools: &Path, native: bool) -> Command {
    let mut cmd = command(&fixture.root, native);
    cmd.env("PATH", tools)
        .env("HOME", fixture.root.join("home"))
        .env_remove("EPR_STORE")
        .env_remove("BIN_STORE");
    cmd
}

#[test]
fn path_epr_and_device_head_are_named_in_the_commit_warning() -> Result<()> {
    let fixture = Fixture::new(false)?;
    executable(&fixture.epr, OLD_EPR)?;
    let tools = tool_path(&fixture, "none", false)?;
    let store = fixture.root.join("bin-store");
    install_head(&store.join("epr"), "new-cid", NEW_EPR)?;
    let old = fixture.epr.canonicalize()?.display().to_string();
    assert_unmeasured_commit(
        &fixture,
        isolated_attribution_command(&fixture, &tools, true).env("BIN_STORE", &store),
        &format!("asked epr {old} (PATH, version epr 0.1.0); session epr {old} lacks commit-trailers; this device's head is new-cid"),
    )
}

#[test]
fn stale_epr_bin_names_the_override_and_uses_the_path_launchers_store() -> Result<()> {
    let fixture = Fixture::new(false)?;
    executable(&fixture.epr, OLD_EPR)?;
    let tools = tool_path(&fixture, "none", false)?;
    fs::remove_file(tools.join("epr"))?;
    let store = fixture.root.join("bin-store");
    let launcher = store.join("bin/bin-launch");
    fs::create_dir_all(launcher.parent().expect("launcher directory"))?;
    executable(&launcher, NEW_EPR)?;
    symlink(&launcher, tools.join("epr"))?;
    install_head(&store.join("epr"), "new-cid", NEW_EPR)?;
    let old = fixture.epr.canonicalize()?.display().to_string();
    assert_unmeasured_commit(
        &fixture,
        isolated_attribution_command(&fixture, &tools, false).env("EPR_BIN", "./fake epr"),
        &format!("asked epr {old} (EPR_BIN, version epr 0.1.0); session epr {old} lacks commit-trailers; this device's head is new-cid"),
    )
}

#[test]
fn missing_head_leaves_only_the_asked_epr_in_the_commit_warning() -> Result<()> {
    let fixture = Fixture::new(false)?;
    executable(&fixture.epr, OLD_EPR)?;
    let tools = tool_path(&fixture, "none", false)?;
    let old = fixture.epr.canonicalize()?.display().to_string();
    assert_unmeasured_commit(
        &fixture,
        &mut isolated_attribution_command(&fixture, &tools, true),
        &format!("asked epr {old} (PATH, version epr 0.1.0)"),
    )?;

    let store = fixture.root.join("bin-store/epr");
    fs::create_dir_all(&store)?;
    for pointer in ["broken JSON", r#"{"cid":"uninstalled-cid"}"#] {
        fs::write(store.join("current.json"), pointer)?;
        assert_unmeasured_commit(
            &fixture,
            isolated_attribution_command(&fixture, &tools, true).env("EPR_STORE", &store),
            &format!("asked epr {old} (PATH, version epr 0.1.0)"),
        )?;
    }
    Ok(())
}

#[test]
fn the_asked_epr_is_the_device_head_even_through_a_symlink() -> Result<()> {
    let fixture = Fixture::new(false)?;
    let tools = tool_path(&fixture, "none", false)?;
    let store = fixture.root.join("bin-store");
    let head = install_head(&store.join("epr"), "old-cid", OLD_EPR)?;
    fs::remove_file(&fixture.epr)?;
    symlink(&head, &fixture.epr)?;
    let shadow = fixture.root.join("shadow-store");
    install_head(&shadow.join("epr"), "new-cid", NEW_EPR)?;
    assert_unmeasured_commit(
        &fixture,
        isolated_attribution_command(&fixture, &tools, true)
            .env("EPR_BIN", &fixture.epr)
            .env("EPR_STORE", store.join("epr"))
            .env("BIN_STORE", &shadow),
        &format!("asked epr {} (EPR_BIN, CID old-cid)", head.canonicalize()?.display()),
    )
}

#[test]
fn path_launcher_names_its_pinned_executable_from_the_version_cid() -> Result<()> {
    let fixture = Fixture::new(false)?;
    let tools = tool_path(&fixture, "none", false)?;
    fs::remove_file(tools.join("epr"))?;
    let store = fixture.root.join("bin-store");
    let launcher = store.join("bin/bin-launch");
    fs::create_dir_all(launcher.parent().expect("launcher directory"))?;
    executable(
        &launcher,
        "#!/bin/sh
exec ./bin-store/epr/old-cid/epr \"$@\"
",
    )?;
    symlink(&launcher, tools.join("epr"))?;
    let old = install_head(
        &store.join("epr"),
        "old-cid",
        &OLD_EPR.replace("epr 0.1.0", r#"{"version":"0.1.0","cid":"old-bytes-cid"}"#),
    )?;
    fs::write(old.with_file_name("record.json"), r#"{"bins":{"epr":"old-bytes-cid"}}"#)?;
    install_head(&store.join("epr"), "new-cid", NEW_EPR)?;
    assert_unmeasured_commit(
        &fixture,
        &mut isolated_attribution_command(&fixture, &tools, true),
        &format!(
            "asked epr {} (PATH, CID old-cid); session epr old-cid lacks commit-trailers; this device's head is new-cid",
            old.canonicalize()?.display()
        ),
    )?;
    fs::write(store.join("epr/current.json"), r#"{"cid":"old-cid"}"#)?;
    assert_unmeasured_commit(
        &fixture,
        &mut isolated_attribution_command(&fixture, &tools, true),
        &format!("asked epr {} (PATH, CID old-cid)", old.canonicalize()?.display()),
    )
}

#[test]
fn device_head_can_be_found_via_the_home_launcher() -> Result<()> {
    let fixture = Fixture::new(false)?;
    executable(&fixture.epr, OLD_EPR)?;
    let tools = tool_path(&fixture, "none", false)?;
    let launcher = fixture.root.join("bin-store/bin/bin-launch");
    fs::create_dir_all(launcher.parent().expect("launcher directory"))?;
    executable(&launcher, NEW_EPR)?;
    let home_bin = fixture.root.join("home/.local/bin");
    fs::create_dir_all(&home_bin)?;
    symlink(&launcher, home_bin.join("epr"))?;
    install_head(&fixture.root.join("bin-store/epr"), "new-cid", NEW_EPR)?;
    let old = fixture.epr.canonicalize()?.display().to_string();
    assert_unmeasured_commit(
        &fixture,
        &mut isolated_attribution_command(&fixture, &tools, false),
        &format!("asked epr {old} (PATH, version epr 0.1.0); session epr {old} lacks commit-trailers; this device's head is new-cid"),
    )
}

#[test]
fn prerequisites_parser_failures_and_path_resolution_preserve_the_message() -> Result<()> {
    let fixture = Fixture::new(false)?;
    let path = message(&fixture)?;
    for missing in ["jq", "git", "timeout", "mktemp", "cp", "mv", "rm"] {
        let tools = tool_path(&fixture, missing, false)?;
        preserved(
            &fixture,
            &path,
            fixture.hook_command(&path).env("PATH", tools).output()?,
            true,
        )?;
    }
    let tools = tool_path(&fixture, "none", true)?;
    let output = fixture
        .hook_command(&path)
        .env("PATH", &tools)
        .env_remove("EPR_BIN")
        .output()?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        fs::read(&path)?,
        DECORATED.as_bytes(),
        "PATH EPR and gtimeout fallback work: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o640);
    success(fixture.hook_command(&path).env("PATH", &tools).output()?)?;
    assert_eq!(
        fs::read(&path)?,
        DECORATED.as_bytes(),
        "repeated invocation is idempotent"
    );
    fs::write(&path, MESSAGE)?;
    preserved(
        &fixture,
        &path,
        fixture
            .hook_command(&path)
            .env("PATH", &tools)
            .env("EPR_BIN", fixture.root.join("obsolete"))
            .output()?,
        true,
    )?;
    fs::remove_file(tools.join("git"))?;
    executable(
        &tools.join("git"),
        "#!/bin/sh\nprintf 'partial corruption\\n'\nexit 1\n",
    )?;
    preserved(
        &fixture,
        &path,
        fixture.hook_command(&path).env("PATH", &tools).output()?,
        true,
    )?;
    Ok(())
}

#[test]
fn timeout_status_ends_diagnostics_before_another_dependency_runs() -> Result<()> {
    let fixture = Fixture::new(false)?;
    let path = message(&fixture)?;
    let store = fixture.root.join("installed-epr");
    install_head(&store, "current-cid", NEW_EPR)?;
    let tools = tool_path(&fixture, "jq", false)?;
    executable(&tools.join("jq"), "#!/bin/sh\necho jq >> diagnostic-calls\nexit 1\n")?;
    for status in [124, 137] {
        executable(
            &fixture.epr,
            &format!("#!/bin/sh\n[ \"$1\" != --version ] || echo version >> diagnostic-calls\nexit {status}\n"),
        )?;
        let output = fixture
            .hook_command(&path)
            .env("PATH", &tools)
            .env("EPR_STORE", &store)
            .output()?;
        preserved(&fixture, &path, output, true)?;
        assert!(!fixture.root.join("diagnostic-calls").exists());
    }
    Ok(())
}

#[test]
fn lookup_and_processing_timeouts_are_bounded_and_passive() -> Result<()> {
    for step in ["epr", "jq", "git"] {
        let fixture = Fixture::new(false)?;
        let path = message(&fixture)?;
        let tools = tool_path(&fixture, "none", false)?;
        let store = fixture.root.join("installed-epr");
        install_head(&store, "new-cid", NEW_EPR)?;
        let stalled = if step == "epr" {
            fixture.epr.clone()
        } else {
            fs::remove_file(tools.join(step))?;
            tools.join(step)
        };
        executable(
            &stalled,
            "#!/bin/sh\necho called >> stalled-calls\ntrap '' TERM\nprintf 'partial output\\n'\nexec /bin/sleep 30\n",
        )?;
        let start = Instant::now();
        let output = fixture
            .hook_command(&path)
            .env("PATH", tools)
            .env("EPR_STORE", &store)
            .output()?;
        assert!(
            start.elapsed() >= Duration::from_secs(5),
            "real timeout must be reached"
        );
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "forced termination must bound the hook after {step} timed out"
        );
        assert_eq!(fs::read_to_string(fixture.root.join("stalled-calls"))?, "called\n");
        assert!(!fixture.root.join("device-head-ran").exists());
        preserved(&fixture, &path, output, true)?;
    }
    Ok(())
}
