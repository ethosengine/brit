//! Evidence binds a trusted integration check to the dependency file it reports loading.
use super::{attached, checkout, directory, persist, Pair, State};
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
    #[serde(flatten)]
    inputs: Dependencies,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    clean: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    path: PathBuf,
    blob: String,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Dependencies {
    Legacy {
        #[serde(rename = "dependencyPath")]
        path: PathBuf,
        #[serde(rename = "dependencyBlob")]
        blob: String,
    },
    Plural {
        loaded: Vec<Input>,
    },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum RuntimeInput {
    Legacy {
        #[serde(rename = "loadedPath")]
        path: PathBuf,
        #[serde(rename = "loadedBlob")]
        blob: String,
    },
    Plural {
        loaded: Vec<Input>,
    },
}

fn portable_path(path: &Path) -> Result<PathBuf> {
    let parts = path
        .iter()
        .map(|part| part.to_str().context("non-UTF8 input path"))
        .collect::<Result<Vec<_>>>()?;
    Ok(parts.join("/").into())
}

fn verify_inputs(report: RuntimeInput, peer: &Path, subject: Option<&str>) -> Result<(Dependencies, bool)> {
    let (mut inputs, legacy) = match report {
        RuntimeInput::Legacy { path, blob } => (vec![Input { path, blob }], subject.is_none()),
        RuntimeInput::Plural { loaded } => (loaded, false),
    };
    ensure!(!inputs.is_empty(), "loaded must contain at least one input");
    let mut clean = true;
    for input in &mut inputs {
        ensure!(input.path.is_absolute(), "loaded path must be absolute");
        let (relative, actual, committed) = tracked_file(peer, &input.path, false)?;
        ensure!(
            input.blob == actual,
            "reported dependency bytes differ from selected peer"
        );
        input.path = relative;
        clean &= committed;
    }
    if legacy {
        let Input { path, blob } = inputs.remove(0);
        return Ok((Dependencies::Legacy { path, blob }, clean));
    }
    for input in &mut inputs {
        input.path = portable_path(&input.path)?;
    }
    inputs.sort_by(|a, b| a.path.as_os_str().cmp(b.path.as_os_str()));
    ensure!(
        !inputs.windows(2).any(|pair| pair[0].path == pair[1].path),
        "duplicate loaded path"
    );
    Ok((Dependencies::Plural { loaded: inputs }, clean))
}

pub(super) fn subject(value: &str) -> Result<String, String> {
    if (value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
        || value.parse::<BritCid>().is_ok_and(|cid| cid.to_string() == value)
    {
        Ok(value.to_owned())
    } else {
        Err("expected a lowercase SHA-256 hex digest or canonical CID".into())
    }
}

impl Check {
    fn current(&self, focus: usize, states: &[State; 2]) -> bool {
        self.clean
            && states.iter().all(|s| !s.dirty)
            && self.focus_commit == states[focus].commit
            && self.peer_commit == states[1 - focus].commit
            && matches_input(&states[focus].root, &self.check_path, &self.check_blob, true)
            && match &self.inputs {
                Dependencies::Legacy { path, blob } => {
                    self.version == 1
                        && self.subject.is_none()
                        && matches_input(&states[1 - focus].root, path, blob, false)
                }
                Dependencies::Plural { loaded } => {
                    self.version == 2
                        && !loaded.is_empty()
                        && loaded
                            .iter()
                            .all(|input| matches_input(&states[1 - focus].root, &input.path, &input.blob, false))
                }
            }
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

pub(super) fn check(repo: &Path, peer: &Path, subject: Option<String>, command: Vec<String>) -> Result<Check> {
    let (pair, file) = attached(repo, peer)?;
    let latest = file.with_extension("check");
    let mut lock = gix::lock::File::acquire_to_update_resource(
        &latest,
        gix::lock::acquire::Fail::Immediately,
        None,
        Default::default(),
    )?;
    // Keep both endpoints from publishing an older success after a failed attempt.
    let execution = execute(&pair, repo, subject, &command);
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

fn execute(pair: &Pair, repo: &Path, subject: Option<String>, command: &[String]) -> Result<LocalCheck> {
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
        .context("expected loadedPath/loadedBlob or a loaded array of path/blob entries")?;
    let (inputs, dependency_committed) = verify_inputs(reported, peer, subject.as_deref())?;
    let after = pair.states()?;
    ensure!(before == after, "checkouts changed during the check");
    let observation = LocalCheck {
        focus,
        receipt: Check {
            version: if matches!(inputs, Dependencies::Legacy { .. }) {
                1
            } else {
                2
            },
            focus_commit: before[focus].commit.clone(),
            peer_commit: before[1 - focus].commit.clone(),
            check_path: if matches!(inputs, Dependencies::Legacy { .. }) {
                check_path
            } else {
                portable_path(&check_path)?
            },
            check_blob,
            arguments_cid: BritCid::compute_bytes(&serde_json::to_vec(&command[1..])?).to_string(),
            inputs,
            subject,
            clean: check_committed && dependency_committed && before.iter().all(|s| !s.dirty),
        },
    };
    ensure!(
        !observation.receipt.clean || observation.current(&after),
        "recorded inputs changed during the check"
    );
    ensure!(
        observation.receipt.version == 1 || serde_json::to_vec(&observation.receipt)?.len() <= 16 * 1024,
        "peer receipt exceeds 16 KiB"
    );
    Ok(observation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_bytes_and_address_remain_stable() -> Result<()> {
        let original = br#"{"version":1,"focusCommit":"a","peerCommit":"b","checkPath":"check","checkBlob":"c","argumentsCid":"args","dependencyPath":"src/file","dependencyBlob":"d","clean":true}"#;
        let receipt: Check = serde_json::from_slice(original)?;
        assert_eq!(serde_json::to_vec(&receipt)?, original);
        assert_eq!(receipt.cid()?, BritCid::compute_bytes(original).to_string());
        Ok(())
    }
}
