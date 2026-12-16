//! Local checkout associations. EPR owns crossing and approval decisions.
use std::{
    ffi::OsString,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command as Process,
};

use anyhow::{Context, Result};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

mod binding;
pub(super) mod identity;
mod materialize;
mod mixed;
use binding::{attached, Pair};
mod check;
use check::{check, last_check};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Resolve an invited repository by its founding CID before obtaining a checkout.
    Resolve(identity::Resolve),
    /// Found, describe, invite, resolve or locally bind an addressed repository.
    Identity {
        #[command(subcommand)]
        command: identity::Command,
    },
    /// Reproduce an exact Git selection offline in an isolated directory.
    Materialize(materialize::Options),
    /// Trace locally authorized dependency paths from an exact consumer revision.
    Graph(materialize::GraphOptions),
    /// Attach two existing worktrees in this user's local workspace.
    Attach {
        checkout: PathBuf,
        /// Bind the named gitlink in the focus to this particular checkout.
        #[arg(long)]
        gitlink: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Drop this local attachment while preserving both checkouts and Git history.
    Detach {
        checkout: PathBuf,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Compare a consumer gitlink with the attached checkout, without changing either.
    Diff {
        checkout: PathBuf,
        #[arg(long)]
        gitlink: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Restore an existing attachment after moving its original checkout.
    Rebind {
        old_root: PathBuf,
        new_root: PathBuf,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Show attached worktrees, observed revisions and the latest pair check.
    Status {
        /// Read accepted consumer selections for the attached pair from this private scope.
        #[arg(long)]
        scope: Option<PathBuf>,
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
        /// Bind a caller closure digest or CID into the portable receipt.
        #[arg(long, value_parser = check::subject)]
        subject: Option<String>,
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

fn directory() -> Result<PathBuf> {
    Ok(state_directory()?.0)
}

fn state_directory() -> Result<(PathBuf, &'static str)> {
    if let Some(base) = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok((base.join("brit/peers"), "xdg"));
    }
    let home = std::env::var_os("HOME").context("set XDG_STATE_HOME to an absolute directory")?;
    Ok((PathBuf::from(home).join(".local/state/brit/peers"), "homeFallback"))
}

fn persist(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut lock = gix::lock::File::acquire_to_update_resource(
        path,
        gix::lock::acquire::Fail::Immediately,
        None,
        Default::default(),
    )?;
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

fn member_reading(state: &State, links: &[Value]) -> Result<Value> {
    let mut member = serde_json::to_value(state)?;
    member["available"] = json!(true);
    match identity::bound_reading(&gix::open(&state.root)?) {
        Ok(Some(mut reading)) => {
            reading["status"] = json!("verified");
            member["repositoryIdentity"] = reading;
        }
        Ok(None) => (),
        Err(e) => member["repositoryIdentity"] = json!({"status":"held","reason":e.to_string()}),
    }
    member["matchingGitlinks"] = json!(links
        .iter()
        .filter(|v| v["commit"].is_string() && matches!(v["association"].as_str(), Some("explicit" | "origin-hint")))
        .map(|v| json!({"path":v["path"],"commit":v["commit"]}))
        .collect::<Vec<_>>());
    member["gitlinks"] = json!(links);
    Ok(member)
}

fn add_review(member: &mut Value, root: &Path, target: &str, source: &str) {
    let started = std::time::Instant::now();
    member["review"] =
        review(root, target, source).unwrap_or_else(|error| json!({"status":"unresolved","reason":error.to_string()}));
    member["reviewLookupElapsedMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
}

fn representations(members: &[Value]) -> Value {
    let values: std::collections::BTreeSet<_> = members
        .iter()
        .filter_map(|m| m["gitlinks"].as_array())
        .flatten()
        .filter_map(|l| l["representation"].as_str())
        .filter(|r| *r != "gitlink-only")
        .collect();
    if values.is_empty() {
        json!(["peer-only"])
    } else {
        json!(values)
    }
}

fn status(
    repo: &Path,
    scope: Option<&Path>,
    refs: Option<(&String, &String)>,
    peer_refs: Option<(&String, &String)>,
) -> Result<Value> {
    let focus = checkout(repo)?;
    let scope = scope.map(materialize::Scope::read).transpose()?;
    let mut pairs = Vec::new();
    let (state_root, source) = state_directory()?;
    let entries = match fs::read_dir(&state_root) {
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
                let mut reading =
                    json!({"roots":pair.roots,"status":"unavailable","reason":error.to_string(),"lastCheck":null});
                if pair.recognizes_focus(&focus) {
                    let index = usize::from(pair.roots[1] == focus);
                    let other = &pair.roots[1 - index];
                    let mut members = pair.roots.each_ref().map(|root| json!({"root":root,"available":false}));
                    let explicit = pair.gitlink(index);
                    if let Ok(state) = inspect(&focus) {
                        let links = mixed::links(&focus, explicit.map(|_| other.as_path()), explicit)?;
                        members[index] = member_reading(&state, &links)?;
                        if let Some((target, source)) = refs {
                            add_review(&mut members[index], &focus, target, source);
                        }
                        reading["representations"] = representations(&members);
                    }
                    reading["members"] = json!(members);
                    if let Some(binding) = pair.explicit_binding() {
                        reading["attachment"] = binding;
                    }
                    if let Some(scope) = &scope {
                        let verified = [index == 0, index == 1];
                        reading["acceptedSelections"] = scope.pair_selections(&pair.roots, verified)?;
                    }
                    if let Some(check) = last_check(&path)? {
                        reading["lastCheck"] =
                            json!({"cid":check.receipt.cid()?, "current":false,"receipt":check.receipt});
                    }
                }
                pairs.push(reading);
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
            let links = mixed::links(&state.root, Some(&states[1 - index].root), pair.gitlink(index))?;
            let mut member = member_reading(state, &links)?;
            let selected = if state.root == focus { refs } else { peer_refs.or(refs) };
            if let Some((target, source)) = selected {
                add_review(&mut member, &state.root, target, source);
            }
            members.push(member);
        }
        let mut reading = json!({"members":members,"representations":representations(&members),"lastCheck":evidence});
        if let Some(binding) = pair.explicit_binding() {
            reading["attachment"] = binding;
        }
        if let Some(scope) = &scope {
            reading["acceptedSelections"] = scope.pair_selections(&pair.roots, [true, true])?;
        }
        pairs.push(reading);
    }
    pairs.sort_by_cached_key(Value::to_string);
    Ok(
        json!({"stateRoot":state_root,"stateRootSource":source,"focus":focus,"gitlinks":mixed::focus_links(&focus,&pairs)?,"pairs":pairs}),
    )
}

pub(crate) fn run(command: Command) -> crate::error::Result<()> {
    match command {
        Command::Resolve(command) => identity::addressed(command),
        Command::Identity { command } => identity::run(command),
        Command::Materialize(options) => materialize::run(options),
        Command::Graph(options) => materialize::graph(options),
        Command::Attach {
            checkout,
            repo,
            gitlink,
        } => {
            let pair = binding::attach(&repo, &checkout, gitlink.as_deref())?;
            crate::output::print_json_after_change(&pair)
        }
        Command::Detach { repo, checkout } => {
            let pair = binding::detach(&repo, &checkout)?;
            crate::output::print_json_after_change(&pair)
        }
        Command::Diff {
            repo,
            checkout,
            gitlink,
        } => crate::output::print_json(&mixed::diff(&repo, &checkout, gitlink.as_deref())?),
        Command::Rebind {
            repo,
            old_root,
            new_root,
        } => {
            let pair = binding::rebind(&repo, &old_root, &new_root)?;
            crate::output::print_json_after_change(&pair)
        }
        Command::Status {
            repo,
            scope,
            target,
            source,
            peer_target,
            peer_source,
            json,
        } => {
            let reading = status(
                &repo,
                scope.as_deref(),
                target.as_ref().zip(source.as_ref()),
                peer_target.as_ref().zip(peer_source.as_ref()),
            )?;
            if json {
                return crate::output::print_json(&reading);
            }
            crate::output::print_line(&format!("Workspace focus {}", reading["focus"]))?;
            crate::output::print_line(&format!(
                "Peer state {} ({})",
                reading["stateRoot"], reading["stateRootSource"]
            ))?;
            for link in reading["gitlinks"].as_array().into_iter().flatten() {
                crate::output::print_json(link)?;
            }
            for pair in reading["pairs"].as_array().into_iter().flatten() {
                if let Some(reason) = pair.get("reason") {
                    crate::output::print_line(&format!("  {} unavailable: {reason}", pair["roots"]))?;
                    if let Some(cid) = pair["lastCheck"]["cid"].as_str() {
                        crate::output::print_line(&format!("  Historical check {cid}"))?;
                    }
                }
                for member in pair["members"].as_array().into_iter().flatten() {
                    if member["available"] == false {
                        crate::output::print_line(&format!("  {} unavailable", member["root"]))?;
                        continue;
                    }
                    crate::output::print_line(&format!(
                        "  {}  {}  {}",
                        member["root"],
                        member["commit"],
                        if member["dirty"] == true { "dirty" } else { "clean" }
                    ))?;
                    for pin in member["gitlinks"].as_array().into_iter().flatten() {
                        crate::output::print_json(pin)?;
                    }
                    if let Some(review) = member.get("review") {
                        crate::output::print_json(review)?;
                        crate::output::print_line(&format!(
                            "    review lookup {} ms",
                            member["reviewLookupElapsedMs"]
                        ))?;
                    }
                }
                if let Some(accepted) = pair.get("acceptedSelections") {
                    crate::output::print_json(accepted)?;
                }
                crate::output::print_line(&format!("  Last check {}", pair["lastCheck"]))?;
            }
            Ok(())
        }
        Command::Check {
            repo,
            peer,
            subject,
            command,
        } => {
            let report = check(&repo, &peer, subject, command)?;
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
            let (pair, file) = attached(&repo, &other)?;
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
