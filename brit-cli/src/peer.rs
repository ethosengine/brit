//! Local checkout associations. EPR owns crossing and approval decisions.
use std::{
    ffi::OsString,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command as Process,
};

use anyhow::{ensure, Context, Result};
use brit_epr::BritCid;
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

mod check;
use check::{check, last_check};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Attach two existing worktrees in this user's local workspace.
    Attach {
        checkout: PathBuf,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Show attached worktrees, observed revisions and the latest pair check.
    Status {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Target ref and source ref for an optional native review reading per repository.
        #[arg(long, requires = "source")]
        target: Option<String>,
        #[arg(long, requires = "target")]
        source: Option<String>,
        /// Different target and source branches for the attached peer.
        #[arg(long, requires_all = ["target", "peer_source"])]
        peer_target: Option<String>,
        #[arg(long, requires = "peer_target")]
        peer_source: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Run a tracked check in the focus, passing BRIT_PEER_ROOT for runtime input reporting.
    Check {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        peer: PathBuf,
        /// Tracked executable in the focus followed by its arguments.
        #[arg(required = true, last = true)]
        command: Vec<String>,
    },
    /// Open, explain or approve a proposal through the installed native evaluator.
    Review {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Serve an attached relationship to an explicitly scoped recipient through EPR.
    Share {
        checkout: PathBuf,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        to: String,
        #[arg(long)]
        listen: String,
        #[arg(long)]
        left_ref: String,
        #[arg(long)]
        right_ref: String,
        #[arg(long)]
        left_path: Option<PathBuf>,
        #[arg(long)]
        right_path: Option<PathBuf>,
        #[arg(long)]
        left_source: Option<String>,
        #[arg(long)]
        right_source: Option<String>,
    },
    /// Verify and read a saved scoped receipt using the recipient's local checkout pair.
    Read {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Discover explicitly shared relationships through the installed native evaluator.
    Discover {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
}

fn checkout(path: &Path) -> Result<PathBuf> {
    crate::repository::discover(path)?
        .workdir()
        .context("peer requires a Git working tree")?
        .canonicalize()
        .context("resolve checkout")
}

#[derive(Serialize, Deserialize)]
struct Pair {
    roots: [PathBuf; 2],
}

fn directory() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .context("set XDG_STATE_HOME to an absolute directory")?;
    Ok(base.join("brit/peers"))
}

fn pair(repo: &Path, peer: &Path) -> Result<(Pair, PathBuf)> {
    let mut roots = [checkout(repo)?, checkout(peer)?];
    roots.sort();
    ensure!(
        !roots[1].starts_with(&roots[0]),
        "peer worktrees must be independent roots"
    );
    ensure!(
        gix::open(&roots[0])?.common_dir().canonicalize()? != gix::open(&roots[1])?.common_dir().canonicalize()?,
        "two worktrees of the same repository cannot form a peer pair"
    );
    let key = BritCid::compute_bytes(&serde_json::to_vec(&roots)?);
    Ok((Pair { roots }, directory()?.join(format!("{key}.json"))))
}

fn persist(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut lock = gix::lock::File::acquire_to_update_resource(path, gix::lock::acquire::Fail::Immediately, None, 0)?;
    serde_json::to_writer(&mut lock, value)?;
    lock.commit()?;
    Ok(())
}

#[derive(Serialize, Deserialize, PartialEq)]
struct State {
    root: PathBuf,
    commit: String,
    dirty: bool,
}

fn inspect(root: &Path) -> Result<State> {
    let repo = gix::open(root)?;
    let commit = repo.head_id()?.to_string();
    let walk = repo.dirwalk_options()?;
    let dirty = repo
        .status(gix::progress::Discard)?
        .index_worktree_options_mut(|options| options.dirwalk_options = Some(walk))
        .untracked_files(gix::status::UntrackedFiles::Files)
        .index_worktree_submodules(gix::status::Submodule::Given {
            ignore: gix::submodule::config::Ignore::None,
            check_dirty: true,
        })
        .into_iter(None)?
        .next()
        .transpose()?
        .is_some();
    Ok(State {
        root: root.to_owned(),
        commit,
        dirty,
    })
}

impl Pair {
    fn states(&self) -> Result<[State; 2]> {
        Ok([inspect(&self.roots[0])?, inspect(&self.roots[1])?])
    }

    fn attached(&self, file: &Path) -> Result<()> {
        let stored: Pair = serde_json::from_reader(fs::File::open(file).context("attach the checkout first")?)?;
        ensure!(
            self.roots == stored.roots,
            "attachment does not match the selected checkouts"
        );
        Ok(())
    }
}

fn review(root: &Path, target: &str, source: &str) -> Result<Value> {
    let out = Process::new("epr")
        .args(["review", "status", "--root"])
        .arg(root)
        .args(["--target", target, "--source", source, "--json"])
        .output()
        .context("run installed epr review status")?;
    if !out.status.success() {
        return Ok(json!({"status":"unresolved","reason":String::from_utf8_lossy(&out.stderr).trim()}));
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// Match configured URLs only as a local navigation aid. A matching URL conveys no standing.
fn matching_pins(consumer: &Path, peer: &Path) -> Result<Vec<Value>> {
    let consumer = gix::open(consumer)?;
    let peer = gix::open(peer)?;
    let Some(remote) = peer.try_find_remote("origin").transpose()? else {
        return Ok(Vec::new());
    };
    let Some(origin) = remote.url(gix::remote::Direction::Fetch) else {
        return Ok(Vec::new());
    };
    let mut pins = Vec::new();
    for module in consumer.submodules()?.into_iter().flatten() {
        if module.resolved_url()? == *origin {
            if let Some(commit) = module.head_id()? {
                pins.push(json!({"path":module.path()?.to_string(),"commit":commit.to_string()}));
            }
        }
    }
    Ok(pins)
}

fn status(repo: &Path, refs: Option<(&String, &String)>, peer_refs: Option<(&String, &String)>) -> Result<Value> {
    let focus = checkout(repo)?;
    let mut pairs = Vec::new();
    let entries = match fs::read_dir(directory()?) {
        Ok(entries) => Some(entries),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    for entry in entries.into_iter().flatten() {
        let path = entry?.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let pair: Pair = serde_json::from_reader(fs::File::open(&path)?)?;
        if !pair.roots.contains(&focus) {
            continue;
        }
        let states = match pair.states() {
            Ok(states) => states,
            Err(error) => {
                pairs.push(json!({"roots":pair.roots,"status":"unavailable","reason":error.to_string()}));
                continue;
            }
        };
        let evidence = last_check(&path)?
            .map(|check| -> Result<Value> {
                Ok(json!({"cid":check.receipt.cid()?, "current":check.current(&states), "receipt":check.receipt}))
            })
            .transpose()?;
        let mut members = Vec::new();
        for (index, state) in states.iter().enumerate() {
            let mut member = serde_json::to_value(state)?;
            member["matchingGitlinks"] = serde_json::to_value(matching_pins(&state.root, &states[1 - index].root)?)?;
            let selected = if state.root == focus { refs } else { peer_refs.or(refs) };
            if let Some((target, source)) = selected {
                let started = std::time::Instant::now();
                member["review"] = review(&state.root, target, source)
                    .unwrap_or_else(|error| json!({"status":"unresolved","reason":error.to_string()}));
                member["reviewLookupElapsedMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
            }
            members.push(member);
        }
        pairs.push(json!({"members":members,"lastCheck":evidence}));
    }
    pairs.sort_by_cached_key(Value::to_string);
    Ok(json!({"focus":focus,"pairs":pairs}))
}

pub(crate) fn run(command: Command) -> crate::error::Result<()> {
    match command {
        Command::Attach { checkout, repo } => {
            let (pair, file) = pair(&repo, &checkout)?;
            let mut dirs = fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut dirs, 0o700);
            dirs.recursive(true).create(directory()?)?;
            persist(&file, &pair)?;
            crate::output::print_json_after_change(&pair)
        }
        Command::Status {
            repo,
            target,
            source,
            peer_target,
            peer_source,
            json,
        } => {
            let reading = status(
                &repo,
                target.as_ref().zip(source.as_ref()),
                peer_target.as_ref().zip(peer_source.as_ref()),
            )?;
            if json {
                return crate::output::print_json(&reading);
            }
            crate::output::print_line(&format!("Workspace focus {}", reading["focus"]))?;
            for pair in reading["pairs"].as_array().into_iter().flatten() {
                if let Some(reason) = pair.get("reason") {
                    crate::output::print_line(&format!("  {} unavailable: {reason}", pair["roots"]))?;
                    continue;
                }
                for member in pair["members"].as_array().into_iter().flatten() {
                    crate::output::print_line(&format!(
                        "  {}  {}  {}",
                        member["root"],
                        member["commit"],
                        if member["dirty"] == true { "dirty" } else { "clean" }
                    ))?;
                    for pin in member["matchingGitlinks"].as_array().into_iter().flatten() {
                        crate::output::print_line(&format!("    pinned {} at {}", pin["path"], pin["commit"]))?;
                    }
                    if let Some(review) = member.get("review") {
                        crate::output::print_json(review)?;
                        crate::output::print_line(&format!(
                            "    review lookup {} ms",
                            member["reviewLookupElapsedMs"]
                        ))?;
                    }
                }
                crate::output::print_line(&format!("  Last check {}", pair["lastCheck"]))?;
            }
            Ok(())
        }
        Command::Check { repo, peer, command } => {
            let report = check(&repo, &peer, command)?;
            crate::output::print_json_after_change(&json!({"cid":report.cid()?, "receipt":report}))
        }
        Command::Review { args } => crate::context::installed(&["review"], args),
        Command::Read { args } => crate::context::installed(&["peer-workspace", "read"], args),
        Command::Discover { args } => crate::context::installed(&["peer-workspace", "discover"], args),
        Command::Share {
            repo,
            checkout: other,
            to,
            listen,
            left_ref,
            right_ref,
            left_path,
            right_path,
            left_source,
            right_source,
        } => {
            let (pair, file) = pair(&repo, &other)?;
            pair.attached(&file)?;
            let left = checkout(&repo)?;
            let right = checkout(&other)?;
            let mut args = vec![
                "--left".into(),
                left.into_os_string(),
                "--right".into(),
                right.into_os_string(),
                "--to".into(),
                to.into(),
                "--listen".into(),
                listen.into(),
                "--left-ref".into(),
                left_ref.into(),
                "--right-ref".into(),
                right_ref.into(),
            ];
            for (name, path) in [("--left-path", left_path), ("--right-path", right_path)] {
                if let Some(path) = path {
                    args.extend([name.into(), path.into_os_string()]);
                }
            }
            for (name, source) in [("--left-source", left_source), ("--right-source", right_source)] {
                if let Some(source) = source {
                    args.extend([name.into(), source.into()]);
                }
            }
            if let Some(check) = last_check(&file)? {
                if check.current(&pair.states()?) {
                    let cid = check.receipt.cid()?;
                    args.extend([
                        "--evidence-file".into(),
                        directory()?.join(&cid).into_os_string(),
                        "--evidence".into(),
                        cid.into(),
                    ]);
                }
            }
            crate::context::installed(&["peer-workspace", "share"], args)
        }
    }
}
