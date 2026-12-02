//! Evidence binds a trusted integration check to the dependency file it reports loading.
use super::{checkout, directory, pair, persist, Pair, State};
use anyhow::{ensure, Context, Result};
use brit_epr::BritCid;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Check {
    version: u8,
    focus_commit: String,
    peer_commit: String,
    check_path: PathBuf,
    check_blob: String,
    arguments_cid: String,
    dependency_path: PathBuf,
    dependency_blob: String,
    clean: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeInput {
    loaded_path: PathBuf,
    loaded_blob: String,
}

impl Check {
    fn current(&self, focus: usize, states: &[State; 2]) -> bool {
        self.clean
            && states.iter().all(|s| !s.dirty)
            && self.focus_commit == states[focus].commit
            && self.peer_commit == states[1 - focus].commit
            && matches_input(&states[focus].root, &self.check_path, &self.check_blob, true)
            && matches_input(
                &states[1 - focus].root,
                &self.dependency_path,
                &self.dependency_blob,
                false,
            )
    }

    pub(super) fn cid(&self) -> Result<String> {
        Ok(BritCid::compute_bytes(&serde_json::to_vec(self)?).to_string())
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct LocalCheck {
    focus: usize,
    pub(super) receipt: Check,
}

impl LocalCheck {
    pub(super) fn current(&self, states: &[State; 2]) -> bool {
        self.focus < states.len() && self.receipt.current(self.focus, states)
    }
}

pub(super) fn last_check(file: &Path) -> Result<Option<LocalCheck>> {
    match fs::File::open(file.with_extension("check")) {
        Ok(check) => Ok(serde_json::from_reader(check)?),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

// Status can omit a skip-worktree or assume-unchanged entry. Reopen the recorded paths:
// a receipt is historical as long as either input cannot be reproduced from this checkout.
fn matches_input(root: &Path, relative: &Path, blob: &str, executable: bool) -> bool {
    tracked_file(root, &root.join(relative), executable)
        .is_ok_and(|(path, actual, committed)| path == relative && actual == blob && committed)
}

fn tracked_file(root: &Path, path: &Path, executable: bool) -> Result<(PathBuf, String, bool)> {
    let absolute = path.canonicalize()?;
    let relative = absolute
        .strip_prefix(root)
        .context("reported file is outside the selected checkout")?;
    let metadata = fs::metadata(&absolute)?;
    ensure!(metadata.is_file(), "input must be a regular worktree file");
    if cfg!(unix) && executable {
        ensure!(gix::fs::is_executable(&metadata), "check must be executable");
    }
    let repo = gix::open(root)?;
    let tree = repo.head_tree()?;
    let entry = tree
        .lookup_entry_by_path(relative)?
        .context("input must be tracked in HEAD")?;
    ensure!(entry.mode().is_blob(), "input must be a regular tracked file");
    let actual = gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, &fs::read(&absolute)?)?;
    let mode_matches = !cfg!(unix) || !executable || entry.mode().is_executable();
    Ok((
        relative.to_owned(),
        actual.to_string(),
        mode_matches && actual == entry.id().detach(),
    ))
}

pub(super) fn check(repo: &Path, peer: &Path, command: Vec<String>) -> Result<Check> {
    let (pair, file) = pair(repo, peer)?;
    pair.attached(&file)?;
    let latest = file.with_extension("check");
    let mut lock =
        gix::lock::File::acquire_to_update_resource(&latest, gix::lock::acquire::Fail::Immediately, None, 0)?;
    // Keep both endpoints from publishing an older success after a failed attempt.
    let execution = execute(&pair, repo, &command);
    let check = match execution {
        Ok(check) => check,
        Err(error) => {
            serde_json::to_writer(&mut lock, &Value::Null)?;
            lock.commit()?;
            return Err(error);
        }
    };
    let object = directory()?.join(check.receipt.cid()?);
    persist(&object, &check.receipt)?;
    serde_json::to_writer(&mut lock, &check)?;
    lock.commit()?;
    Ok(check.receipt)
}

fn execute(pair: &Pair, repo: &Path, command: &[String]) -> Result<LocalCheck> {
    let before = pair.states()?;
    let focus = usize::from(checkout(repo)? == pair.roots[1]);
    let root = &pair.roots[focus];
    let peer = &pair.roots[1 - focus];
    let executable = root
        .join(command.first().context("a tracked check command is required")?)
        .canonicalize()?;
    let (check_path, check_blob, check_committed) = tracked_file(root, &executable, true)?;
    let output = Process::new(&executable)
        .args(&command[1..])
        .current_dir(root)
        .env("BRIT_PEER_ROOT", peer)
        .stderr(Stdio::inherit())
        .output()
        .context("execute pair check")?;
    ensure!(output.status.success(), "pair check returned {}", output.status);
    let reported: RuntimeInput = serde_json::from_slice(&output.stdout)
        .context("check must report its loadedPath (absolute) and loadedBlob (Git blob ID) on stdout")?;
    ensure!(reported.loaded_path.is_absolute(), "loadedPath must be absolute");
    let (dependency_path, dependency_blob, dependency_committed) = tracked_file(peer, &reported.loaded_path, false)?;
    ensure!(
        reported.loaded_blob == dependency_blob,
        "reported dependency bytes differ from selected peer"
    );
    let after = pair.states()?;
    ensure!(before == after, "checkouts changed during the check");
    let observation = LocalCheck {
        focus,
        receipt: Check {
            version: 1,
            focus_commit: before[focus].commit.clone(),
            peer_commit: before[1 - focus].commit.clone(),
            check_path,
            check_blob,
            arguments_cid: BritCid::compute_bytes(&serde_json::to_vec(&command[1..])?).to_string(),
            dependency_path,
            dependency_blob,
            clean: check_committed && dependency_committed && before.iter().all(|s| !s.dirty),
        },
    };
    ensure!(
        !observation.receipt.clean || observation.current(&after),
        "recorded inputs changed during the check"
    );
    Ok(observation)
}
