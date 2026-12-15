//! Real CLI results survive optional recording, including parser and intentional bridge exits.
use std::process::Command;

#[test]
fn bounded_history_supports_long_short_and_numeric_spellings() {
    let repo = gix_testtools::tempfile::tempdir().expect("fixture");
    gix_testtools::git(repo.path(), "init").expect("init");
    for n in 0..3 {
        std::fs::write(repo.path().join("file"), n.to_string()).expect("write");
        gix_testtools::git(repo.path(), "add file").expect("add");
        gix_testtools::git(repo.path(), &format!("commit -m commit-{n}")).expect("commit");
    }
    for (args, expected) in [
        (&["log", "-2"][..], 2),
        (&["log", "-n", "2"][..], 2),
        (&["log", "--max-count", "2"][..], 2),
        (&["log", "--max-count=1"][..], 1),
        (&["-r", ".", "log", "-2"][..], 2),
        (&["log", "-5"][..], 3),
        (&["log", "-0"][..], 0),
        (&["log", "-n", "0"][..], 0),
        (&["log", "--max-count", "0"][..], 0),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
        gix_testtools::configure_git_environment(&mut command, repo.path());
        let out = command
            .current_dir(repo.path())
            .env_remove("EPR_FEEDBACK_ROOT")
            .args(args)
            .output()
            .expect("brit");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let titles: Vec<_> = stdout
            .lines()
            .map(|line| line.split_once(' ').expect("commit and title").1)
            .collect();
        assert_eq!(titles, ["commit-2", "commit-1", "commit-0"][..expected]);
    }
}

#[test]
fn history_keeps_numeric_paths_after_the_option_terminator() {
    let repo = gix_testtools::tempfile::tempdir().expect("fixture");
    gix_testtools::git(repo.path(), "init").expect("init");
    for n in 0..3 {
        std::fs::write(repo.path().join("file"), n.to_string()).expect("write");
        gix_testtools::git(repo.path(), "add file").expect("add");
        gix_testtools::git(repo.path(), &format!("commit -m commit-{n}")).expect("commit");
    }
    // `-2` before `--` is a count; after it, `-2` and `-5` are paths no commit touched.
    for (args, expected) in [
        (&["log", "-2", "file"][..], 2),
        (&["log", "--", "-2"][..], 0),
        (&["log", "-n", "2", "--", "-5"][..], 0),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
        gix_testtools::configure_git_environment(&mut command, repo.path());
        let out = command
            .current_dir(repo.path())
            .env_remove("EPR_FEEDBACK_ROOT")
            .args(args)
            .output()
            .expect("brit");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).lines().count(),
            expected,
            "{args:?}"
        );
    }
    for args in [&["log", "--max-count", "-1"][..], &["log", "-n", "many"][..]] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
        gix_testtools::configure_git_environment(&mut command, repo.path());
        let out = command
            .current_dir(repo.path())
            .env_remove("EPR_FEEDBACK_ROOT")
            .args(args)
            .output()
            .expect("brit");
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn capture_is_structured_correlated_and_subordinate_to_the_command() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = gix_testtools::tempfile::tempdir().expect("fixture");
    gix_testtools::git(fixture.path(), "init").expect("init");
    gix_testtools::git(fixture.path(), "commit --allow-empty -m fixture").expect("commit");
    let bin = fixture.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    let recorder = bin.join("epr");
    // The refusal is followed by 10,000 detail lines, more than a pipe holds. They are
    // written in 100 blocks: a recorder has two seconds, and 10,000 separate writes took
    // longer than that on a loaded four-core macOS runner while the command was correct.
    std::fs::write(
        &recorder,
        r#"#!/bin/sh
printf '%s\n' "$@" > "$FEEDBACK_TEST_ARGS"
printf '%s\n' 'epr: feedback policy refused' >&2
block='secondary recorder detail'
i=1
while [ "$i" -lt 100 ]; do
  block="$block
secondary recorder detail"
  i=$((i+1))
done
i=0
while [ "$i" -lt 100 ]; do
  printf '%s\n' "$block" >&2
  i=$((i+1))
done
exit 47
"#,
    )
    .expect("recorder");
    std::fs::set_permissions(&recorder, std::fs::Permissions::from_mode(0o700)).expect("executable");
    for (index, (args, operation, outcome, code)) in [
        (&["rev-parse", "HEAD"][..], "other", "passed", 0),
        (&["stash", "SECRET_ARGUMENT"][..], "bridge", "bridge-declared", 2),
        (&["log", "--unknown-x"][..], "log", "refused", 2),
        (&[][..], "other", "refused", 2),
        (&["log", "--unknown-secret-option"][..], "log", "refused", 2),
        (&["-r", ".", "log", "--unknown-secret-option"][..], "log", "refused", 2),
        (
            &["-r", "log", "status", "--unknown-secret-option"][..],
            "status",
            "refused",
            2,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let captured = fixture.path().join(format!("args-{index}"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
        gix_testtools::configure_git_environment(&mut command, fixture.path());
        let out = command
            .current_dir(fixture.path())
            .args(args)
            .env("PATH", &bin)
            .env("EPR_FEEDBACK_ROOT", fixture.path())
            .env("ELOHIM_SESSION_ID", index.to_string())
            .env("EPR_FEEDBACK_INVOCATION", "same-invocation")
            .env("XDG_CACHE_HOME", fixture.path().join("cache"))
            .env("XDG_STATE_HOME", fixture.path().join("state"))
            .env_remove("BRIT_QUIET")
            .env("FEEDBACK_TEST_ARGS", &captured)
            .output()
            .expect("brit");
        assert_eq!(out.status.code(), Some(code), "capture failure preserves exit");
        let captured = std::fs::read_to_string(&captured).expect("captured argv");
        assert!(captured.contains(&format!("--operation\n{operation}\n")), "{captured}");
        assert!(captured.contains(&format!("--outcome\n{outcome}\n")), "{captured}");
        assert!(captured.contains("same-invocation"));
        assert!(!captured.contains("SECRET_ARGUMENT"));
        assert!(!captured.contains("unknown-secret-option"));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(
                "feedback capture gap: refused; command result unchanged [fb epr/recorder-unavailable:refused]"
            ),
            "the gap has the typed recorder cause: {stderr}"
        );
        assert!(
            !stderr.contains("secondary recorder detail"),
            "only the first line is reported"
        );
    }
}

#[cfg(unix)]
#[test]
fn absent_or_stalled_recorder_cannot_change_command_results() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let fixture = gix_testtools::tempfile::tempdir().expect("fixture");
    gix_testtools::git(fixture.path(), "init").expect("init");
    gix_testtools::git(fixture.path(), "commit --allow-empty -m fixture").expect("commit");
    let bin = fixture.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    for stalled in [false, true] {
        if stalled {
            let recorder = bin.join("epr");
            std::fs::write(&recorder, "#!/bin/sh\nexec /bin/sleep 30\n").expect("stalled recorder");
            std::fs::set_permissions(&recorder, std::fs::Permissions::from_mode(0o700)).expect("executable");
        }
        for (args, code) in [(&["rev-parse", "HEAD"][..], 0), (&["log", "--invalid-private"][..], 2)] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
            gix_testtools::configure_git_environment(&mut command, fixture.path());
            let start = Instant::now();
            let out = command
                .current_dir(fixture.path())
                .args(args)
                .env("PATH", &bin)
                .env("EPR_FEEDBACK_ROOT", fixture.path())
                .env("CI", "true")
                .env_remove("EPR_FEEDBACK_SYNC")
                .env("ELOHIM_SESSION_ID", format!("{stalled}-{code}"))
                .env_remove("EPR_FEEDBACK_INVOCATION")
                .env("XDG_CACHE_HOME", fixture.path().join("cache"))
                .env("XDG_STATE_HOME", fixture.path().join("state"))
                .env_remove("BRIT_QUIET")
                .output()
                .expect("brit");
            assert_eq!(out.status.code(), Some(code));
            let cause = if stalled { "timeout" } else { "not-found" };
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains(&format!(
                    "feedback capture gap: {cause}; command result unchanged [fb epr/recorder-unavailable:{cause}]"
                )),
                "the recorder failure names its cause: {stderr}"
            );
            assert!(start.elapsed() < Duration::from_secs(8), "bounded recorder wait");
        }
    }
}

#[cfg(unix)]
mod markers {
    use std::{
        collections::BTreeMap,
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        process::{Command, Output},
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use gix_testtools::{tempfile, TestResult};
    use serde_json::Value;

    struct Fixture {
        root: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> TestResult<Self> {
            let root = tempfile::tempdir()?;
            fs::create_dir(root.path().join("bin"))?;
            gix_testtools::git(root.path(), "init")?;
            gix_testtools::git(root.path(), "commit --allow-empty -m fixture")?;
            Ok(Self { root })
        }

        fn recorder(&self, body: &str) -> TestResult {
            let path = self.root.path().join("bin/epr");
            fs::write(
                &path,
                format!("#!/bin/sh\nprintf '%s\\n' called >> \"$FEEDBACK_TEST_CALLS\"\n{body}"),
            )?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            Ok(())
        }

        fn command(&self, session: &str) -> Command {
            let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
            self.configure_command(&mut command, session);
            // Legacy timeout/backoff contracts use the bounded CI recorder.
            // Detached-recorder tests select local_command explicitly.
            command.env("CI", "true");
            command
        }

        fn configure_command(&self, command: &mut Command, session: &str) {
            let root = self.root.path();
            gix_testtools::configure_git_environment(command, root);
            command
                .current_dir(root)
                .env("PATH", root.join("bin"))
                .env("XDG_CACHE_HOME", root.join("cache"))
                .env("XDG_STATE_HOME", root.join("state"))
                .env("FEEDBACK_TEST_CALLS", root.join("calls"))
                .env("EPR_FEEDBACK_ROOT", root)
                .env("ELOHIM_SESSION_ID", session)
                .env_remove("EPR_FEEDBACK_INVOCATION")
                .env_remove("EPR_BIN_RECORD")
                .env_remove("BRIT_QUIET")
                .env_remove("EPR_FEEDBACK_SYNC");
        }

        fn run(&self, session: &str, args: &[&str], code: i32) -> TestResult<Output> {
            let out = self.command(session).args(args).output()?;
            assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
            Ok(out)
        }

        fn calls(&self) -> TestResult<usize> {
            Ok(fs::read_to_string(self.root.path().join("calls"))?.lines().count())
        }
    }

    const BACKGROUND: &str = "brit: feedback recorder still running; continuing in background";

    #[cfg(target_os = "linux")]
    const UNVERIFIED: &str = "brit: feedback recorder marker could not be verified; removed it";

    impl Fixture {
        fn local_command(&self, session: &str) -> Command {
            let mut command = self.command(session);
            command
                .env_remove("CI")
                .env_remove("GITHUB_ACTIONS")
                .env_remove("EPR_FEEDBACK_SYNC");
            command
        }

        fn marker_dir(&self) -> PathBuf {
            self.root.path().join("cache/brit/feedback-markers")
        }

        fn detached_markers(&self) -> TestResult<Vec<PathBuf>> {
            if !self.marker_dir().is_dir() {
                return Ok(Vec::new());
            }
            let mut markers = Vec::new();
            for entry in fs::read_dir(self.marker_dir())? {
                let path = entry?.path();
                if path
                    .file_name()
                    .is_some_and(|name| name.as_encoded_bytes().starts_with(b"inflight-"))
                    && path.extension().is_some_and(|ext| ext == "json")
                {
                    markers.push(path);
                }
            }
            Ok(markers)
        }

        fn deferred_dir(&self) -> PathBuf {
            self.root.path().join("state/brit/feedback-deferred")
        }

        #[cfg(target_os = "linux")]
        fn launcher_recorder(&self, body: &str) -> TestResult<PathBuf> {
            let launcher = self.root.path().join("bin/epr");
            fs::write(&launcher, "#!/bin/sh\nexec /bin/sh ./real-recorder \"$@\"\n")?;
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
            fs::write(
                self.root.path().join("real-recorder"),
                format!("printf '%s\\n' called >> \"$FEEDBACK_TEST_CALLS\"\n{body}"),
            )?;
            Ok(launcher.canonicalize()?)
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ignored_sigchld_preserves_the_command_status() -> TestResult {
        for (launcher, delay) in [(false, 0), (false, 12), (true, 0), (true, 12)] {
            let fixture = Fixture::new()?;
            fixture.recorder(&format!("exec /bin/sleep {delay}\n"))?;
            let brit = Path::new(env!("CARGO_BIN_EXE_brit"));
            let via_link = fixture.root.path().join("brit-launcher");
            if launcher {
                std::os::unix::fs::symlink(brit, &via_link)?;
                let bin = fixture.root.path().join("bin");
                fs::rename(bin.join("epr"), bin.join("recorder"))?;
                fs::write(bin.join("launcher"), "#!/bin/sh\nexec ./bin/recorder \"$@\"\n")?;
                fs::set_permissions(bin.join("launcher"), fs::Permissions::from_mode(0o700))?;
                std::os::unix::fs::symlink("launcher", bin.join("epr"))?;
            }
            let mut shell = Command::new("/bin/sh");
            fixture.configure_command(&mut shell, "ignore");
            shell.env_remove("CI").env_remove("GITHUB_ACTIONS").args([
                "-c",
                "trap '' CHLD; exec \"$@\"",
                "sh",
                if launcher { &via_link } else { brit }.to_str().expect("fixture path"),
                "log",
                "--unknown-secret-option",
            ]);
            let out = shell.output()?;
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{stderr}");
            assert!(!stderr.contains("panicked"), "{stderr}");
            if delay == 0 {
                assert!(!stderr.contains("feedback capture gap"), "{stderr}");
                assert!(
                    fixture.detached_markers()?.is_empty(),
                    "an auto-reaped child has no marker"
                );
                if fixture.marker_dir().exists() {
                    assert!(
                        !fixture.marker_dir().read_dir()?.any(|entry| {
                            entry.is_ok_and(|entry| entry.path().extension().is_some_and(|ext| ext == "stderr"))
                        }),
                        "an auto-reaped child has no stderr file"
                    );
                }
            } else {
                assert!(stderr.contains(BACKGROUND), "{stderr}");
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn wait_until(timeout: Duration, description: &str, mut observed: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while !observed() {
            assert!(Instant::now() < deadline, "waiting for {description}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn delayed_launcher_exec_defers_then_reclaims_without_signalling() -> TestResult {
        let fixture = Fixture::new()?;
        let root = fixture.root.path();
        let executable = root.join("slow-recorder");
        // A private copy gives the post-exec interpreter a distinct executable inode,
        // including on Linux systems where /bin/sh is already a symlink to bash.
        fs::copy("/bin/sh", &executable)?;
        fixture.recorder(
            r#"if [ -f first-launch ]; then exit 0; fi
: > first-launch
/bin/sleep 3
exec ./slow-recorder -c '
trap "echo TERM > signalled; exit 0" TERM
echo ready > exec-done
i=0
while [ ! -f finish ] && [ "$i" -lt 85 ]; do /bin/sleep 1; i=$((i+1)); done
echo done > stopped
'
"#,
        )?;
        let args = ["status", "--no-write"];
        let first = fixture.local_command("initial").args(args).output()?;
        assert!(first.status.success(), "{first:?}");
        let markers = fixture.detached_markers()?;
        let [marker] = markers.as_slice() else {
            panic!("missing launcher marker: {first:?}")
        };
        let row: Value = serde_json::from_slice(&fs::read(marker)?)?;
        let pid = row["pid"].as_u64().expect("pid");
        let proc_exe = PathBuf::from(format!("/proc/{pid}/exe"));
        wait_until(Duration::from_secs(7), "real delayed exec", || {
            root.join("exec-done").exists()
        });
        assert_eq!(proc_exe.canonicalize()?, executable.canonicalize()?);
        assert_ne!(row["exe"], serde_json::to_value(executable.canonicalize()?)?);
        let run = |session| fixture.local_command(session).args(args).output();
        assert!(run("recent")?.status.success());
        assert!(marker.exists());
        assert_eq!(fixture.calls()?, 1);
        assert_eq!(fs::read_dir(fixture.deferred_dir())?.count(), 1);

        // Exercise the actual cutoff against the original, unedited marker.
        let spawned = chrono::DateTime::parse_from_rfc3339(row["spawned_at"].as_str().expect("spawned_at"))?;
        let cutoff =
            SystemTime::from(spawned) + Duration::from_millis(2 * row["ceiling_ms"].as_u64().expect("ceiling") + 250);
        if let Ok(remaining) = cutoff.duration_since(SystemTime::now()) {
            std::thread::sleep(remaining);
        }
        let later = run("after-cutoff")?;
        assert!(later.status.success(), "{later:?}");
        assert!(String::from_utf8_lossy(&later.stderr).contains(UNVERIFIED), "{later:?}");
        assert!(!marker.exists());
        assert_eq!(fixture.calls()?, 2);
        assert_eq!(proc_exe.canonicalize()?, executable.canonicalize()?);
        fs::write(root.join("finish"), b"")?;
        wait_until(Duration::from_secs(3), "unsignalled recorder exit", || {
            root.join("stopped").exists()
        });
        assert!(!root.join("signalled").exists());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn waiting_brit_queues_and_killed_holder_releases_uninherited_startup_lock() -> TestResult {
        use std::process::Stdio;
        for kill_holder in [false, true] {
            let fixture = Fixture::new()?;
            fixture.recorder(
                r#"if [ -f recorder-pid ]; then exit 0; fi
echo "$$" > recorder-pid
exec /bin/sleep 12
"#,
            )?;
            let spawn = |name| {
                fixture
                    .local_command(name)
                    .args(["status", "--no-write"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
            };
            let mut first = spawn("first")?;
            let root = fixture.root.path();
            wait_until(Duration::from_secs(4), "startup lock holder to launch recorder", || {
                fs::read_to_string(root.join("recorder-pid")).is_ok_and(|s| s.trim().parse::<u32>().is_ok())
            });
            let recorder: u32 = fs::read_to_string(root.join("recorder-pid"))?.trim().parse()?;
            let locks = root.join("cache/brit/feedback-inflight-locks");
            let lock = fs::read_dir(&locks)?.next().expect("root lock")?.path();
            let probe = fs::File::open(&lock)?;
            assert!(matches!(probe.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
            assert!(
                !fs::read_dir(format!("/proc/{recorder}/fd"))?
                    .filter_map(Result::ok)
                    .any(|e| fs::read_link(e.path()).ok().as_ref() == Some(&lock)),
                "recorder inherited startup lock"
            );
            let mut waiter = spawn("waiter")?;
            let waiter_pid = waiter.id().to_string();
            wait_until(Duration::from_secs(2), "second Brit queued in kernel flock", || {
                fs::read_to_string("/proc/locks").is_ok_and(|rows| {
                    rows.lines()
                        .any(|row| row.contains("-> FLOCK") && row.split_whitespace().any(|field| field == waiter_pid))
                })
            });
            if kill_holder {
                first.kill()?;
                assert!(!first.wait()?.success());
                assert!(waiter.wait()?.success());
                assert_eq!(fixture.calls()?, 2, "new capture after crash before marker publication");
            } else {
                assert!(first.wait()?.success());
                assert!(waiter.wait()?.success());
                assert_eq!(fixture.detached_markers()?.len(), 1);
                assert_eq!(fixture.calls()?, 1, "waiter rechecked the published marker");
                assert_eq!(fs::read_dir(fixture.deferred_dir())?.count(), 1);
            }
            let _exe = fs::read_link(format!("/proc/{recorder}/exe"))?;
            probe.try_lock()?;
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn launcher_burst_defers_nineteen_captures() -> TestResult {
        use std::process::Stdio;

        let fixture = Fixture::new()?;
        let launcher = fixture.launcher_recorder(
            r#"if [ -f recorder-started ]; then exit 0; fi
: > recorder-started
remaining=45
while [ -f recorder-started ] && [ "$remaining" -gt 0 ]; do
    /bin/sleep 1
    remaining=$((remaining - 1))
done
"#,
        )?;
        let args = ["status", "--no-write"];
        let first = fixture.local_command("first").args(args).output()?;
        assert!(first.status.success(), "{first:?}");
        assert!(String::from_utf8_lossy(&first.stderr).contains(BACKGROUND), "{first:?}");
        let markers = fixture.detached_markers()?;
        let [marker] = markers.as_slice() else {
            panic!("expected a marker before releasing the burst: {first:?}")
        };
        // Emulate an exe recorded before exec, or a fallback when /proc was unreadable.
        let mut marker_row: Value = serde_json::from_slice(&fs::read(marker)?)?;
        marker_row["exe"] = serde_json::to_value(launcher)?;
        fs::write(marker, serde_json::to_vec(&marker_row)?)?;

        let mut pending = Vec::new();
        for index in 0..19 {
            let child = fixture
                .local_command(&format!("burst-{index}"))
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            pending.push(child);
        }
        for child in pending {
            let out = child.wait_with_output()?;
            assert!(out.status.success(), "{out:?}");
            assert!(!String::from_utf8_lossy(&out.stderr).contains("feedback capture gap"));
        }
        assert_eq!(fixture.calls()?, 1, "only the original recorder ran during the burst");
        let mut rows = fs::read_dir(fixture.deferred_dir())?.collect::<Result<Vec<_>, _>>()?;
        assert_eq!(rows.len(), 19, "one deferred record per remaining capture");
        let entry = rows.pop().expect("a deferred capture");
        assert_eq!(entry.file_name().as_encoded_bytes().len(), 37);
        let row: Value = serde_json::from_slice(&fs::read(entry.path())?)?;
        assert_eq!(row.as_object().expect("deferred object").len(), 10);
        assert_eq!(row["v"], 1);
        assert_eq!(row["producer"], "brit");
        assert_eq!(row["operation"], "status");
        assert_eq!(row["outcome"], "passed");
        assert_eq!(row["claim"], "brit/command:status");
        assert_eq!(row["root"].as_str(), fixture.root.path().canonicalize()?.to_str());
        assert!(row["elapsed_ms"].is_u64());
        assert!(row["at"].as_str().is_some_and(|value| value.ends_with('Z')));
        assert!(row["emitter"].is_string());
        assert!(row["invocation"].is_string());
        let repeat = fixture.local_command("burst-0").args(args).output()?;
        assert!(repeat.status.success(), "{repeat:?}");
        assert_eq!(
            fs::read_dir(fixture.deferred_dir())?.count(),
            19,
            "deferred capture deduplicates"
        );
        assert_eq!(fixture.calls()?, 1, "only the original recorder ran");

        marker_row["spawned_at"] = "2000-01-01T00:00:00Z".into();
        fs::write(marker, serde_json::to_vec(&marker_row)?)?;
        let out = fixture.local_command("overdue-mismatch").args(args).output()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert!(stderr.contains(UNVERIFIED), "{stderr}");
        assert!(
            !marker.exists(),
            "clear the marker with the wrong executable once overdue"
        );
        assert_eq!(
            fixture.calls()?,
            2,
            "capture can spawn after the mismatched marker expires"
        );
        let pid = marker_row["pid"].as_u64().expect("marker PID");
        assert!(
            Path::new(&format!("/proc/{pid}/exe")).canonicalize().is_ok(),
            "the original recorder survives the executable mismatch"
        );
        Ok(())
    }

    #[test]
    fn recorder_outlives_brit() -> TestResult {
        let fixture = Fixture::new()?;
        fs::create_dir(fixture.root.path().join("store"))?;
        fixture.recorder(
            r#"remaining=200
while [ -d store ] && [ ! -f store/resume ] && [ "$remaining" -gt 0 ]; do
    /bin/sleep 0.1
    remaining=$((remaining - 1))
done
printf 'recorder finished\n' >&2
printf '%s\n' "$EPR_FEEDBACK_CEILING_MS" > store/complete
"#,
        )?;
        let cwd = fixture.root.path().join("store");
        let out = fixture
            .local_command("outlive")
            .current_dir(cwd)
            .args(["-r", ".", "log", "--unknown-secret-option"])
            .output()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{stderr}");
        assert!(!fixture.root.path().join("store/complete").exists());
        fs::write(fixture.root.path().join("store/resume"), b"")?;
        assert!(stderr.contains(BACKGROUND), "{stderr}");
        assert!(!stderr.contains("feedback capture gap"), "{stderr}");
        let complete = fixture.root.path().join("store/complete");
        let deadline = Instant::now() + Duration::from_secs(10);
        while fs::read_to_string(&complete).ok().as_deref() != Some("30000\n") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            fs::read_to_string(complete)?,
            "30000\n",
            "the recorder survived with its stderr open and ceiling set"
        );
        Ok(())
    }

    #[test]
    fn sync_waits_for_the_qualification_pair() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder(
            r#"/bin/sleep 3
printf '%s\n' "$EPR_FEEDBACK_CLAIM" "$@" > "$FEEDBACK_TEST_ARGS"
"#,
        )?;
        let captured = fixture.root.path().join("recorder-input");
        let run = |session: &str, args: &[&str], code| -> TestResult {
            let out = fixture
                .local_command(session)
                .env("EPR_FEEDBACK_SYNC", "1")
                .env("FEEDBACK_TEST_ARGS", &captured)
                .args(args)
                .output()?;
            assert_eq!(out.status.code(), Some(code), "{out:?}");
            assert!(out.stderr.is_empty() || code == 2, "{out:?}");
            assert!(fixture.detached_markers()?.is_empty());
            assert!(!fixture.deferred_dir().exists());
            Ok(())
        };
        let status = ["status", "--no-write"];
        run("first", &status, 0)?;
        assert_eq!(fixture.calls()?, 1);
        let input = fs::read_to_string(&captured)?;
        assert!(input.starts_with("brit/command:status\n"));
        assert!(input.contains("--operation\nstatus\n--outcome\npassed\n"));
        run("first", &["log", "--unknown-secret-option"], 2)?;
        assert_eq!(fixture.calls()?, 2);
        let input = fs::read_to_string(&captured)?;
        assert!(input.contains("--operation\nlog\n--outcome\nrefused\n"));
        assert!(!input.contains("unknown-secret-option"));
        run("first", &status, 0)?;
        assert_eq!(fixture.calls()?, 2);
        run("second", &status, 0)?;
        assert_eq!(fixture.calls()?, 3);
        Ok(())
    }

    #[test]
    fn sync_kills_and_records_a_gap_at_thirty_seconds_in_ci() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder("exec /bin/sleep 40\n")?;
        let start = Instant::now();
        let out = fixture
            .local_command("sync-timeout")
            .env("CI", "true")
            .env("EPR_FEEDBACK_SYNC", "1")
            .args(["status", "--no-write"])
            .output()?;
        let elapsed = start.elapsed();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert!(
            elapsed >= Duration::from_secs(30) && elapsed < Duration::from_secs(35),
            "{elapsed:?}: {stderr}"
        );
        assert!(stderr.contains("feedback capture gap: timeout"), "{stderr}");
        assert!(timeout_marker(&fixture)?.is_file());
        assert!(fixture.detached_markers()?.is_empty());
        assert!(!fixture.deferred_dir().exists());
        Ok(())
    }

    #[test]
    fn ci_timeout_kills_the_recorder_and_backs_off() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder(
            r#"printf '%s\n' "$EPR_FEEDBACK_CEILING_MS" > "$FEEDBACK_TEST_CALLS.ceiling"
exec /bin/sleep 5
"#,
        )?;
        let start = Instant::now();
        let out = fixture
            .local_command("ci")
            .env("CI", "true")
            .args(["status", "--no-write"])
            .output()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert!(start.elapsed() >= Duration::from_secs(2));
        assert!(stderr.contains("feedback capture gap: timeout"), "{stderr}");
        assert!(timeout_marker(&fixture)?.is_file());
        assert!(fixture.detached_markers()?.is_empty());
        assert!(!fixture.deferred_dir().exists());
        assert_eq!(
            fs::read_to_string(fixture.root.path().join("calls.ceiling"))?,
            "30000\n"
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stale_marker_cannot_signal_a_mismatched_process() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder("exit 0\n")?;
        let root = fixture.root.path().canonicalize()?;
        let mut hasher = gix::hash::hasher(gix::hash::Kind::Sha256);
        let root_bytes = root.as_os_str().as_encoded_bytes();
        hasher.update(&(root_bytes.len() as u64).to_le_bytes());
        hasher.update(root_bytes);
        let hash = hasher.try_finalize()?.to_string();
        fs::create_dir_all(fixture.marker_dir())?;
        let marker = fixture.marker_dir().join(format!("inflight-{}.json", &hash[..32]));
        // Use this test process's pid. A TERM sent despite the mismatch fails the test binary.
        fs::write(
            &marker,
            serde_json::to_vec(&serde_json::json!({
                "v": 1, "pid": std::process::id(), "start": u64::MAX, "exe": std::env::current_exe()?.canonicalize()?,
                "spawned_at": "2000-01-01T00:00:00Z", "ceiling_ms": 30000
            }))?,
        )?;
        let out = fixture.local_command("stale").args(["status", "--no-write"]).output()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert!(stderr.contains(UNVERIFIED), "{stderr}");
        assert!(!marker.exists(), "remove the marker with the wrong start time");
        assert_eq!(fixture.calls()?, 1, "the stale marker did not suppress capture");
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn overdue_launcher_signals_only_the_recorder() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.launcher_recorder(
            r#"trap 'printf "TERM\n" > terminated; exit 0' TERM
/bin/sh -c '
trap "printf TERM > other-terminated; exit 0" TERM
count=0
while [ "$count" -lt 80 ]; do
    if [ -f check-peer ]; then
        printf "alive\n" > peer-survived
        exit 0
    fi
    /bin/sleep 0.1
    count=$((count + 1))
done
' &
count=0
while [ "$count" -lt 100 ]; do /bin/sleep 0.1; count=$((count + 1)); done
"#,
        )?;
        let args = ["status", "--no-write"];
        let first = fixture.local_command("first").args(args).output()?;
        assert!(first.status.success(), "{first:?}");
        let markers = fixture.detached_markers()?;
        let [marker] = markers.as_slice() else {
            panic!("expected a detached marker: {first:?}")
        };
        let mut row: Value = serde_json::from_slice(&fs::read(marker)?)?;
        row["spawned_at"] = "2000-01-01T00:00:00Z".into();
        fs::write(marker, serde_json::to_vec(&row)?)?;
        let out = fixture.local_command("overdue").args(args).output()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert!(
            stderr.contains("brit: feedback recorder exceeded its ceiling; sent it SIGTERM"),
            "{stderr}"
        );
        let terminated = fixture.root.path().join("terminated");
        let deadline = Instant::now() + Duration::from_secs(2);
        while fs::read_to_string(&terminated).ok().as_deref() != Some("TERM\n") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(terminated)?, "TERM\n");
        fs::write(fixture.root.path().join("check-peer"), b"")?;
        let peer = fixture.root.path().join("peer-survived");
        let deadline = Instant::now() + Duration::from_secs(2);
        while fs::read_to_string(&peer).ok().as_deref() != Some("alive\n") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            fs::read_to_string(peer)?,
            "alive\n",
            "the recorder's process-group peer survived"
        );
        assert!(!fixture.root.path().join("other-terminated").exists());
        assert_eq!(fixture.calls()?, 1);
        assert_eq!(fs::read_dir(fixture.deferred_dir())?.count(), 1);
        Ok(())
    }

    #[test]
    fn marker_holds_no_capture_content() -> TestResult {
        let fixture = Fixture::new()?;
        let root = fixture.root.path().join("private-root-sentinel");
        fs::create_dir(&root)?;
        fixture.recorder("exec /bin/sleep 5\n")?;
        let out = fixture
            .local_command("sentinels")
            .env("EPR_FEEDBACK_ROOT", &root)
            .env("EPR_FEEDBACK_INVOCATION", "private-invocation-sentinel")
            .env("EPR_BIN_RECORD", "private-emitter-sentinel")
            .args(["status", "--no-write"])
            .output()?;
        assert!(out.status.success(), "{out:?}");
        let markers = fixture.detached_markers()?;
        let [marker] = markers.as_slice() else {
            panic!("expected one marker: {out:?}")
        };
        let bytes = fs::read_to_string(marker)?;
        for sentinel in [
            "brit/command:status",
            "status",
            "passed",
            "private-root-sentinel",
            "private-invocation-sentinel",
            "private-emitter-sentinel",
        ] {
            assert!(!bytes.contains(sentinel), "marker leaked {sentinel}: {bytes}");
        }
        let row: Value = serde_json::from_str(&bytes)?;
        assert_eq!(row.as_object().expect("marker object").len(), 6);
        assert_eq!(row["v"], 1);
        assert!(row["pid"].is_u64());
        assert!(row["start"].is_u64());
        #[cfg(target_os = "linux")]
        let expected_exe = {
            // Coreutils multicall installations may exec a different file from /bin/sleep.
            // Compare with the kernel-observed executable of the actual fixture recorder.
            let pid = row["pid"].as_u64().expect("marker PID");
            fs::canonicalize(format!("/proc/{pid}/exe"))?
        };
        #[cfg(not(target_os = "linux"))]
        let expected_exe = fixture.root.path().join("bin/epr").canonicalize()?;
        assert_eq!(row["exe"].as_str(), expected_exe.to_str());
        assert!(row["spawned_at"].as_str().is_some_and(|value| value.ends_with('Z')));
        assert_eq!(row["ceiling_ms"], 30000);
        Ok(())
    }

    /// Epr's `feedback qualify` depends on this pair, so changing it is a cross-repo break.
    /// With one commit or an unborn HEAD, `status --no-write` exits 0 and leaves the repository
    /// untouched while recording claim `brit/command:status`, operation `status`, and outcome `passed`.
    /// `log --unknown-secret-option` exits 2 and records `log` and `refused` without the option text.
    /// A successful capture is recorded once per claim, outcome, and session for the same emitter.
    #[test]
    fn qualification_pair_contract() -> TestResult {
        fn snapshot(root: &Path) -> TestResult<BTreeMap<PathBuf, (SystemTime, u64)>> {
            let mut paths = BTreeMap::new();
            let mut pending = vec![root.to_owned()];
            while let Some(path) = pending.pop() {
                let metadata = fs::symlink_metadata(&path)?;
                if metadata.is_dir() {
                    for entry in fs::read_dir(&path)? {
                        pending.push(entry?.path());
                    }
                }
                paths.insert(path, (metadata.modified()?, metadata.len()));
            }
            Ok(paths)
        }

        for (state, has_commit) in [("one commit", true), ("unborn HEAD", false)] {
            let fixture = Fixture {
                root: tempfile::tempdir()?,
            };
            fs::create_dir(fixture.root.path().join("bin"))?;
            // Recorder logs, cache, and state live outside the repository snapshot.
            let repo = fixture.root.path().join("repo");
            fs::create_dir(&repo)?;
            gix_testtools::git(&repo, "init")?;
            if has_commit {
                let tracked = repo.join("tracked");
                fs::write(&tracked, "tracked\n")?;
                gix_testtools::git(&repo, "add tracked")?;
                gix_testtools::git(&repo, "commit -m fixture")?;
                // Give an index refresh a stat change to write back.
                fs::File::open(tracked)?.set_modified(UNIX_EPOCH + Duration::from_secs(1))?;
            }

            fixture.recorder(
                r#"printf '%s\n' "$EPR_FEEDBACK_CLAIM" "$@" > "$FEEDBACK_TEST_ARGS"
exit 0
"#,
            )?;
            let captured = fixture.root.path().join("recorder-input");
            let run = |session: &str, args: &[&str], code: i32| -> TestResult {
                let out = fixture
                    .command(session)
                    .current_dir(&repo)
                    .env("EPR_FEEDBACK_ROOT", &repo)
                    .env("FEEDBACK_TEST_ARGS", &captured)
                    .args(args)
                    .output()?;
                assert_eq!(out.status.code(), Some(code), "{state}: {args:?}: {out:?}");
                Ok(())
            };

            let status = ["status", "--no-write"];
            let before = snapshot(&repo)?;
            run("first", &status, 0)?;
            assert_eq!(fixture.calls()?, 1, "{state}: status is captured once");
            let capture = fs::read_to_string(&captured)?;
            assert_eq!(
                capture.lines().next(),
                Some("brit/command:status"),
                "{state}: {capture}"
            );
            assert!(capture.contains("--operation\nstatus\n"), "{state}: {capture}");
            assert!(capture.contains("--outcome\npassed\n"), "{state}: {capture}");
            assert_eq!(
                snapshot(&repo)?,
                before,
                "{state}: status leaves the repository untouched"
            );

            run("first", &["log", "--unknown-secret-option"], 2)?;
            assert_eq!(
                fixture.calls()?,
                2,
                "{state}: log refusal is captured in the same session"
            );
            let capture = fs::read_to_string(&captured)?;
            assert!(capture.contains("--operation\nlog\n"), "{state}: {capture}");
            assert!(capture.contains("--outcome\nrefused\n"), "{state}: {capture}");
            assert!(!capture.contains("unknown-secret-option"), "{state}: {capture}");

            run("first", &status, 0)?;
            assert_eq!(fixture.calls()?, 2, "{state}: the same session skips repeat capture");
            run("second", &status, 0)?;
            assert_eq!(fixture.calls()?, 3, "{state}: a fresh session captures status again");
        }
        Ok(())
    }

    #[test]
    fn help_and_version_displays_skip_feedback() -> TestResult {
        let fixture = Fixture::new()?;
        let argv = fixture.root.path().join("recorder-argv");
        let command = |args: &[&str]| -> TestResult {
            let out = fixture
                .command("display")
                .env("FEEDBACK_TEST_ARGS", &argv)
                .args(args)
                .output()?;
            assert!(out.status.success(), "{args:?}: {out:?}");
            for path in ["recorder-argv", "calls", "state", "cache"] {
                assert!(
                    !fixture.root.path().join(path).exists(),
                    "{args:?} created {path} during a display"
                );
            }
            Ok(())
        };
        fixture.recorder(
            r#"printf '%s\n' "$@" > "$FEEDBACK_TEST_ARGS"
exit 0
"#,
        )?;
        for args in [
            &["-V"][..],
            &["--version"][..],
            &["--version", "--json"][..],
            &["--json", "--version"][..],
            &["-V", "--json"][..],
            &["-h"][..],
            &["--help"][..],
            &["help"][..],
            &["log", "--help"][..],
            &["log", "-h"][..],
            &["build", "--help"][..],
            &["rev-parse", "HEAD", "--help"][..],
        ] {
            command(args)?;
        }
        fixture.recorder("exec /bin/sleep 30\n")?;
        let start = Instant::now();
        command(&["--version"])?;
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "version must finish well before the recorder timeout: {:?}",
            start.elapsed()
        );
        Ok(())
    }

    #[test]
    fn relative_home_does_not_create_local_capture_files() -> TestResult {
        let fixture = Fixture::new()?;
        let cwd = fixture.root.path().join("cwd");
        fs::create_dir(&cwd)?;
        let out = fixture
            .command("first")
            .current_dir(&cwd)
            .env("HOME", "relative-home")
            .env("EPR_BIN_RECORD", "feedback-test")
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CACHE_HOME")
            .args(["rev-parse", "HEAD"])
            .output()?;
        assert!(out.status.success(), "capture preserves the command result: {out:?}");
        assert!(
            fs::read_dir(cwd)?.next().is_none(),
            "missing recorder must not create spool or cache files under the working directory"
        );
        assert!(out.stderr.is_empty(), "no notice is emitted without a cache directory");
        Ok(())
    }

    #[test]
    fn full_feedback_spool_reports_once_and_retries_after_backoff() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder(
            "if [ -f allow-capture ]; then exit 0; fi
exec /bin/sleep 30
",
        )?;
        let spool = fixture.root.path().join("state/brit/feedback-spool");
        fs::create_dir_all(&spool)?;
        for index in 0..256 {
            fs::write(spool.join(format!("{index}.json")), b"{}")?;
        }

        let first = fixture.run("first", &["rev-parse", "HEAD"], 0)?;
        assert_eq!(
            String::from_utf8(first.stderr)?,
            full_spool_notice("timeout"),
            "the initial full-spool notice carries the actual gap cause"
        );
        assert_eq!(fixture.calls()?, 1, "the first capture times out");
        let repeat = fixture.run("first", &["status", "--no-write"], 0)?;
        assert!(
            repeat.stderr.is_empty(),
            "the suppressed recorder stays quiet: {repeat:?}"
        );
        assert_eq!(fixture.calls()?, 1, "other claims share the timeout backoff");
        assert_eq!(fs::read_dir(&spool)?.count(), 256, "no new gap enters the full spool");

        backdate_timeout(&timeout_marker(&fixture)?, 35)?;
        fs::write(fixture.root.path().join("allow-capture"), b"")?;
        let recovered = fixture.run("first", &["rev-parse", "HEAD"], 0)?;
        assert!(recovered.stderr.is_empty(), "recovery at capacity is quiet");
        assert_eq!(fixture.calls()?, 2, "the same recorder can retry at capacity");
        Ok(())
    }

    fn timeout_marker(fixture: &Fixture) -> TestResult<PathBuf> {
        let mut markers = fs::read_dir(fixture.root.path().join("cache/brit/feedback-markers"))?
            .filter_map(|entry| match entry {
                Ok(entry) if !entry.file_name().as_encoded_bytes().starts_with(b"timeout-") => None,
                result => Some(result.map(|entry| entry.path())),
            })
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(markers.len(), 1, "one timeout marker for this recorder and root");
        Ok(markers.remove(0))
    }

    fn backdate_timeout(marker: &Path, seconds: u64) -> TestResult {
        fs::File::open(marker)?.set_modified(SystemTime::now() - Duration::from_secs(seconds))?;
        Ok(())
    }

    #[test]
    fn quiet_full_feedback_spool_notices_wait_for_a_visible_observe() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder("exit 47\n")?;
        let spool = fixture.root.path().join("state/brit/feedback-spool");
        fs::create_dir_all(&spool)?;
        for index in 0..256 {
            fs::write(spool.join(format!("{index}.json")), b"{}")?;
        }
        let quiet = fixture
            .command("first")
            .env("BRIT_QUIET", "1")
            .args(["rev-parse", "HEAD"])
            .output()?;
        assert!(quiet.status.success(), "capture preserves the command result");
        assert!(quiet.stderr.is_empty(), "quiet mode suppresses the full-spool notice");

        let visible = fixture.run("first", &["rev-parse", "HEAD"], 0)?;
        assert_eq!(
            String::from_utf8(visible.stderr)?,
            full_spool_notice("refused"),
            "a visible observation reports the cause saved by the quiet observation"
        );
        assert_eq!(fixture.calls()?, 1, "the full-spool marker suppresses a repeat spawn");
        let other_claim = fixture.run("first", &["status", "--no-write"], 0)?;
        assert!(other_claim.stderr.is_empty(), "another claim shares the session notice");
        assert_eq!(fixture.calls()?, 2, "a refusal only suppresses the original claim");
        Ok(())
    }

    fn full_spool_notice(cause: &str) -> String {
        format!(
            "brit: feedback spool full (256 entries); recorder gaps are not kept until epr drains it; command result unchanged [fb epr/recorder-unavailable:{cause}]\n"
        )
    }

    #[test]
    fn a_refusing_recorder_marks_only_the_refused_claim() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder("exit 47\n")?;
        let spool = fixture.root.path().join("state/brit/feedback-spool");

        fixture.run("first", &["rev-parse", "HEAD"], 0)?;
        assert_eq!(fixture.calls()?, 1);
        assert_eq!(fs::read_dir(&spool)?.count(), 1, "the refusal is kept for epr");
        fixture.run("first", &["rev-parse", "HEAD"], 0)?;
        assert_eq!(fixture.calls()?, 1, "the refused claim is not retried in the session");
        let other = fixture.run("first", &["status", "--no-write"], 0)?;
        assert_eq!(fixture.calls()?, 2, "a refusal does not silence other claims");
        assert!(
            other.stderr.is_empty(),
            "the gap line is still shown at most once per session: {other:?}"
        );
        assert_eq!(
            fs::read_dir(&spool)?.count(),
            2,
            "each refused claim keeps its own record"
        );
        Ok(())
    }

    #[test]
    fn missing_commands_are_distinct_but_repeats_are_quiet() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder("exit 0\n")?;
        for command in ["bundle", "format-patch", "bundle", "format-patch"] {
            fixture.run("one", &[command, "--help"], 2)?;
        }
        assert_eq!(fixture.calls()?, 2);
        Ok(())
    }

    #[test]
    fn successful_capture_is_once_per_claim_outcome_and_session() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder("exit 0\n")?;
        for (session, args, code, calls) in [
            ("first", &["log", "--invalid-private"][..], 2, 1),
            ("first", &["log", "--invalid-private"][..], 2, 1),
            ("first", &["log"][..], 0, 2),
            ("first", &["log"][..], 0, 2),
            ("first", &["status", "--no-write"][..], 0, 3),
            ("second", &["log"][..], 0, 4),
        ] {
            fixture.run(session, args, code)?;
            assert_eq!(fixture.calls()?, calls, "{session}: {args:?}");
        }
        for (emitter, calls) in [("new-emitter", 5), ("new-emitter", 5), ("replacement-emitter", 6)] {
            let out = fixture
                .command("first")
                .env("EPR_BIN_RECORD", emitter)
                .args(["log"])
                .output()?;
            assert!(out.status.success(), "{out:?}");
            assert_eq!(fixture.calls()?, calls, "success markers also include the emitter");
        }
        Ok(())
    }

    #[test]
    fn capture_sends_claim_and_emitter_in_environment_without_changing_argv() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder(
            r#"printf '%s\n' "$EPR_FEEDBACK_CLAIM" "$EPR_FEEDBACK_EMITTER" "$@" > "$FEEDBACK_TEST_ARGS"
"#,
        )?;
        let recorded_emitter = "bafkreiaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let captured = fixture.root.path().join("recorder-input");
        for (index, (args, code, claim, operation, outcome)) in [
            (
                &["status", "--no-write"][..],
                0,
                "brit/command:status",
                "status",
                "passed",
            ),
            (
                &["stash", "PRIVATE_ARG"][..],
                2,
                "brit/capability-absent:stash",
                "bridge",
                "bridge-declared",
            ),
            (
                &["bundle", "--help"][..],
                2,
                "brit/capability-absent:bundle",
                "other",
                "refused",
            ),
            (
                &["format-patch", "--help"][..],
                2,
                "brit/capability-absent:format-patch",
                "other",
                "refused",
            ),
            (
                &["PRIVATE_SENTINEL"][..],
                2,
                "brit/capability-absent:unknown",
                "other",
                "refused",
            ),
            (
                &["not-a-brit-command"][..],
                2,
                "brit/capability-absent:unknown",
                "other",
                "refused",
            ),
            (&["tag", "-d", "missing"][..], 1, "brit/command:tag", "tag", "failed"),
            (
                &["tag", "delete", "missing"][..],
                1,
                "brit/command:tag",
                "tag",
                "failed",
            ),
            (
                &["-c", "commit.gpgSign=true", "commit", "-m", "example"][..],
                1,
                "brit/capability-absent:commit.signing",
                "commit",
                "failed",
            ),
            (
                &["push", "--force-if-includes"][..],
                1,
                "brit/capability-absent:push.force-if-includes",
                "push",
                "failed",
            ),
            (
                &["push", "--force", "origin", "refs/notes/test:refs/notes/test"][..],
                1,
                "brit/refused:push.force",
                "push",
                "failed",
            ),
            (
                &["push", "--delete", "origin", "refs/notes/test:refs/notes/test"][..],
                1,
                "brit/refused:push.deletion",
                "push",
                "failed",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let session = index.to_string();
            let invocation = format!("declared-{index}");
            let output = fixture
                .command(&session)
                .env("EPR_FEEDBACK_INVOCATION", &invocation)
                .env("EPR_BIN_RECORD", recorded_emitter)
                .env("FEEDBACK_TEST_ARGS", &captured)
                .args(args)
                .output()?;
            assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
            let capture = fs::read_to_string(&captured)?;
            let lines = capture.lines().collect::<Vec<_>>();
            assert_eq!(lines.len(), 16, "{args:?}: {capture:?}");
            assert!(lines[13].parse::<u128>().is_ok(), "elapsed time stays a number");
            assert_eq!(
                lines,
                [
                    claim,
                    recorded_emitter,
                    "feedback",
                    "capture",
                    "--producer",
                    "brit",
                    "--operation",
                    operation,
                    "--outcome",
                    outcome,
                    "--invocation",
                    &invocation,
                    "--elapsed-ms",
                    lines[13],
                    "--root",
                    fixture.root.path().to_str().expect("fixture root"),
                ],
                "{args:?}: recorder environment and complete argv"
            );
        }

        let output = fixture
            .command("unrecorded")
            .env("FEEDBACK_TEST_ARGS", &captured)
            .args(["--version"])
            .output()?;
        assert!(output.status.success());
        let version = String::from_utf8(output.stdout)?;
        let source = version
            .lines()
            .find_map(|line| line.strip_prefix("source HEAD: "))
            .expect("source SHA");
        let output = fixture
            .command("unrecorded")
            .env("FEEDBACK_TEST_ARGS", &captured)
            .args(["rev-parse", "HEAD"])
            .output()?;
        assert!(output.status.success(), "{output:?}");
        let identity = if source == "unavailable" {
            let digest = gix::hash::bytes_of_file(
                Path::new(env!("CARGO_BIN_EXE_brit")),
                fs::metadata(env!("CARGO_BIN_EXE_brit"))?.len(),
                gix::hash::Kind::Sha256,
                &mut gix::progress::Discard,
                &std::sync::atomic::AtomicBool::new(false),
            )?
            .to_string();
            format!("exe.{}", &digest[..12])
        } else {
            source[..12].to_owned()
        };
        let fallback = format!("unrecorded:{}+{identity}", env!("CARGO_PKG_VERSION"));
        let capture = fs::read_to_string(&captured)?;
        assert_eq!(
            capture.lines().nth(1),
            Some(fallback.as_str()),
            "an unrecorded checkout builds its emitter from version and SHA"
        );
        Ok(())
    }

    #[test]
    fn timed_out_recorder_backs_off_and_success_resets_the_delay() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder(
            "if [ -f allow-capture ]; then exit 0; fi
exec /bin/sleep 30
",
        )?;
        let command = ["rev-parse", "HEAD"];
        let other_claim = ["status", "--no-write"];
        let first = fixture.run("first", &command, 0)?;
        let notice = String::from_utf8(first.stderr)?;
        assert_eq!(
            notice.matches("[fb epr/recorder-unavailable:timeout]").count(),
            1,
            "one notice on the first timeout"
        );
        assert_eq!(fixture.calls()?, 1, "one timed out spawn");
        let spool = fixture.root.path().join("state/brit/feedback-spool");
        let mut entries = fs::read_dir(&spool)?;
        let gap = entries.next().expect("one timeout gap")?.path();
        assert!(entries.next().is_none(), "one pending gap");
        let gap_bytes = fs::read(&gap)?;
        let marker = timeout_marker(&fixture)?;

        let start = Instant::now();
        let repeat = fixture.run("first", &other_claim, 0)?;
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "a skipped recorder returns promptly"
        );
        assert!(repeat.stderr.is_empty(), "the timeout notice was already shown");
        assert_eq!(fixture.calls()?, 1, "another claim shares the backoff");

        backdate_timeout(&marker, 35)?;
        let retry = fixture.run("first", &command, 0)?;
        assert_eq!(fixture.calls()?, 2, "the first backoff expired after 30 seconds");
        assert!(retry.stderr.is_empty(), "a repeated timeout stays quiet");
        backdate_timeout(&marker, 35)?;
        fixture.run("first", &other_claim, 0)?;
        assert_eq!(fixture.calls()?, 2, "35 seconds is inside the doubled backoff");

        backdate_timeout(&marker, 65)?;
        let allow_capture = fixture.root.path().join("allow-capture");
        fs::write(&allow_capture, b"")?;
        fixture.run("first", &command, 0)?;
        assert_eq!(fixture.calls()?, 3, "the recorder can recover after 60 seconds");
        assert!(!marker.exists(), "success clears the retry state");
        assert_eq!(
            fs::read(&gap)?,
            gap_bytes,
            "the immutable gap is still available to epr"
        );

        fs::remove_file(&allow_capture)?;
        let later = fixture.run("first", &other_claim, 0)?;
        assert_eq!(fixture.calls()?, 4, "the pending gap cannot suppress a different claim");
        assert!(later.stderr.is_empty(), "success does not reset the notice");
        backdate_timeout(&marker, 35)?;
        fs::write(&allow_capture, b"")?;
        fixture.run("first", &other_claim, 0)?;
        assert_eq!(fixture.calls()?, 5, "the next timeout starts at 30 seconds again");
        assert!(!marker.exists(), "success clears the new retry state");
        assert_eq!(
            fs::read_dir(&spool)?.count(),
            1,
            "retries coalesce until epr drains the gap"
        );
        Ok(())
    }

    #[test]
    fn recorder_timeouts_and_notices_are_scoped_by_feedback_root() -> TestResult {
        let fixture = Fixture::new()?;
        let other_root = fixture.root.path().join("other");
        fs::create_dir(&other_root)?;
        fixture.recorder(
            "for arg do root=$arg; done
if [ -f \"$root/allow-capture\" ]; then exit 0; fi
exec /bin/sleep 30
",
        )?;
        let command = ["rev-parse", "HEAD"];
        let first = fixture.run("first", &command, 0)?;
        assert!(String::from_utf8(first.stderr)?.contains("[fb epr/recorder-unavailable:timeout]"));
        let alias = fixture
            .command("first")
            .env("EPR_FEEDBACK_ROOT", ".")
            .args(command)
            .output()?;
        assert!(
            alias.status.success() && alias.stderr.is_empty(),
            "an alias shares the root backoff"
        );
        assert_eq!(fixture.calls()?, 1, "a relative path names the same feedback root");

        let other = |args: &[&str]| {
            fixture
                .command("first")
                .env("EPR_FEEDBACK_ROOT", &other_root)
                .args(args)
                .output()
        };
        let allow_capture = other_root.join("allow-capture");
        fs::write(&allow_capture, b"")?;
        let captured = other(&command)?;
        assert!(
            captured.status.success() && captured.stderr.is_empty(),
            "root B can capture"
        );
        assert_eq!(fixture.calls()?, 2, "root A's backoff does not block capture in root B");

        fs::remove_file(&allow_capture)?;
        let timed_out = other(&["status", "--no-write"])?;
        assert!(timed_out.status.success(), "a timeout leaves the command result intact");
        assert!(
            String::from_utf8(timed_out.stderr)?.contains("[fb epr/recorder-unavailable:timeout]"),
            "another root can spawn and report its own timeout"
        );
        assert_eq!(fixture.calls()?, 3, "root B can also record its own timeout");
        let spool = fixture.root.path().join("state/brit/feedback-spool");
        assert_eq!(fs::read_dir(&spool)?.count(), 2, "each root has its own gap file");
        Ok(())
    }

    #[test]
    fn legacy_timeout_gap_stays_drainable_and_does_not_hide_spawn_failures() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder("exit 0\n")?;
        let recorder = fixture.root.path().join("bin/epr");
        let interpreter = fixture.root.path().join("interpreter");
        let body = fs::read_to_string(&recorder)?;
        let (_, body) = body.split_once('\n').expect("recorder has a shebang");
        fs::write(&recorder, format!("#!{}\n{body}", interpreter.display()))?;

        let command = ["rev-parse", "HEAD"];
        fixture.run("first", &command, 0)?;
        let spool = fixture.root.path().join("state/brit/feedback-spool");
        let legacy_path = fs::read_dir(&spool)?.next().expect("one session-wide failure")?.path();
        let mut legacy: Value = serde_json::from_slice(&fs::read(&legacy_path)?)?;
        assert_eq!(legacy["cause"], "spawn-failed", "the executable has no interpreter");
        legacy["cause"] = "timeout".into();
        legacy["claim"] = "epr/recorder-unavailable:timeout".into();
        let legacy_bytes = serde_json::to_vec(&legacy)?;
        fs::write(&legacy_path, &legacy_bytes)?;

        fixture.run("first", &command, 0)?;
        assert_eq!(
            fs::read(&legacy_path)?,
            legacy_bytes,
            "the old gap stays available to EPR"
        );
        assert_eq!(
            fs::read_dir(&spool)?.count(),
            2,
            "the new spawn failure has its own record"
        );
        fs::remove_file(&legacy_path)?;

        std::os::unix::fs::symlink("/bin/sh", &interpreter)?;
        fixture.run("first", &command, 0)?;
        assert!(
            !fixture.root.path().join("calls").exists(),
            "the spawn failure still suppresses capture"
        );
        let failure = fs::read_dir(&spool)?.next().expect("one remaining gap")?.path();
        fs::remove_file(failure)?;
        fixture.run("first", &command, 0)?;
        assert_eq!(
            fixture.calls()?,
            1,
            "the same recorder retries after its spawn failure is drained"
        );
        Ok(())
    }

    #[test]
    fn timeout_spool_v1_keeps_its_wire_format_across_sessions_and_recorder_identities() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.recorder("exec /bin/sleep 30\n")?;
        fixture.run("first", &["rev-parse", "HEAD"], 0)?;
        assert_eq!(fixture.calls()?, 1, "one timed out spawn");
        let spool = fixture.root.path().join("state/brit/feedback-spool");
        assert_eq!(fs::read_dir(&spool)?.count(), 1, "the same identity has one record");

        fixture.run("second", &["rev-parse", "HEAD"], 0)?;
        assert_eq!(fixture.calls()?, 2, "a different session retries the same recorder");
        assert_eq!(fs::read_dir(&spool)?.count(), 2, "each session records its own timeout");

        let diagnostic = "é€".repeat(150);
        fixture.recorder(&format!("printf '%s\\n' '{diagnostic}' more >&2\nexit 47\n"))?;
        let recorder = fixture.root.path().join("bin/epr").canonicalize()?;
        let metadata = fs::metadata(&recorder)?;
        let changed = fixture.run("first", &["rev-parse", "HEAD"], 0)?;
        assert!(
            String::from_utf8(changed.stderr)?.contains("[fb epr/recorder-unavailable:refused]"),
            "a distinct cause gets its own session notice"
        );
        fixture.run("first", &["rev-parse", "HEAD"], 0)?;
        assert_eq!(fixture.calls()?, 3, "the changed identity retries once");

        let files = fs::read_dir(&spool)?.collect::<Result<Vec<_>, _>>()?;
        assert_eq!(files.len(), 3, "the changed identity adds one record");
        let mut refused = 0;
        for file in files {
            let name = file.file_name();
            let name = name.to_str().expect("ASCII spool filename");
            let digest = name.strip_suffix(".json").expect("JSON suffix");
            assert_eq!(digest.len(), 32, "name carries 16 bytes of SHA-256");
            assert!(digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
            let bytes = fs::read(file.path())?;
            assert!(bytes.len() <= 1024, "the spool record fits its wire limit");
            let row: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(
                row.as_object()
                    .expect("spool object")
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                ["at", "cause", "claim", "emitter", "recorder", "session", "stderr", "v"],
                "exact wire keys"
            );
            let recorder_row = row["recorder"].as_object().expect("recorder object");
            assert_eq!(
                recorder_row.keys().map(String::as_str).collect::<Vec<_>>(),
                ["mtime", "path", "size"]
            );
            assert_eq!(row["v"], 1);
            assert_eq!(
                row["claim"],
                format!("epr/recorder-unavailable:{}", row["cause"].as_str().expect("cause"))
            );
            assert_eq!(row["session"].as_str().expect("hashed session").len(), 64);
            let at = row["at"].as_str().expect("UTC timestamp");
            assert!(
                at.ends_with('Z') && at.len() == 20,
                "{at:?} is RFC 3339 UTC at seconds precision"
            );
            assert_eq!(recorder_row["path"], recorder.to_str().expect("fixture path"));
            if row["cause"] == "refused" {
                refused += 1;
                assert_eq!(recorder_row["size"], metadata.len());
                assert_eq!(
                    recorder_row["mtime"],
                    metadata.modified()?.duration_since(UNIX_EPOCH)?.as_secs()
                );
                let stored = row["stderr"].as_str().expect("the first diagnostic line");
                assert_eq!(stored, &diagnostic[..diagnostic.floor_char_boundary(256)]);
            } else {
                assert_eq!(row["cause"], "timeout");
                assert!(row["stderr"].is_null(), "the sleeping recorder wrote nothing");
            }
        }
        assert_eq!(refused, 1, "only the replacement refused");
        Ok(())
    }
}

#[test]
fn bridge_parser_and_typed_refusals_put_one_claim_on_stderr() -> gix_testtools::TestResult {
    let repo = gix_testtools::tempfile::tempdir()?;
    gix_testtools::git(repo.path(), "init")?;
    for (args, code, claim, text) in [
        (
            &["stash", "list"][..],
            2,
            "brit/capability-absent:stash",
            "run: git stash list",
        ),
        (
            &["submodules", "sync"][..],
            2,
            "brit/capability-absent:submodule.sync",
            "run: git submodule sync",
        ),
        (
            &["not-a-brit-command"][..],
            2,
            "brit/capability-absent:unknown",
            "unrecognized subcommand",
        ),
        (
            &["-c", "commit.gpgSign=true", "commit", "-m", "example"][..],
            1,
            "brit/capability-absent:commit.signing",
            "run: git commit -S",
        ),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
        gix_testtools::configure_git_environment(&mut command, repo.path());
        let output = command
            .current_dir(repo.path())
            .env_remove("EPR_FEEDBACK_ROOT")
            .args(args)
            .output()?;
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?} reports the refusal on stderr");
        let stderr = String::from_utf8(output.stderr)?;
        let suffix = format!(" [fb {claim}]");
        assert_eq!(stderr.matches(" [fb ").count(), 1, "{stderr}");
        assert!(
            stderr
                .lines()
                .any(|line| line.contains(text) && line.ends_with(&suffix)),
            "{stderr}"
        );
    }
    Ok(())
}

#[test]
fn feedback_claims_lists_the_same_ids_in_plain_and_json_output() -> gix_testtools::TestResult {
    let fixture = gix_testtools::tempfile::tempdir()?;
    let run = |args: &[&str]| -> gix_testtools::TestResult<Vec<u8>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
        gix_testtools::configure_git_environment(&mut command, fixture.path());
        let out = command
            .current_dir(fixture.path())
            .env("EPR_FEEDBACK_ROOT", fixture.path())
            .env("PATH", fixture.path())
            .env("XDG_CACHE_HOME", fixture.path().join("cache"))
            .env("XDG_STATE_HOME", fixture.path().join("state"))
            .args(args)
            .output()?;
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{args:?} only writes the requested output");
        Ok(out.stdout)
    };
    let plain = String::from_utf8(run(&["feedback", "claims"])?)?;
    let json = run(&["feedback", "claims", "--json"])?;
    assert_eq!(
        json,
        run(&["feedback", "claims", "--json"])?,
        "the export is byte-stable"
    );
    let manifest: serde_json::Value = serde_json::from_slice(&json)?;
    assert_eq!(manifest["cures"], serde_json::json!([]), "this release ships no cures");
    let rows = manifest["claims"]
        .as_array()
        .expect("the manifest contains a claims array");
    assert_eq!(
        rows.first().expect("status declaration"),
        &serde_json::json!({
            "id": "brit/command:status",
            "asserts": "Brit handled a command recorded as status.",
            "contradictedBy": "The invocation was not handled as this command.",
            "validityHorizon": "P14D",
            "supersedes": [],
            "clears": [],
            "polarity": "positive",
            "severity": "info",
            "weight": 0,
            "ceiling": "device",
            "retireWhen": null
        }),
        "the row uses the release wire schema"
    );
    let ids = rows
        .iter()
        .map(|row| row["id"].as_str().expect("claim ID"))
        .collect::<Vec<_>>();
    assert_eq!(
        plain.lines().collect::<Vec<_>>(),
        ids,
        "both outputs enumerate the same table"
    );
    assert!(
        ids.contains(&"brit/command:status"),
        "the command denominator is listed"
    );
    let raw = String::from_utf8(json)?;
    assert!(
        raw.starts_with(r#"{"claims":[{"id":"brit/command:status","asserts":"#),
        "field order starts at id, then asserts"
    );
    Ok(())
}
