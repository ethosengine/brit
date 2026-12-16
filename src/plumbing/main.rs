use std::{
    io::{BufReader, IsTerminal, stdin},
    path::PathBuf,
};

use clap::{CommandFactory, Parser};
use gitoxide_core as core;
use gitoxide_core::{pack::verify, repository::PathsOrPatterns};
use gix::error::OptionExt;
use gix::{
    Result,
    bstr::{BString, io::BufReadExt},
    error::{ResultExt, bail, message},
};

use crate::{
    plumbing::{
        options::{
            Args, Subcommands, attributes, branch, commit, commitgraph, config, credential, exclude, free, fsck, index,
            mailmap, merge, odb, revision, tag, tree, worktree,
        },
        show_progress,
    },
    shared::pretty::{init_tracing, prepare_and_run},
};

pub fn main() -> Result<()> {
    let args: Args = Args::parse_from(gix::env::args_os());
    run(args)
}

/// The writer guard a command takes when it opens its repository.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GuardScope {
    /// Read-only, or the command scopes its own guards (switch, pull, rebase, push, commit).
    None,
    /// Writes shared repository state; excludes every other Brit writer.
    Repository,
    /// Writes shared repository state and rewrites its own worktree's index, HEAD or files:
    /// that worktree's guard, then the repository guard exclusively.
    RepositoryAndWorktree,
}

// Keep inspection usable during recovery. New commands default to the writer
// boundary until their read-only semantics are explicitly established here.
fn mutation_guard_scope(cmd: &Subcommands) -> GuardScope {
    match cmd {
        // Commit holds its worktree guard throughout and the repository guard only to publish.
        Subcommands::Commit(commit::Platform { cmd: None, .. }) => GuardScope::None,
        // Rewrite the invoking worktree. Switch, pull and rebase take the same pair themselves.
        Subcommands::Restore { .. }
        | Subcommands::Merge(merge::Platform {
            cmd: Some(merge::SubCommands::Tree { update_head: true, .. }),
            ..
        }) => GuardScope::RepositoryAndWorktree,
        #[cfg(feature = "gitoxide-core-tools-clean")]
        Subcommands::Clean(crate::plumbing::options::clean::Command { execute: true, .. }) => {
            GuardScope::RepositoryAndWorktree
        }
        // Push guards its reference resolution and send-pack itself, never its pre-push hook.
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Push(_) => GuardScope::None,
        cmd if requires_mutation_guard(cmd) => GuardScope::Repository,
        _ => GuardScope::None,
    }
}

fn requires_mutation_guard(cmd: &Subcommands) -> bool {
    match cmd {
        Subcommands::Branch(branch::Platform {
            cmd: branch::Subcommands::List { .. },
        })
        | Subcommands::CommitGraph(_)
        | Subcommands::Odb(_)
        | Subcommands::Fsck(_)
        | Subcommands::Tree(_)
        | Subcommands::Tag(
            tag::Platform {
                cmds: Some(tag::Subcommands::List),
                ..
            }
            | tag::Platform {
                cmds: None, name: None, ..
            },
        )
        | Subcommands::Verify { .. }
        | Subcommands::Revision(_)
        | Subcommands::Mailmap(_)
        | Subcommands::Attributes(_)
        | Subcommands::Exclude(_)
        | Subcommands::Submodule(crate::plumbing::options::submodule::Platform {
            cmds: None | Some(crate::plumbing::options::submodule::Subcommands::List { .. }),
        })
        | Subcommands::Cat { .. }
        | Subcommands::CatFile(_)
        | Subcommands::LsTree { .. }
        | Subcommands::Notes(_)
        | Subcommands::IsClean
        | Subcommands::IsChanged
        | Subcommands::ConfigTree
        | Subcommands::Status(_)
        | Subcommands::Dirwalk(_)
        | Subcommands::MergeBase(_)
        | Subcommands::Env
        | Subcommands::Diff(_)
        | Subcommands::Show(_)
        | Subcommands::Log(_)
        | Subcommands::Grep(_)
        | Subcommands::Blame { .. }
        | Subcommands::RevParse(_)
        | Subcommands::ForEachRef(_)
        | Subcommands::CheckRefFormat(_)
        | Subcommands::Maintenance { dry_run: true }
        | Subcommands::RevList(_) => false,
        Subcommands::Commit(commit::Platform {
            cmd: Some(commit::Subcommands::Verify { .. } | commit::Subcommands::Describe { .. }),
            ..
        }) => false,
        Subcommands::Config(config::Platform {
            cmd: None | Some(config::Subcommands::Show | config::Subcommands::List),
            ..
        }) => false,
        Subcommands::Index(index::Subcommands::Entries { .. }) => false,
        Subcommands::Index(index::Subcommands::FromTree {
            index_output_path: None,
            ..
        }) => false,
        Subcommands::Worktree(worktree::Platform {
            cmd: worktree::SubCommands::List,
        }) => false,
        Subcommands::Add { .. } | Subcommands::Rebase(_) | Subcommands::CherryPick(_) => false,
        Subcommands::Switch { .. } | Subcommands::Merge(merge::Platform { cmd: None, .. }) => false,
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Pull { .. } => false,
        #[cfg(any(feature = "gitoxide-core-async-client", feature = "gitoxide-core-blocking-client"))]
        Subcommands::Remote(_) => false,
        #[cfg(any(feature = "gitoxide-core-async-client", feature = "gitoxide-core-blocking-client"))]
        Subcommands::LsRemote(_) => false,
        _ => true,
    }
}

fn explicit_write_paths(cmd: &Subcommands) -> Vec<&std::path::Path> {
    use free::{index as fi, pack as fp};
    let mut paths = Vec::new();
    match cmd {
        #[cfg(feature = "tix")]
        Subcommands::Tix(command) => paths.extend(command.output_path()),
        #[cfg(feature = "gitoxide-core-tools-corpus")]
        Subcommands::Corpus(crate::plumbing::options::corpus::Platform { db, .. }) => paths.push(db.as_path()),
        #[cfg(feature = "gitoxide-core-tools-archive")]
        Subcommands::Archive(crate::plumbing::options::archive::Platform { output_file, .. }) => {
            paths.push(output_file.as_path());
        }
        Subcommands::Revision(revision::Subcommands::List { svg, .. }) => paths.extend(svg.as_deref()),
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Fetch(crate::plumbing::options::fetch::Platform {
            open_negotiation_graph, ..
        }) => paths.extend(open_negotiation_graph.as_deref()),
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Clone(crate::plumbing::options::clone::Platform { directory, .. }) => {
            paths.push(directory.as_deref().unwrap_or(std::path::Path::new(".")));
        }
        Subcommands::Worktree(worktree::Platform {
            cmd: worktree::SubCommands::Add { path, .. },
        }) => paths.push(path.as_path()),
        Subcommands::Editor { paths: files } => paths.extend(files.iter().map(PathBuf::as_path)),
        Subcommands::Completions { out_dir, .. } => paths.extend(out_dir.as_deref().map(std::path::Path::new)),
        Subcommands::Config(config::Platform {
            cmd:
                Some(config::Subcommands::Fmt {
                    in_place,
                    in_file,
                    out_file,
                }),
            ..
        }) => {
            if *in_place {
                paths.extend(in_file.as_deref());
            }
            paths.extend(out_file.as_deref());
        }
        Subcommands::Index(index::Subcommands::FromTree { index_output_path, .. }) => {
            paths.extend(index_output_path.as_deref());
        }
        Subcommands::Free(free::Subcommands::Index(fi::Platform { cmd, .. })) => match cmd {
            fi::Subcommands::FromList { index_output_path, .. } => paths.extend(index_output_path.as_deref()),
            fi::Subcommands::CheckoutExclusive { directory, .. } => paths.push(directory.as_path()),
            _ => {}
        },
        Subcommands::Free(free::Subcommands::Pack(cmd)) => match cmd {
            fp::Subcommands::Create { output_directory, .. } => paths.extend(output_directory.as_deref()),
            fp::Subcommands::Explode {
                pack_path,
                object_path,
                delete_pack,
                ..
            } => {
                if *delete_pack {
                    paths.push(pack_path.as_path());
                }
                paths.extend(object_path.as_deref());
            }
            fp::Subcommands::Index(fp::index::Subcommands::Create { directory, .. }) => {
                paths.extend(directory.as_deref());
            }
            fp::Subcommands::MultiIndex(fp::multi_index::Platform {
                multi_index_path,
                cmd: fp::multi_index::Subcommands::Create { .. },
            }) => paths.push(multi_index_path.as_path()),
            #[cfg(any(feature = "gitoxide-core-async-client", feature = "gitoxide-core-blocking-client"))]
            fp::Subcommands::Receive {
                directory,
                refs_directory,
                ..
            } => {
                paths.extend(directory.as_deref());
                paths.extend(refs_directory.as_deref());
            }
            _ => {}
        },
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Free(free::Subcommands::Remote(free::remote::Subcommands::Refs { refs_directory, .. })) => {
            paths.extend(refs_directory.as_deref());
        }
        _ => {}
    }
    paths
}

/// Set the writer wait policy (`--wait`, else `BRIT_MUTATION_WAIT`) and teach guard
/// refusals to name another Brit process by its subcommand path only.
/// Every entry point that may take a writer guard calls this once, before any guard.
pub fn configure_mutation_guards(
    wait: Option<core::repository::switch::MutationWait>,
    command: &clap::Command,
) -> Result<()> {
    if let Some(wait) = match wait {
        Some(wait) => Some(wait),
        None => mutation_wait_from_environment()?,
    } {
        core::repository::switch::set_mutation_wait(wait);
    }
    let command = command.clone();
    core::repository::switch::set_command_resolver(move |args| super::guard_label::subcommand_path(&command, args));
    Ok(())
}

/// The default writer wait from `BRIT_MUTATION_WAIT` (`SECONDS` or `forever`).
fn mutation_wait_from_environment() -> Result<Option<core::repository::switch::MutationWait>> {
    match std::env::var_os("BRIT_MUTATION_WAIT") {
        None => Ok(None),
        Some(value) => {
            let Some(value) = value.to_str() else {
                bail!("BRIT_MUTATION_WAIT is not valid UTF-8")
            };
            match core::repository::switch::MutationWait::parse(value) {
                Ok(wait) => Ok(Some(wait)),
                Err(err) => bail!("invalid BRIT_MUTATION_WAIT: {err}"),
            }
        }
    }
}

/// Apply each `-C <dir>` in order, each relative to the one before, as Git does; empty values are ignored.
///
/// A directory that cannot be entered ends like Git: `fatal: cannot change to '<dir>': <reason>` and 128.
pub fn change_dirs(dirs: &[std::ffi::OsString]) -> Result<()> {
    use std::io::Write as _;
    for dir in dirs.iter().filter(|dir| !dir.is_empty()) {
        if let Err(err) = std::env::set_current_dir(dir) {
            let reason = err.to_string();
            // Git prints `strerror()`, without Rust's `(os error N)` suffix.
            let reason = reason.split(" (os error ").next().unwrap_or(&reason);
            // Written without `eprintln!`, which would panic on a closed stderr.
            writeln!(
                std::io::stderr(),
                "fatal: cannot change to '{}': {reason}",
                std::path::Path::new(dir).display()
            )
            .ok();
            return Err(core::repository::git_spellings::exit(128));
        }
    }
    Ok(())
}

/// Execute an already parsed plumbing command, allowing another CLI to compose its command tree.
pub fn run(args: Args) -> Result<()> {
    run_with_command(args, Args::command())
}

/// Execute a plumbing command with the public command tree used for generated completions.
pub fn run_with_command(args: Args, command: clap::Command) -> Result<()> {
    change_dirs(&args.change_dir)?;
    let thread_limit = args.threads;
    let verbose = args.verbose;
    let format = args.format;
    let trace = args.tracing.trace;
    let cmd = args.cmd;
    let pack_repair = matches!(&cmd, Subcommands::Maintenance { .. });
    let guards = std::cell::RefCell::new(super::MutationGuards::default());
    configure_mutation_guards(args.wait, &command)?;
    let guard_scope = mutation_guard_scope(&cmd);
    for path in explicit_write_paths(&cmd) {
        guards.borrow_mut().path(path)?;
    }
    let guards = &guards;
    #[cfg(feature = "tix")]
    let cmd = match cmd {
        Subcommands::Tix(command) if !command.requires_repository() => {
            return command.run_without_repository(gix_tix::command::Invocation::GixTix);
        }
        cmd => cmd,
    };
    #[cfg(feature = "tix")]
    let command_initializes_tracing = matches!(&cmd, Subcommands::Tix(_));
    #[cfg(not(feature = "tix"))]
    let command_initializes_tracing = false;
    let _trace_guard = if command_initializes_tracing {
        None
    } else {
        Some(init_tracing(trace)?)
    };
    #[cfg(feature = "gitoxide-core-tools-corpus")]
    let trace_output = _trace_guard
        .as_ref()
        .and_then(crate::shared::pretty::TraceGuard::output)
        .unwrap_or_default();
    let object_hash = args.object_hash;
    let repo_trust = args.repo_trust;
    let config_overrides = args.config;
    let repository = args.repository;
    let repository_path = repository.clone();
    enum Mode {
        Strict,
        StrictWithGitInstallConfig,
        Lenient,
        LenientWithGitInstallConfig,
    }

    let repository = {
        let config_overrides = config_overrides.clone();
        move |mode: Mode| -> Result<gix::Repository> {
            let strict_toggle = matches!(mode, Mode::Strict | Mode::StrictWithGitInstallConfig) || args.strict;
            let git_installation = matches!(
                mode,
                Mode::StrictWithGitInstallConfig | Mode::LenientWithGitInstallConfig
            );
            let configure_open_options = |options: gix::open::Options| {
                let mut options = options.strict_config(strict_toggle);
                if pack_repair {
                    options = options.object_store_slots(gix::odb::store::init::Slots::Limit(1));
                }
                options.permissions.config.git_binary = git_installation;
                options.permissions.attributes.git_binary = git_installation;
                config_overrides.apply(options)
            };
            let mut repo = match repo_trust {
                Some(trust) => trust
                    .apply(configure_open_options(gix::open::Options::default_for_level(
                        trust.level(),
                    )))
                    .discover_with_environment_overrides(&repository),
                None => gix::ThreadSafeRepository::discover_with_environment_overrides_opts(
                    &repository,
                    Default::default(),
                    |options, _| configure_open_options(options),
                )
                .map(Into::into),
            }?;
            if !config_overrides.values.is_empty() {
                repo.config_snapshot_mut()
                    .append_config(config_overrides.values.iter(), gix::config::Source::Cli)
                    .or_raise(|| message("Unable to parse command-line configuration"))?;
            }
            {
                let mut config_mut = repo.config_snapshot_mut();
                // Enable precious file parsing unless the user made a choice.
                if config_mut
                    .boolean(gix::config::tree::Gitoxide::PARSE_PRECIOUS)?
                    .is_none()
                {
                    config_mut.set_raw_value(gix::config::tree::Gitoxide::PARSE_PRECIOUS, "true")?;
                }
            }
            match guard_scope {
                GuardScope::None => {}
                GuardScope::Repository => guards.borrow_mut().repository(&repo)?,
                GuardScope::RepositoryAndWorktree => guards.borrow_mut().repository_and_worktree(&repo)?,
            }
            Ok(repo)
        }
    };

    let config = config_overrides.values;
    let auto_verbose = !args.no_verbose;
    // The status progress renderer clears its final line on shutdown even on a pipe.
    let status_verbose = auto_verbose && std::io::stderr().is_terminal();

    gix::interrupt::init_handler_default(1)?;
    let should_interrupt = gix::interrupt::is_triggered;

    match cmd {
        Subcommands::Notify(command) => core::notify::function(
            &command.paths,
            !command.non_recursive,
            gix::notify::plumbing::Options {
                max_events: command.max_events.get(),
                max_bytes: command.max_bytes.get(),
                root_check_interval: (command.root_check_ms != 0)
                    .then(|| std::time::Duration::from_millis(command.root_check_ms)),
            },
            gix::notify::plumbing::Budget {
                max_events: command.batch_events.get(),
                max_bytes: command.batch_bytes.get(),
            },
            std::io::stdout().lock(),
            std::io::stderr().lock(),
            should_interrupt,
        ),
        Subcommands::Watch(command) => {
            let (options, poll_interval) = command.into_options()?;
            let monitor = repository(Mode::Lenient)?.monitor(options)?;
            core::repository::watch::function(
                monitor,
                poll_interval,
                || repository(Mode::Lenient),
                std::io::stdout().lock(),
                std::io::stderr().lock(),
                should_interrupt,
            )
        }
        Subcommands::Fsmonitor(command) => core::repository::fsmonitor::execute(
            repository(Mode::Strict)?,
            command.into_command(),
            config,
            std::io::stdout().lock(),
            should_interrupt,
        ),
        #[cfg(feature = "tix")]
        Subcommands::Tix(command) => command.run_as(
            repository(Mode::Lenient)?.into_sync(),
            gix_tix::command::Invocation::GixTix,
        ),
        Subcommands::Env => prepare_and_run("env", verbose, None, move |_progress, out, _err| {
            let repo_trust = repository(Mode::LenientWithGitInstallConfig)
                .ok()
                .map(|repo| repo.git_dir_trust());
            core::env(repo_trust, out, format)
        }),
        Subcommands::Editor { paths } => core::repository::editor(repository(Mode::Lenient)?, paths),
        Subcommands::Merge(merge::Platform { cmd, revision, .. }) => match cmd {
            None => prepare_and_run("merge", verbose, None, move |_progress, _out, _err| {
                let revision = revision.ok_or_raise(|| message("merge --ff-only requires a ref"))?;
                core::repository::merge::ff_only(repository(Mode::Strict)?, revision.as_ref()).map_err(anyhow_to_gix)
            }),
            Some(merge::SubCommands::File {
                resolve_with,
                ours,
                base,
                theirs,
            }) => prepare_and_run("merge-file", verbose, None, move |_progress, out, _err| {
                core::repository::merge::file(
                    repository(Mode::Lenient)?,
                    out,
                    format,
                    resolve_with.map(Into::into),
                    base,
                    ours,
                    theirs,
                )
            }),
            Some(merge::SubCommands::Tree {
                opts:
                    merge::SharedOptions {
                        in_memory,
                        file_favor,
                        tree_favor,
                        debug,
                    },
                message,
                update_head,
                ours,
                base,
                theirs,
            }) => prepare_and_run("merge-tree", verbose, None, move |_progress, out, err| {
                core::repository::merge::tree(
                    repository(Mode::Lenient)?,
                    out,
                    err,
                    base,
                    ours,
                    theirs,
                    core::repository::merge::tree::Options {
                        format,
                        file_favor: file_favor.map(Into::into),
                        in_memory,
                        tree_favor: tree_favor.map(Into::into),
                        debug,
                        message,
                        update_head,
                    },
                )
            }),
            Some(merge::SubCommands::Commit {
                opts:
                    merge::SharedOptions {
                        in_memory,
                        file_favor,
                        tree_favor,
                        debug,
                    },
                ours,
                theirs,
            }) => prepare_and_run("merge-commit", verbose, None, move |_progress, out, err| {
                core::repository::merge::commit(
                    repository(Mode::Lenient)?,
                    out,
                    err,
                    ours,
                    theirs,
                    core::repository::merge::tree::Options {
                        format,
                        file_favor: file_favor.map(Into::into),
                        tree_favor: tree_favor.map(Into::into),
                        in_memory,
                        debug,
                        message: None,
                        update_head: false,
                    },
                )
            }),
        },
        Subcommands::MergeBase(crate::plumbing::options::merge_base::Command {
            first,
            others,
            is_ancestor,
        }) => prepare_and_run("merge-base", verbose, None, move |_progress, out, err| {
            if is_ancestor {
                return core::repository::merge_base_is_ancestor(repository(Mode::Lenient)?, &first, &others, err);
            }
            core::repository::merge_base(repository(Mode::Lenient)?, first, others, out, format)
        }),
        Subcommands::Add {
            paths,
            update,
            all,
            gitlink,
        } => prepare_and_run("add", verbose, None, move |_progress, out, err| {
            use core::repository::replay::command::{Action, cherry_pick_in_progress, run_cherry_pick};
            let repo = repository(Mode::Strict)?;
            if !paths.is_empty()
                && !update
                && !all
                && gitlink.is_none()
                && cherry_pick_in_progress(&repo).map_err(anyhow_to_gix)?
            {
                return run_cherry_pick(repo, Action::Stage { paths, expand: false }, out, err).map_err(anyhow_to_gix);
            }
            guards.borrow_mut().worktree(&repo)?;
            if let Some(commit) = gitlink {
                let [path] = paths.as_slice() else {
                    bail!("--gitlink requires exactly one literal submodule path".validation());
                };
                core::repository::index::stage_gitlink(&repo, &commit, path)
            } else if all && paths.is_empty() {
                for path in core::repository::index::stage_all(repo)? {
                    writeln!(
                        err,
                        "warning: skipping embedded git repository: {}",
                        gix::quote::ansi_c::quote(path.as_ref())
                    )
                    .or_error()?;
                }
                Ok(())
            } else {
                core::repository::index::stage_paths(repo, &paths, update)
            }
        }),
        Subcommands::Restore {
            staged,
            worktree,
            source,
            paths,
        } => prepare_and_run("restore", verbose, None, move |_progress, _out, _err| {
            core::repository::index::restore(
                repository(Mode::Strict)?,
                &paths,
                source.as_ref().map(BString::as_ref),
                staged,
                worktree,
            )
        }),
        Subcommands::Rebase(options) => prepare_and_run("rebase", verbose, None, move |_progress, out, err| {
            core::repository::replay::command::run(repository(Mode::Strict)?, options.action(), out, err)
                .map_err(anyhow_to_gix)
        }),
        Subcommands::CherryPick(options) => {
            prepare_and_run("cherry-pick", verbose, None, move |_progress, out, err| {
                core::repository::replay::command::run_cherry_pick(
                    repository(Mode::Strict)?,
                    options.action(),
                    out,
                    err,
                )
                .map_err(anyhow_to_gix)
            })
        }
        Subcommands::Switch {
            branch,
            status,
            continue_switch: _,
            abort,
        } => prepare_and_run("switch", verbose, None, move |_progress, out, _err| {
            let repo = repository(Mode::Strict)?;
            if status {
                core::repository::switch::status(&repo, out).map_err(anyhow_to_gix)
            } else if let Some(branch) = branch {
                core::repository::switch::execute(repo, branch.as_ref()).map_err(anyhow_to_gix)
            } else {
                core::repository::switch::recover(repo, abort).map_err(anyhow_to_gix)
            }
        }),
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Pull {
            remote,
            branch,
            status,
            abort,
            ..
        } => prepare_and_run("pull", verbose, None, move |_progress, out, _err| {
            let repo = repository(Mode::Strict)?;
            if status {
                core::repository::pull::status(&repo, out).map_err(anyhow_to_gix)
            } else if let (Some(remote), Some(branch)) = (remote, branch) {
                core::repository::pull::execute(repo, &remote, branch.as_ref()).map_err(anyhow_to_gix)
            } else {
                core::repository::pull::recover(repo, abort).map_err(anyhow_to_gix)
            }
        }),
        Subcommands::Diff(crate::plumbing::options::diff::Platform {
            cmd,
            cached,
            merge_base,
            stat,
            name_only,
            name_status,
            numstat,
            exit_code,
            quiet,
            revisions,
            paths,
            separator,
        }) => match cmd {
            None => prepare_and_run("diff", verbose, None, move |_progress, out, err| {
                use core::repository::diff::Format;
                let format = match (stat, name_only, name_status, numstat, quiet) {
                    (true, ..) => Format::Stat,
                    (_, true, ..) => Format::NameOnly,
                    (_, _, true, ..) => Format::NameStatus,
                    (_, _, _, true, _) => Format::NumStat,
                    (.., true) => Format::Quiet,
                    _ => Format::Patch,
                };
                let request = core::repository::diff::Request {
                    revisions,
                    paths,
                    separator,
                    cached,
                    merge_base,
                    format,
                };
                let differs = core::repository::diff::diff(repository(Mode::Strict)?, out, err, request)?;
                if differs && (exit_code || quiet) {
                    return Err(gix::Error::from_error(core::repository::diff::Differences));
                }
                Ok(())
            }),
            Some(crate::plumbing::options::diff::SubCommands::Tree {
                stat,
                name_only,
                merge_base,
                old_treeish,
                new_treeish,
            }) => prepare_and_run("diff-tree", verbose, None, move |_progress, out, err| {
                let mode = if stat || name_only { Mode::Strict } else { Mode::Lenient };
                let repo = repository(mode)?;
                let (old_treeish, new_treeish) =
                    core::repository::diff::tree_endpoints(&repo, err, old_treeish, new_treeish, merge_base)?;
                if stat {
                    core::repository::diff::tree_stat(repo, out, old_treeish, new_treeish)
                } else if name_only {
                    core::repository::diff::tree_name_only(repo, out, old_treeish, new_treeish)
                } else {
                    core::repository::diff::tree(repo, out, old_treeish, new_treeish)
                }
            }),
            Some(crate::plumbing::options::diff::SubCommands::File {
                old_revspec,
                new_revspec,
            }) => prepare_and_run("diff-file", verbose, None, move |_progress, out, _err| {
                core::repository::diff::file(repository(Mode::Lenient)?, out, old_revspec, new_revspec)
            }),
        },
        Subcommands::Show(crate::plumbing::options::show::Platform {
            stat,
            name_only,
            name_status,
            numstat,
            no_patch,
            oneline,
            revisions,
            paths,
            separator,
        }) => prepare_and_run("show", verbose, None, move |_progress, out, _err| {
            use core::repository::diff::Format;
            let format = match (stat, name_only, name_status, numstat, no_patch) {
                (true, ..) => Some(Format::Stat),
                (_, true, ..) => Some(Format::NameOnly),
                (_, _, true, ..) => Some(Format::NameStatus),
                (_, _, _, true, _) => Some(Format::NumStat),
                (.., true) => None,
                _ => Some(Format::Patch),
            };
            let options = core::repository::show::Options {
                revisions,
                paths,
                format,
                oneline,
                separator,
            };
            core::repository::show::show(repository(Mode::Strict)?, out, options)
        }),
        Subcommands::Grep(args) => prepare_and_run("grep", verbose, None, move |_progress, out, _err| {
            super::grep::grep(&repository(Mode::Strict)?, out, args)
        }),
        Subcommands::Log(crate::plumbing::options::log::Platform {
            max_count,
            sort,
            first_parent,
            oneline,
            format: log_format,
            pretty,
            date,
            stat,
            revisions,
            paths,
            pickaxe,
        }) => prepare_and_run("log", verbose, None, move |_progress, out, _err| {
            use core::repository::log::PrettyFormat;
            let pretty = match (log_format, pretty) {
                (Some(format), _) => Some(PrettyFormat::terminated(format)),
                (_, Some(pretty)) => Some(PrettyFormat::parse(pretty)?),
                _ => None,
            };
            core::repository::log::log_with_pickaxe(
                repository(Mode::Lenient)?,
                out,
                paths,
                core::repository::log::Options {
                    revisions,
                    sorting: sort.into(),
                    parents: if first_parent {
                        gix::traverse::commit::Parents::First
                    } else {
                        gix::traverse::commit::Parents::All
                    },
                    max_count,
                    oneline,
                    pretty,
                    date: date.map(Into::into),
                    stat,
                },
                pickaxe.as_ref().map(AsRef::as_ref),
            )
        }),
        Subcommands::Worktree(worktree::Platform { cmd }) => match cmd {
            worktree::SubCommands::List => {
                prepare_and_run("worktree-list", verbose, None, move |_progress, out, _err| {
                    core::repository::worktree::list(repository(Mode::Lenient)?, out, format)
                })
            }
            worktree::SubCommands::Add {
                branch,
                detach,
                path,
                commit_ish,
            } => prepare_and_run("worktree-add", verbose, None, move |progress, out, _err| {
                core::repository::worktree::add(
                    repository(Mode::Lenient)?,
                    &path,
                    out,
                    progress,
                    &gix::interrupt::IS_INTERRUPTED,
                    core::repository::worktree::AddOptions {
                        new_branch: branch,
                        commit_ish,
                        detach,
                        format,
                    },
                )
            }),
            worktree::SubCommands::Remove { force, worktree } => {
                prepare_and_run("worktree-remove", verbose, None, move |progress, _out, _err| {
                    core::repository::worktree::remove(repository(Mode::Lenient)?, &worktree, force, progress, format)
                })
            }
        },
        Subcommands::IsClean | Subcommands::IsChanged => {
            let mode = if matches!(cmd, Subcommands::IsClean) {
                core::repository::dirty::Mode::IsClean
            } else {
                core::repository::dirty::Mode::IsDirty
            };
            prepare_and_run("clean", verbose, None, move |_progress, out, _err| {
                core::repository::dirty::check(repository(Mode::Lenient)?, mode, out, format)
            })
        }
        #[cfg(feature = "gitoxide-core-tools-clean")]
        Subcommands::Clean(crate::plumbing::options::clean::Command {
            debug,
            statistics,
            dry_run: _,
            execute,
            ignored,
            precious,
            directories,
            pathspec,
            repositories,
            whole_ignored_directories,
            pathspec_matches_result,
        }) => prepare_and_run("clean", verbose, None, move |_progress, out, err| {
            core::repository::clean(
                repository(Mode::Lenient)?,
                out,
                err,
                pathspec,
                core::repository::clean::Options {
                    debug,
                    statistics,
                    format,
                    execute,
                    ignored,
                    precious,
                    directories,
                    repositories,
                    whole_ignored_directories,
                    pathspec_matches_result,
                },
            )
        }),
        Subcommands::Status(crate::plumbing::options::status::Platform {
            ignored,
            skip_ignored_directory_checks,
            untracked,
            ahead_behind,
            format: status_format,
            porcelain,
            nul,
            branch,
            statistics,
            submodules,
            no_write,
            pathspec,
            index_worktree_renames,
        }) => prepare_and_run("status", status_verbose, None, move |progress, out, err| {
            use crate::plumbing::options::status::{Format, PorcelainVersion, Submodules};
            let status_format = match (status_format, porcelain, nul, branch) {
                (Some(Format::PorcelainV2), ..) | (_, Some(PorcelainVersion::V2), ..) => {
                    core::repository::status::Format::PorcelainV2
                }
                (Some(Format::PorcelainV1), ..)
                | (_, Some(PorcelainVersion::V1), ..)
                | (_, _, true, _)
                | (_, _, _, true) => core::repository::status::Format::PorcelainV1,
                _ => core::repository::status::Format::Simplified,
            };
            let repo = repository(Mode::Lenient)?;
            // An index refresh is a worktree-local mutation. On contention or pending
            // recovery, retain read-only inspection and leave the index bytes alone.
            let refresh_guard = (!no_write)
                .then(|| {
                    core::repository::switch::worktree_mutation_guard_waiting(
                        &repo,
                        core::repository::switch::MutationWait::Refuse,
                    )
                })
                .and_then(std::result::Result::ok);
            core::repository::status::show(
                repo,
                pathspec,
                out,
                err,
                progress,
                core::repository::status::Options {
                    skip_ignored_directory_checks,
                    format: status_format,
                    nul,
                    branch,
                    ignored: ignored.map(|ignored| match ignored.unwrap_or_default() {
                        crate::plumbing::options::status::Ignored::Matching => {
                            core::repository::status::Ignored::Matching
                        }
                        crate::plumbing::options::status::Ignored::Collapsed => {
                            core::repository::status::Ignored::Collapsed
                        }
                    }),
                    untracked: untracked.map(|mode| match mode.unwrap_or_default() {
                        crate::plumbing::options::status::Untracked::No => gix::status::UntrackedFiles::None,
                        crate::plumbing::options::status::Untracked::Normal => gix::status::UntrackedFiles::Collapsed,
                        crate::plumbing::options::status::Untracked::All => gix::status::UntrackedFiles::Files,
                    }),
                    output_format: format,
                    statistics,
                    ahead_behind,
                    thread_limit,
                    allow_write: refresh_guard.is_some(),
                    index_worktree_renames: index_worktree_renames.map(|percentage| percentage.unwrap_or(0.5)),
                    submodules: submodules.map(|submodules| match submodules {
                        Submodules::All => core::repository::status::Submodules::All,
                        Submodules::RefChange => core::repository::status::Submodules::RefChange,
                        Submodules::Modifications => core::repository::status::Submodules::Modifications,
                        Submodules::None => core::repository::status::Submodules::None,
                    }),
                },
            )
        }),
        Subcommands::Dirwalk(args) => prepare_and_run("dirwalk", auto_verbose, None, move |_progress, out, err| {
            let repo = repository(Mode::Lenient)?;
            let options = args.walk_options(repo.dirwalk_options()?, format);
            core::repository::dirwalk::walk(repo, args.pathspec, out, err, options)
        }),
        Subcommands::Submodule(platform) => match platform
            .cmds
            .unwrap_or(crate::plumbing::options::submodule::Subcommands::List { dirty_suffix: None })
        {
            crate::plumbing::options::submodule::Subcommands::List { dirty_suffix } => {
                prepare_and_run("submodule-list", verbose, None, move |_progress, out, _err| {
                    core::repository::submodule::list(
                        repository(Mode::Lenient)?,
                        out,
                        format,
                        dirty_suffix.map(|suffix| suffix.unwrap_or_else(|| "dirty".to_string())),
                    )
                })
            }
            #[cfg(feature = "gitoxide-core-blocking-client")]
            crate::plumbing::options::submodule::Subcommands::Update {
                init,
                recursive,
                remote,
                paths,
            } => {
                if recursive || remote {
                    bail!(gix::error::unsupported(format!(
                        "submodule update does not support {}",
                        if recursive && remote {
                            "--recursive or --remote"
                        } else if recursive {
                            "--recursive"
                        } else {
                            "--remote"
                        }
                    )));
                }
                prepare_and_run("submodule-update", verbose, None, move |progress, _out, _err| {
                    core::repository::submodule::update(repository(Mode::Lenient)?, &paths, init, &config, progress)
                })
            }
        },
        #[cfg(feature = "gitoxide-core-tools-archive")]
        Subcommands::Archive(crate::plumbing::options::archive::Platform {
            format,
            prefix,
            compression_level,
            add_path,
            add_virtual_file,
            output_file,
            treeish,
        }) => prepare_and_run("archive", auto_verbose, None, move |progress, _out, _err| {
            if add_virtual_file.len() % 2 != 0 {
                bail!(
                    "Virtual files must be specified in pairs of two: slash/separated/path content, got {}",
                    add_virtual_file.join(", ")
                )
            }
            core::repository::archive::stream(
                repository(Mode::Lenient)?,
                &output_file,
                treeish.as_deref(),
                progress,
                core::repository::archive::Options {
                    add_paths: add_path,
                    prefix,
                    files: add_virtual_file
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| (c[0].clone(), c[1].clone()))
                        .collect(),
                    format: format.map(|f| match f {
                        crate::plumbing::options::archive::Format::Internal => {
                            gix::worktree::archive::Format::InternalTransientNonPersistable
                        }
                        crate::plumbing::options::archive::Format::Tar => gix::worktree::archive::Format::Tar,
                        crate::plumbing::options::archive::Format::TarGz => {
                            gix::worktree::archive::Format::TarGz { compression_level }
                        }
                        crate::plumbing::options::archive::Format::Zip => {
                            gix::worktree::archive::Format::Zip { compression_level }
                        }
                    }),
                },
            )
        }),
        Subcommands::Branch(platform) => match platform.cmd {
            branch::Subcommands::Create { name, start_point } => {
                prepare_and_run("branch-create", auto_verbose, None, move |_progress, _out, _err| {
                    core::repository::branch::create(repository(Mode::Strict)?, name.as_str(), start_point.as_str())
                })
            }
            branch::Subcommands::List { all } => {
                use core::repository::branch::list;

                let kind = if all { list::Kind::All } else { list::Kind::Local };
                let options = list::Options { kind };

                prepare_and_run("branch-list", auto_verbose, None, move |_progress, out, _err| {
                    core::repository::branch::list(repository(Mode::Lenient)?, out, format, options)
                })
            }
            branch::Subcommands::Delete { force, names } => {
                prepare_and_run("branch-delete", auto_verbose, None, move |_progress, out, err| {
                    core::repository::branch::delete(repository(Mode::Strict)?, &names, force, out, err)
                })
            }
            branch::Subcommands::ForceDelete { names } => {
                prepare_and_run("branch-delete", auto_verbose, None, move |_progress, out, err| {
                    core::repository::branch::delete(repository(Mode::Strict)?, &names, true, out, err)
                })
            }
            branch::Subcommands::Move { old, new } => {
                prepare_and_run("branch-move", auto_verbose, None, move |_progress, _out, _err| {
                    core::repository::branch::rename(repository(Mode::Strict)?, &old, &new)
                })
            }
        },
        #[cfg(feature = "gitoxide-core-tools-corpus")]
        Subcommands::Corpus(crate::plumbing::options::corpus::Platform { db, path, cmd }) => prepare_and_run(
            "corpus",
            auto_verbose,
            core::corpus::PROGRESS_RANGE,
            move |root_progress, _out, _err| {
                let mut engine = core::corpus::Engine::open_or_create(
                    db,
                    core::corpus::engine::State {
                        gitoxide_version: option_env!("GIX_VERSION")
                            .ok_or_raise(|| message("GIX_VERSION must be set in build-script"))?
                            .into(),
                        progress: root_progress,
                        trace,
                        trace_output,
                    },
                )?;
                match cmd {
                    crate::plumbing::options::corpus::SubCommands::Run {
                        dry_run,
                        repo_sql_suffix,
                        include_task,
                    } => engine.run(path, thread_limit, dry_run, repo_sql_suffix, include_task),
                    crate::plumbing::options::corpus::SubCommands::Refresh => engine.refresh(path),
                }
            },
        ),
        Subcommands::CommitGraph(cmd) => match cmd {
            commitgraph::Subcommands::List { long_hashes, spec } => {
                prepare_and_run("commitgraph-list", auto_verbose, None, move |_progress, out, _err| {
                    core::repository::commitgraph::list(repository(Mode::Lenient)?, spec, out, long_hashes, format)
                })
                .map(|_| ())
            }
            commitgraph::Subcommands::Verify { statistics } => {
                prepare_and_run("commitgraph-verify", auto_verbose, None, move |_progress, out, err| {
                    let output_statistics = if statistics { Some(format) } else { None };
                    core::repository::commitgraph::verify(
                        repository(Mode::Lenient)?,
                        core::repository::commitgraph::verify::Context {
                            err,
                            out,
                            output_statistics,
                        },
                    )
                })
                .map(|_| ())
            }
        },
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Clone(crate::plumbing::options::clone::Platform {
            handshake_info,
            bare,
            no_tags,
            ref_name,
            revision,
            remote,
            shallow,
            directory,
        }) => {
            let opts = core::repository::clone::Options {
                format,
                bare,
                handshake_info,
                no_tags,
                ref_name,
                revision,
                shallow: shallow.into(),
            };
            prepare_and_run(
                "clone",
                auto_verbose,
                core::repository::clone::PROGRESS_RANGE,
                move |progress, out, err| core::repository::clone(remote, directory, config, progress, out, err, opts),
            )
        }
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Fetch(crate::plumbing::options::fetch::Platform {
            dry_run,
            handshake_info,
            negotiation_info,
            open_negotiation_graph,
            remote,
            shallow,
            ref_spec,
        }) => {
            let opts = core::repository::fetch::Options {
                format,
                dry_run,
                remote,
                handshake_info,
                negotiation_info,
                open_negotiation_graph,
                shallow: shallow.into(),
                ref_specs: ref_spec,
            };
            prepare_and_run(
                "fetch",
                auto_verbose,
                core::repository::fetch::PROGRESS_RANGE,
                move |progress, out, mut err| {
                    let repo = repository(Mode::LenientWithGitInstallConfig)?;
                    let maintenance = (!dry_run).then(|| core::repository::maintenance::Store::from_repo(&repo));
                    core::repository::fetch(repo, progress, out, &mut err, opts)?;
                    if let Some(maintenance) = maintenance {
                        match maintenance.and_then(|store| store.after_fetch_with_notice()) {
                            Ok(Some(deferred)) => {
                                let _ = writeln!(err, "{deferred}");
                            }
                            Ok(None) => {}
                            Err(error) => {
                                let _ = writeln!(err, "warning: pack maintenance after fetch failed: {error}");
                            }
                        }
                    }
                    Ok(())
                },
            )
        }
        Subcommands::Maintenance { dry_run } => prepare_and_run("maintenance", verbose, None, move |_, out, _| {
            let repo = repository(Mode::Strict)?;
            let store = core::repository::maintenance::Store::from_repo(&repo)?;
            drop(repo);
            store.run(dry_run, out)
        }),
        #[cfg(feature = "gitoxide-core-blocking-client")]
        Subcommands::Push(p) => {
            let opts = core::repository::push::Options {
                format,
                all: p.all,
                mirror: p.mirror,
                delete: p.delete,
                tags: p.tags,
                follow_tags: p.follow_tags,
                dry_run: p.dry_run,
                porcelain: p.porcelain,
                force: p.force,
                force_with_lease: p.force_with_lease,
                force_if_includes: p.force_if_includes,
                ff_only: p.ff_only,
                atomic: p.atomic,
                prune: p.prune,
                set_upstream: p.set_upstream,
                progress: if p.progress {
                    Some(true)
                } else if p.no_progress {
                    Some(false)
                } else {
                    None
                },
                thin: if p.thin {
                    Some(true)
                } else if p.no_thin {
                    Some(false)
                } else {
                    None
                },
                no_verify: p.no_verify,
                receive_pack: p.receive_pack,
                signed_arg: p.signed,
                push_options: p.push_option,
                recurse_submodules_arg: p.recurse_submodules,
                ipv4: p.ipv4,
                ipv6: p.ipv6,
                repo: p.repo,
                remote: p.repository,
                ref_specs: p.refspec,
            };
            prepare_and_run(
                "push",
                auto_verbose && !p.quiet && std::io::stderr().is_terminal(),
                core::repository::push::PROGRESS_RANGE,
                move |progress, out, err| {
                    core::repository::push::push(
                        repository(Mode::LenientWithGitInstallConfig)?,
                        progress,
                        out,
                        err,
                        opts,
                    )
                    .map_err(anyhow_to_gix)
                },
            )
        }
        Subcommands::ConfigTree => {
            prepare_and_run("config-tree", false, None, move |_progress, _out, _err| show_progress())
        }
        Subcommands::Credential(cmd) => prepare_and_run("credential", false, None, move |_progress, _out, _err| {
            core::repository::credential(
                repository(Mode::StrictWithGitInstallConfig).ok(),
                match cmd {
                    credential::Subcommands::Fill => gix::credentials::program::main::Action::Get,
                    credential::Subcommands::Approve => gix::credentials::program::main::Action::Store,
                    credential::Subcommands::Reject => gix::credentials::program::main::Action::Erase,
                },
            )
        }),
        #[cfg(any(feature = "gitoxide-core-async-client", feature = "gitoxide-core-blocking-client"))]
        Subcommands::Remote(crate::plumbing::options::remote::Platform {
            name,
            cmd,
            handshake_info,
        }) => {
            use crate::plumbing::options::remote;
            match cmd {
                remote::Subcommands::Url { all, push } => {
                    prepare_and_run("remote-url", false, None, move |_progress, out, _err| {
                        core::repository::remote::url(
                            repository(Mode::LenientWithGitInstallConfig)?,
                            name.as_deref(),
                            if push {
                                gix::remote::Direction::Push
                            } else {
                                gix::remote::Direction::Fetch
                            },
                            all,
                            out,
                        )
                    })
                }
                remote::Subcommands::Refs | remote::Subcommands::RefMap { .. } => {
                    let kind = match cmd {
                        remote::Subcommands::Refs => core::repository::remote::refs::Kind::Remote,
                        remote::Subcommands::RefMap {
                            ref_spec,
                            show_unmapped_remote_refs,
                        } => core::repository::remote::refs::Kind::Tracking {
                            ref_specs: ref_spec,
                            show_unmapped_remote_refs,
                        },
                        remote::Subcommands::Url { .. } => unreachable!("handled above"),
                    };
                    let context = core::repository::remote::refs::Options {
                        name_or_url: name,
                        format,
                        handshake_info,
                    };
                    prepare_and_run(
                        "remote-refs",
                        auto_verbose,
                        core::repository::remote::refs::PROGRESS_RANGE,
                        move |progress, out, err| {
                            let res = core::repository::remote::refs(
                                repository(Mode::LenientWithGitInstallConfig)?,
                                kind,
                                progress,
                                out,
                                err,
                                context,
                            );
                            #[cfg(feature = "gitoxide-core-async-client")]
                            let res = futures_lite::future::block_on(res);
                            res
                        },
                    )
                }
            }
        }
        Subcommands::Config(config::Platform { filter, cmd }) => match cmd {
            Some(config::Subcommands::Show) | None => {
                prepare_and_run("config-show", verbose, None, move |_progress, out, _err| {
                    core::repository::config::show(
                        repository(Mode::LenientWithGitInstallConfig)?,
                        filter,
                        config,
                        format,
                        out,
                    )
                })
                .map(|_| ())
            }
            Some(config::Subcommands::List) => {
                prepare_and_run("config-list-files", verbose, None, move |_progress, out, _err| {
                    core::repository::config::list_files(
                        repository(Mode::LenientWithGitInstallConfig)?,
                        config,
                        format,
                        out,
                    )
                })
                .map(|_| ())
            }
            Some(config::Subcommands::Set { key, value }) => {
                prepare_and_run("config-set", verbose, None, move |_progress, _out, err| {
                    core::repository::config::set(
                        repository(Mode::LenientWithGitInstallConfig)?,
                        &key,
                        value.as_ref(),
                        err,
                    )
                })
                .map(|_| ())
            }
            Some(config::Subcommands::Unset { key }) => {
                prepare_and_run("config-unset", verbose, None, move |_progress, _out, err| {
                    core::repository::config::unset(repository(Mode::LenientWithGitInstallConfig)?, &key, err)
                })
                .map(|_| ())
            }
            Some(config::Subcommands::Fmt {
                in_place,
                in_file,
                out_file,
            }) => prepare_and_run("config-fmt", verbose, None, move |_progress, out, _err| {
                let repo = in_file
                    .is_none()
                    .then(|| repository(Mode::LenientWithGitInstallConfig))
                    .transpose()?;
                core::repository::config::fmt(repo, in_file, out_file, in_place, out)
            })
            .map(|_| ()),
        },
        Subcommands::Free(subcommands) => match subcommands {
            free::Subcommands::Discover => prepare_and_run("discover", verbose, None, move |_progress, out, _err| {
                core::discover(&repository_path, out)
            }),
            free::Subcommands::Trust { paths } => {
                prepare_and_run("trust", verbose, None, move |_progress, out, _err| {
                    core::trust(&paths, out)
                })
            }
            free::Subcommands::CommitGraph(cmd) => match cmd {
                free::commitgraph::Subcommands::Verify { path, statistics } => {
                    prepare_and_run("commitgraph-verify", auto_verbose, None, move |_progress, out, err| {
                        let output_statistics = if statistics { Some(format) } else { None };
                        core::commitgraph::verify(
                            path,
                            object_hash,
                            core::commitgraph::verify::Context {
                                err,
                                out,
                                output_statistics,
                            },
                        )
                    })
                    .map(|_| ())
                }
            },
            free::Subcommands::Index(free::index::Platform {
                object_hash,
                index_path,
                cmd,
            }) => match cmd {
                free::index::Subcommands::FromList {
                    force,
                    index_output_path,
                    skip_hash,
                    file,
                } => prepare_and_run("index-from-list", verbose, None, move |_progress, _out, _err| {
                    core::repository::index::from_list(file, index_output_path, force, object_hash, skip_hash)
                }),
                free::index::Subcommands::CheckoutExclusive {
                    directory,
                    empty_files,
                    repository,
                    keep_going,
                } => prepare_and_run("index-checkout", auto_verbose, None, move |progress, _out, err| {
                    core::index::checkout_exclusive(
                        index_path,
                        directory,
                        repository,
                        err,
                        progress,
                        &should_interrupt,
                        core::index::checkout_exclusive::Options {
                            index: core::index::Options { object_hash, format },
                            empty_files,
                            keep_going,
                            thread_limit,
                        },
                    )
                }),
                free::index::Subcommands::Info { no_details } => {
                    prepare_and_run("index-info", verbose, None, move |_progress, out, err| {
                        core::index::information(
                            index_path,
                            out,
                            err,
                            core::index::information::Options {
                                index: core::index::Options { object_hash, format },
                                extension_details: !no_details,
                            },
                        )
                    })
                }
                free::index::Subcommands::Verify => {
                    prepare_and_run("index-verify", auto_verbose, None, move |_progress, out, _err| {
                        core::index::verify(index_path, out, core::index::Options { object_hash, format })
                    })
                }
            },
            free::Subcommands::Mailmap {
                cmd: free::mailmap::Platform { path, cmd },
            } => match cmd {
                free::mailmap::Subcommands::Verify => prepare_and_run(
                    "mailmap-verify",
                    auto_verbose,
                    core::mailmap::PROGRESS_RANGE,
                    move |_progress, out, _err| core::mailmap::verify(path, format, out),
                ),
            },
            #[cfg(feature = "gitoxide-core-blocking-client")]
            free::Subcommands::Remote(subcommands) => match subcommands {
                free::remote::Subcommands::Refs {
                    protocol,
                    refs_directory,
                    write_reflog,
                    url,
                } => prepare_and_run(
                    "remote-refs",
                    verbose,
                    core::remote::PROGRESS_RANGE,
                    move |progress, out, _err| {
                        core::remote::refs(
                            protocol,
                            &url,
                            refs_directory,
                            progress,
                            core::remote::Context {
                                format,
                                out,
                                object_hash,
                                write_reflog,
                            },
                        )
                    },
                ),
            },
            free::Subcommands::Pack(subcommands) => match subcommands {
                free::pack::Subcommands::Create {
                    repository,
                    expansion,
                    thin,
                    statistics,
                    nondeterministic_count,
                    tips,
                    pack_cache_size_mb,
                    counting_threads,
                    object_cache_size_mb,
                    output_directory,
                } => {
                    let has_tips = !tips.is_empty();
                    prepare_and_run(
                        "pack-create",
                        verbose,
                        core::pack::create::PROGRESS_RANGE,
                        move |progress, out, _err| {
                            let input = if has_tips { None } else { stdin_or_bail()?.into() };
                            let repository = repository.unwrap_or_else(|| PathBuf::from("."));
                            let context = core::pack::create::Context {
                                thread_limit,
                                thin,
                                nondeterministic_thread_count: nondeterministic_count.then_some(counting_threads),
                                pack_cache_size_in_bytes: pack_cache_size_mb.unwrap_or(0) * 1_000_000,
                                object_cache_size_in_bytes: object_cache_size_mb.unwrap_or(0) * 1_000_000,
                                statistics: if statistics { Some(format) } else { None },
                                out,
                                expansion: expansion.unwrap_or(if has_tips {
                                    core::pack::create::ObjectExpansion::TreeTraversal
                                } else {
                                    core::pack::create::ObjectExpansion::None
                                }),
                            };
                            core::pack::create(repository, tips, input, output_directory, progress, context)
                        },
                    )
                }
                #[cfg(any(feature = "gitoxide-core-blocking-client", feature = "gitoxide-core-async-client"))]
                free::pack::Subcommands::Receive {
                    protocol,
                    url,
                    directory,
                    refs,
                    refs_directory,
                } => prepare_and_run(
                    "pack-receive",
                    verbose,
                    core::pack::receive::PROGRESS_RANGE,
                    move |progress, out, _err| {
                        let res = core::pack::receive(
                            protocol,
                            &url,
                            directory,
                            refs_directory,
                            refs.into_iter().map(Into::into).collect(),
                            progress,
                            core::pack::receive::Context {
                                thread_limit,
                                format,
                                should_interrupt: &should_interrupt,
                                out,
                                object_hash,
                            },
                        );
                        #[cfg(feature = "gitoxide-core-async-client")]
                        let res = futures_lite::future::block_on(res);
                        res
                    },
                ),
                free::pack::Subcommands::Explode {
                    check,
                    sink_compress,
                    delete_pack,
                    pack_path,
                    object_path,
                    verify,
                } => prepare_and_run("pack-explode", auto_verbose, None, move |progress, _out, _err| {
                    core::pack::explode::pack_or_pack_index(
                        pack_path,
                        object_path,
                        check,
                        progress,
                        core::pack::explode::Context {
                            thread_limit,
                            delete_pack,
                            sink_compress,
                            verify,
                            should_interrupt: Some(&should_interrupt),
                            object_hash,
                        },
                    )
                }),
                free::pack::Subcommands::Verify {
                    args:
                        free::pack::VerifyOptions {
                            algorithm,
                            decode,
                            re_encode,
                            statistics,
                        },
                    path,
                } => prepare_and_run(
                    "pack-verify",
                    auto_verbose,
                    verify::PROGRESS_RANGE,
                    move |progress, out, err| {
                        let mode = verify_mode(decode, re_encode);
                        let output_statistics = if statistics { Some(format) } else { None };
                        let decode_limits = gix::config::tree::gitoxide::Objects::decode_limits_from_overrides(
                            repo_trust.map_or(gix::sec::Trust::Reduced, super::options::Trust::level),
                            &config,
                        )?;
                        verify::pack_or_pack_index(
                            path,
                            progress,
                            verify::Context {
                                output_statistics,
                                out,
                                err,
                                thread_limit,
                                mode,
                                algorithm,
                                should_interrupt: &should_interrupt,
                                object_hash,
                            },
                            decode_limits,
                        )
                    },
                )
                .map(|_| ()),
                free::pack::Subcommands::MultiIndex(free::pack::multi_index::Platform { multi_index_path, cmd }) => {
                    match cmd {
                        free::pack::multi_index::Subcommands::Entries => prepare_and_run(
                            "pack-multi-index-entries",
                            verbose,
                            core::pack::multi_index::PROGRESS_RANGE,
                            move |_progress, out, _err| core::pack::multi_index::entries(multi_index_path, format, out),
                        ),
                        free::pack::multi_index::Subcommands::Info => prepare_and_run(
                            "pack-multi-index-info",
                            verbose,
                            core::pack::multi_index::PROGRESS_RANGE,
                            move |_progress, out, err| {
                                core::pack::multi_index::info(multi_index_path, format, out, err)
                            },
                        ),
                        free::pack::multi_index::Subcommands::Verify => prepare_and_run(
                            "pack-multi-index-verify",
                            auto_verbose,
                            core::pack::multi_index::PROGRESS_RANGE,
                            move |progress, _out, _err| {
                                core::pack::multi_index::verify(multi_index_path, progress, &should_interrupt)
                            },
                        ),
                        free::pack::multi_index::Subcommands::Create { index_paths } => prepare_and_run(
                            "pack-multi-index-create",
                            verbose,
                            core::pack::multi_index::PROGRESS_RANGE,
                            move |progress, _out, _err| {
                                let repo = (multi_index_path
                                    == std::path::Path::new(".git/objects/pack/multi-pack-index"))
                                .then(|| repository(Mode::Lenient));
                                let shared_repository_permissions = match repo {
                                    Some(Ok(repo)) => {
                                        let repository_index =
                                            repo.objects.store_ref().path().join("pack/multi-pack-index");
                                        if gix::path::realpath(&multi_index_path)?
                                            == gix::path::realpath(repository_index)?
                                        {
                                            repo.refs.shared_repository_permissions
                                        } else {
                                            gix::fs::SharedPermissions::Umask
                                        }
                                    }
                                    Some(Err(err)) if !err.is_not_found() => return Err(err),
                                    _ => gix::fs::SharedPermissions::Umask,
                                };
                                core::pack::multi_index::create(
                                    index_paths,
                                    multi_index_path,
                                    progress,
                                    &should_interrupt,
                                    object_hash,
                                    shared_repository_permissions,
                                )
                            },
                        ),
                    }
                }
                free::pack::Subcommands::Index(subcommands) => match subcommands {
                    free::pack::index::Subcommands::Create {
                        iteration_mode,
                        pack_path,
                        directory,
                    } => prepare_and_run(
                        "pack-index-create",
                        verbose,
                        core::pack::index::PROGRESS_RANGE,
                        move |progress, out, _err| {
                            use gitoxide_core::pack::index::PathOrRead;
                            let input = if let Some(path) = pack_path {
                                PathOrRead::Path(path)
                            } else {
                                if std::io::stdin().is_terminal() {
                                    bail!(
                                        "Refusing to read from standard input as no path is given, but it's a terminal."
                                    )
                                }
                                PathOrRead::Read(Box::new(stdin()))
                            };
                            core::pack::index::from_pack(
                                input,
                                directory,
                                progress,
                                core::pack::index::Context {
                                    thread_limit,
                                    iteration_mode,
                                    format,
                                    out,
                                    object_hash,
                                    should_interrupt,
                                },
                            )
                        },
                    ),
                },
            },
        },
        Subcommands::Verify {
            args:
                free::pack::VerifyOptions {
                    statistics,
                    algorithm,
                    decode,
                    re_encode,
                },
        } => prepare_and_run(
            "verify",
            auto_verbose,
            core::repository::verify::PROGRESS_RANGE,
            move |progress, out, _err| {
                core::repository::verify::integrity(
                    repository(Mode::Strict)?,
                    out,
                    progress,
                    &should_interrupt,
                    core::repository::verify::Context {
                        output_statistics: statistics.then_some(format),
                        algorithm,
                        verify_mode: verify_mode(decode, re_encode),
                        thread_limit,
                    },
                )
            },
        ),
        Subcommands::Revision(cmd) => match cmd {
            revision::Subcommands::List {
                spec,
                svg,
                limit,
                long_hashes,
                all,
                objects,
            } => prepare_and_run(
                "revision-list",
                // The progress renderer buffers stdout, which can be large in object mode.
                auto_verbose && !objects,
                core::repository::revision::list::PROGRESS_RANGE,
                move |progress, out, _err| {
                    use gix::config::tree::{Core, gitoxide};

                    let mut repo = repository(Mode::Lenient)?;
                    let config = repo.config_snapshot();
                    if [
                        Core::DELTA_BASE_CACHE_LIMIT,
                        gitoxide::Core::DEFAULT_PACK_CACHE_MEMORY_LIMIT,
                    ]
                    .into_iter()
                    .all(|key| config.string_implicit(key).is_none())
                    {
                        let mut config = repo.config_snapshot_mut();
                        config.append_config(["core.deltaBaseCacheLimit=4m"], gix::config::Source::Api)?;
                        config.commit()?;
                    }
                    core::repository::revision::list(
                        repo,
                        progress,
                        out,
                        core::repository::revision::list::Context {
                            limit,
                            spec,
                            format,
                            long_hashes,
                            all,
                            text: match (objects, svg) {
                                (true, _) => core::repository::revision::list::Format::Objects,
                                (false, Some(path)) => core::repository::revision::list::Format::Svg { path },
                                (false, None) => core::repository::revision::list::Format::Text,
                            },
                        },
                    )
                },
            ),
            revision::Subcommands::PreviousBranches => prepare_and_run(
                "revision-previousbranches",
                verbose,
                None,
                move |_progress, out, _err| {
                    core::repository::revision::previous_branches(repository(Mode::Lenient)?, out, format)
                },
            ),
            revision::Subcommands::Explain { spec } => {
                prepare_and_run("revision-explain", verbose, None, move |_progress, out, _err| {
                    core::repository::revision::explain(spec, out)
                })
            }
            revision::Subcommands::Resolve {
                specs,
                explain,
                cat_file,
                tree_mode,
                reference,
                blob_format,
            } => prepare_and_run("revision-parse", verbose, None, move |_progress, out, _err| {
                core::repository::revision::resolve(
                    repository(Mode::Strict)?,
                    specs,
                    out,
                    core::repository::revision::resolve::Options {
                        format,
                        explain,
                        cat_file,
                        show_reference: reference,
                        tree_mode: match tree_mode {
                            revision::resolve::TreeMode::Raw => core::repository::revision::resolve::TreeMode::Raw,
                            revision::resolve::TreeMode::Pretty => {
                                core::repository::revision::resolve::TreeMode::Pretty
                            }
                        },
                        blob_format: match blob_format {
                            revision::resolve::BlobFormat::Git => core::repository::revision::resolve::BlobFormat::Git,
                            revision::resolve::BlobFormat::Worktree => {
                                core::repository::revision::resolve::BlobFormat::Worktree
                            }
                            revision::resolve::BlobFormat::Diff => {
                                core::repository::revision::resolve::BlobFormat::Diff
                            }
                            revision::resolve::BlobFormat::DiffOrGit => {
                                core::repository::revision::resolve::BlobFormat::DiffOrGit
                            }
                        },
                    },
                )
            }),
        },
        Subcommands::RevParse(crate::plumbing::options::git_spellings::RevParse { args }) => {
            prepare_and_run("rev-parse", verbose, None, move |_progress, out, err| {
                let repo = match repository(Mode::Lenient) {
                    Ok(repo) => repo,
                    Err(discovery) => {
                        let cwd = std::env::current_dir().unwrap_or_default();
                        return Err(core::repository::git_spellings::rev_parse::outside_work_tree(
                            &args, &cwd, &mut *err,
                        )
                        .unwrap_or(discovery));
                    }
                };
                core::repository::git_spellings::rev_parse::rev_parse(repo, args, out, err)
            })
        }
        Subcommands::ForEachRef(crate::plumbing::options::git_spellings::ForEachRef {
            format: ref_format,
            sort,
            patterns,
        }) => prepare_and_run("for-each-ref", verbose, None, move |_progress, out, _err| {
            core::repository::git_spellings::for_each_ref::for_each_ref(
                repository(Mode::Lenient)?,
                out,
                core::repository::git_spellings::for_each_ref::Options {
                    format: ref_format,
                    sort,
                    patterns,
                },
            )
        }),
        #[cfg(any(feature = "gitoxide-core-async-client", feature = "gitoxide-core-blocking-client"))]
        Subcommands::LsRemote(crate::plumbing::options::git_spellings::LsRemote {
            help: _,
            heads,
            tags,
            refs,
            exit_code,
            quiet,
            remote,
            patterns,
        }) => prepare_and_run(
            "ls-remote",
            verbose,
            core::repository::remote::refs::PROGRESS_RANGE,
            move |progress, out, err| {
                let res = core::repository::git_spellings::ls_remote::ls_remote(
                    repository(Mode::LenientWithGitInstallConfig)?,
                    progress,
                    out,
                    err,
                    core::repository::git_spellings::ls_remote::Options {
                        remote,
                        patterns,
                        heads,
                        tags,
                        refs,
                        exit_code,
                        quiet,
                    },
                );
                #[cfg(feature = "gitoxide-core-async-client")]
                let res = futures_lite::future::block_on(res);
                res
            },
        ),
        Subcommands::CheckRefFormat(crate::plumbing::options::git_spellings::CheckRefFormat {
            allow_onelevel,
            refname,
        }) => core::repository::git_spellings::check_ref_format::check(refname.as_ref(), allow_onelevel),
        Subcommands::RevList(crate::plumbing::options::git_spellings::RevList {
            count,
            left_right,
            revs,
        }) => prepare_and_run("rev-list", verbose, None, move |_progress, out, err| {
            core::repository::git_spellings::rev_list::rev_list(
                repository(Mode::Lenient)?,
                revs,
                out,
                err,
                core::repository::git_spellings::rev_list::Options { count, left_right },
            )
        }),
        Subcommands::Cat { revspec } => prepare_and_run("cat", verbose, None, move |_progress, out, _err| {
            core::repository::cat(repository(Mode::Lenient)?, &revspec, out)
        }),
        Subcommands::CatFile(crate::plumbing::options::git_spellings::CatFile { flags, object }) => {
            prepare_and_run("cat-file", verbose, None, move |_progress, out, err| {
                use core::repository::git_spellings::cat_file::Mode as CatMode;
                let mode = if flags.pretty {
                    CatMode::Pretty
                } else if flags.kind {
                    CatMode::Kind
                } else if flags.size {
                    CatMode::Size
                } else {
                    debug_assert!(flags.exists, "clap requires a cat-file mode");
                    CatMode::Exists
                };
                core::repository::git_spellings::cat_file::run(
                    &repository(Mode::Strict)?,
                    object.as_ref(),
                    mode,
                    out,
                    err,
                )
            })
        }
        Subcommands::LsTree {
            treeish,
            recursive,
            name_only,
            nul,
            paths,
        } => prepare_and_run("ls-tree", verbose, None, move |_progress, out, err| {
            core::repository::tree::ls_tree(
                &repository(Mode::Strict)?,
                treeish.as_ref(),
                &paths,
                core::repository::tree::LsTreeOptions {
                    recursive,
                    name_only,
                    nul,
                },
                out,
                err,
            )
        }),
        Subcommands::Notes(crate::plumbing::options::notes::Platform {
            reference,
            command: crate::plumbing::options::notes::Subcommand::Show { object },
        }) => prepare_and_run("notes show", false, None, move |_progress, out, err| {
            super::notes::show(&repository(Mode::Lenient)?, reference, object.as_ref(), out, err)
        }),
        Subcommands::Commit(platform) => match platform.cmd {
            None => prepare_and_run("commit", auto_verbose, None, move |_progress, out, _err| {
                core::repository::commit::create(
                    repository(Mode::Lenient)?,
                    out,
                    core::repository::commit::CreateOptions {
                        message: platform.message,
                        allow_empty: platform.allow_empty,
                        allow_empty_message: platform.allow_empty_message,
                        file: platform.file,
                        cleanup: platform.cleanup,
                        no_verify: platform.no_verify,
                        amend: platform.amend,
                        no_edit: platform.no_edit,
                        ..Default::default()
                    },
                )
                .map_err(anyhow_to_gix)
            }),
            Some(commit::Subcommands::Verify { rev_spec }) => {
                prepare_and_run("commit-verify", auto_verbose, None, move |_progress, _out, _err| {
                    core::repository::commit::verify(repository(Mode::Lenient)?, rev_spec.as_deref())
                })
            }
            Some(commit::Subcommands::Sign { rev_spec }) => {
                prepare_and_run("commit-sign", auto_verbose, None, move |_progress, out, _err| {
                    core::repository::commit::sign(repository(Mode::Lenient)?, rev_spec.as_deref(), out)
                })
            }
            Some(commit::Subcommands::Describe {
                annotated_tags,
                all_refs,
                first_parent,
                always,
                long,
                statistics,
                max_candidates,
                rev_spec,
                dirty_suffix,
            }) => prepare_and_run("commit-describe", verbose, None, move |_progress, out, err| {
                core::repository::commit::describe(
                    repository(Mode::Strict)?,
                    rev_spec.as_deref(),
                    out,
                    err,
                    core::repository::commit::describe::Options {
                        all_tags: !annotated_tags,
                        all_refs,
                        long_format: long,
                        first_parent,
                        statistics,
                        max_candidates,
                        always,
                        dirty_suffix: dirty_suffix.map(|suffix| suffix.unwrap_or_else(|| "dirty".to_string())),
                    },
                )
            }),
        },
        Subcommands::Tag(platform) => match platform {
            tag::Platform {
                cmds: Some(tag::Subcommands::Delete { names }),
                ..
            } => prepare_and_run("tag-delete", auto_verbose, None, move |_progress, out, _err| {
                core::repository::tag::delete(repository(Mode::Strict)?, &names, out)
            }),
            tag::Platform {
                cmds: None,
                name: Some(name),
                commit_ish,
                annotate,
                message,
                force,
            } => prepare_and_run("tag-create", auto_verbose, None, move |_progress, out, _err| {
                core::repository::tag::create(
                    repository(Mode::Strict)?,
                    core::repository::tag::create::Options {
                        name,
                        target: commit_ish.unwrap_or_else(|| "HEAD".into()),
                        annotate,
                        message,
                        force,
                    },
                    out,
                )
            }),
            tag::Platform {
                cmds: Some(tag::Subcommands::List) | None,
                ..
            } => prepare_and_run("tag-list", auto_verbose, None, move |_progress, out, _err| {
                core::repository::tag::list(repository(Mode::Lenient)?, out, format)
            }),
        },
        Subcommands::Tree(cmd) => match cmd {
            tree::Subcommands::Entries {
                treeish,
                recursive,
                extended,
            } => prepare_and_run("tree-entries", verbose, None, move |_progress, out, _err| {
                core::repository::tree::entries(
                    repository(Mode::Strict)?,
                    treeish.as_deref(),
                    recursive,
                    extended,
                    format,
                    out,
                )
            }),
            tree::Subcommands::Info { treeish, extended } => {
                prepare_and_run("tree-info", verbose, None, move |_progress, out, err| {
                    core::repository::tree::info(
                        repository(Mode::Strict)?,
                        treeish.as_deref(),
                        extended,
                        format,
                        out,
                        err,
                    )
                })
            }
        },
        Subcommands::Odb(cmd) => match cmd {
            odb::Subcommands::Stats { extra_header_lookup } => prepare_and_run(
                "odb-stats",
                auto_verbose,
                core::repository::odb::statistics::PROGRESS_RANGE,
                move |progress, out, err| {
                    core::repository::odb::statistics(
                        repository(Mode::Strict)?,
                        progress,
                        out,
                        err,
                        core::repository::odb::statistics::Options {
                            format,
                            thread_limit,
                            extra_header_lookup,
                        },
                    )
                },
            ),
            odb::Subcommands::Entries => prepare_and_run("odb-entries", verbose, None, move |_progress, out, _err| {
                core::repository::odb::entries(repository(Mode::Strict)?, format, out)
            }),
            odb::Subcommands::Info => prepare_and_run("odb-info", verbose, None, move |_progress, out, err| {
                core::repository::odb::info(repository(Mode::Strict)?, format, out, err)
            }),
        },
        Subcommands::Fsck(fsck::Platform { spec }) => {
            prepare_and_run("fsck", auto_verbose, None, move |_progress, out, _err| {
                core::repository::fsck(repository(Mode::Strict)?, spec, out)
            })
        }
        Subcommands::Mailmap(cmd) => match cmd {
            mailmap::Subcommands::Entries => {
                prepare_and_run("mailmap-entries", verbose, None, move |_progress, out, err| {
                    core::repository::mailmap::entries(repository(Mode::Lenient)?, format, out, err)
                })
            }
            mailmap::Subcommands::Check { contacts } => {
                prepare_and_run("mailmap-check", verbose, None, move |_progress, out, err| {
                    core::repository::mailmap::check(repository(Mode::Lenient)?, format, contacts, out, err)
                })
            }
        },
        Subcommands::Attributes(cmd) => match cmd {
            attributes::Subcommands::Query { statistics, pathspec } => {
                prepare_and_run("attributes-query", verbose, None, move |_progress, out, err| {
                    let repo = repository(Mode::Strict)?;
                    let pathspecs = if pathspec.is_empty() {
                        PathsOrPatterns::Paths(Box::new(
                            stdin_or_bail()?.byte_lines().map(|line| line.map(BString::from)),
                        ))
                    } else {
                        PathsOrPatterns::Patterns(pathspec)
                    };
                    core::repository::attributes::query(
                        repo,
                        pathspecs,
                        out,
                        err,
                        core::repository::attributes::query::Options { format, statistics },
                    )
                })
            }
            attributes::Subcommands::ValidateBaseline { statistics, no_ignore } => prepare_and_run(
                "attributes-validate-baseline",
                auto_verbose,
                None,
                move |progress, out, err| {
                    core::repository::attributes::validate_baseline(
                        repository(Mode::StrictWithGitInstallConfig)?,
                        stdin_or_bail()
                            .ok()
                            .map(|stdin| stdin.byte_lines().map(|line| line.map(gix::bstr::BString::from))),
                        progress,
                        out,
                        err,
                        core::repository::attributes::validate_baseline::Options {
                            format,
                            statistics,
                            ignore: !no_ignore,
                        },
                    )
                },
            ),
        },
        Subcommands::Exclude(cmd) => match cmd {
            exclude::Subcommands::Query {
                statistics,
                patterns,
                paths,
                show_ignore_patterns,
            } => prepare_and_run("exclude-query", verbose, None, move |_progress, out, err| {
                let repo = repository(Mode::Strict)?;
                let paths = if paths.is_empty() {
                    PathsOrPatterns::Paths(Box::new(
                        stdin_or_bail()?.byte_lines().map(|line| line.map(BString::from)),
                    ))
                } else {
                    PathsOrPatterns::Patterns(paths)
                };
                core::repository::exclude::query(
                    repo,
                    paths,
                    out,
                    err,
                    core::repository::exclude::query::Options {
                        format,
                        show_ignore_patterns,
                        overrides: patterns,
                        statistics,
                    },
                )
            }),
        },
        Subcommands::Index(cmd) => match cmd {
            index::Subcommands::Entries {
                format: entry_format,
                no_attributes,
                attributes_from_index,
                statistics,
                recurse_submodules,
                pathspec,
            } => prepare_and_run("index-entries", verbose, None, move |_progress, out, err| {
                core::repository::index::entries(
                    repository(Mode::Lenient)?,
                    pathspec,
                    out,
                    err,
                    core::repository::index::entries::Options {
                        format,
                        simple: match entry_format {
                            index::entries::Format::Simple => true,
                            index::entries::Format::Rich => false,
                        },
                        attributes: if no_attributes {
                            None
                        } else {
                            Some(if attributes_from_index {
                                core::repository::index::entries::Attributes::Index
                            } else {
                                core::repository::index::entries::Attributes::WorktreeAndIndex
                            })
                        },
                        recurse_submodules,
                        statistics,
                    },
                )
            }),
            index::Subcommands::FromTree {
                force,
                index_output_path,
                skip_hash,
                spec,
            } => prepare_and_run("index-from-tree", verbose, None, move |_progress, _out, _err| {
                core::repository::index::from_tree(repository(Mode::Strict)?, spec, index_output_path, force, skip_hash)
            }),
        },
        Subcommands::Blame {
            statistics,
            file,
            ranges,
            since,
        } => prepare_and_run("blame", verbose, None, move |_progress, out, err| {
            let repo = repository(Mode::Lenient)?;
            let diff_algorithm = repo.diff_algorithm()?;

            core::repository::blame::blame_file(
                repo,
                &file,
                gix::blame::Options {
                    diff_algorithm,
                    ranges: gix::blame::BlameRanges::from_one_based_inclusive_ranges(ranges)?,
                    since,
                    rewrites: Some(gix::diff::Rewrites::default()),
                    debug_track_path: false,
                },
                out,
                statistics.then_some(err),
            )
        }),
        Subcommands::Completions { shell, out_dir } => {
            prepare_and_run("completions", false, None, move |_progress, out, _err| {
                let mut app = command;

                let shell = shell
                    .or_else(clap_complete::Shell::from_env)
                    .ok_or_raise(|| message("The shell could not be derived from the environment"))?;

                let bin_name = app.get_name().to_owned();
                if let Some(out_dir) = out_dir {
                    clap_complete::generate_to(shell, &mut app, bin_name, &out_dir).or_error()?;
                } else {
                    clap_complete::generate(shell, &mut app, bin_name, out);
                }
                Ok(())
            })
        }
    }?;
    Ok(())
}

fn stdin_or_bail() -> Result<std::io::BufReader<std::io::Stdin>> {
    if std::io::stdin().is_terminal() {
        bail!("Refusing to read from standard input while a terminal is connected")
    }
    Ok(BufReader::new(stdin()))
}

fn verify_mode(decode: bool, re_encode: bool) -> verify::Mode {
    match (decode, re_encode) {
        (true, false) => verify::Mode::HashCrc32Decode,
        (_, true) => verify::Mode::HashCrc32DecodeEncode,
        (false, false) => verify::Mode::HashCrc32,
    }
}

pub(super) fn anyhow_to_gix(error: anyhow::Error) -> gix::error::Error {
    match error.downcast::<core::repository::feedback::FeedbackRefusal>() {
        Ok(refusal) => gix::error::Error::from_error(refusal),
        Err(error) => gix::error::Error::from_boxed(error.into_boxed_dyn_error()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notification_and_monitor_arguments_are_available() -> gix::error::TestResult {
        use clap::Parser;

        for arguments in [
            vec!["gix", "notify"],
            vec![
                "gix",
                "notify",
                "directory",
                "another",
                "--non-recursive",
                "--max-events",
                "1",
                "--batch-events",
                "1",
                "--root-check-ms",
                "0",
            ],
            vec![
                "gix",
                "-r",
                "repository",
                "watch",
                "--worktree-coverage",
                "all",
                "--poll-ms",
                "10",
            ],
            vec!["gix", "fsmonitor", "start", "--idle-timeout", "3"],
            vec!["gix", "fsmonitor", "hook", "2", "token", "--idle-timeout", "3"],
            vec!["gix", "fsmonitor", "query", "-opaque-token"],
        ] {
            Args::try_parse_from(arguments)?;
        }
        for arguments in [
            vec!["gix", "notify", "--max-events", "0"],
            vec!["gix", "notify", "--max-bytes", "0"],
            vec!["gix", "notify", "--batch-events", "0"],
            vec!["gix", "notify", "--batch-bytes", "0"],
            vec!["gix", "watch", "--all-worktrees", "--no-metadata"],
            vec!["gix", "watch", "--retry-ms", "0"],
            vec!["gix", "watch", "--poll-ms", "0"],
            vec!["gix", "fsmonitor", "hook", "1", "token"],
            vec!["gix", "fsmonitor", "status", "--idle-timeout", "3"],
        ] {
            assert!(
                Args::try_parse_from(&arguments).is_err(),
                "invalid coverage, scheduling, or protocol arguments are rejected: {arguments:?}"
            );
        }
        Ok(())
    }
    use super::*;

    #[test]
    fn watch_arguments_configure_application_paths_and_worktree_selection() -> gix::error::TestResult {
        use clap::Parser;
        use gix::notify::{Changes, Scope};

        let args = Args::try_parse_from([
            "gix",
            "watch",
            "--all-worktrees",
            "--worktree-filter",
            "repo/.git/worktrees/one",
            "--worktree-filter",
            "repo/.git/worktrees/two",
            "--additional-path",
            "application/state",
            "--additional-path",
            "application/events",
        ])?;
        let Subcommands::Watch(platform) = args.cmd else {
            panic!("watch arguments select the repository monitor")
        };
        let (options, _) = platform.into_options()?;
        assert_eq!(
            options.worktree_filter,
            Some(vec!["repo/.git/worktrees/one".into(), "repo/.git/worktrees/two".into()]),
            "private Git directories filter native coverage"
        );
        assert_eq!(
            options
                .additional_paths
                .iter()
                .map(|path| path.path.as_path())
                .collect::<Vec<_>>(),
            [
                std::path::Path::new("application/state"),
                std::path::Path::new("application/events")
            ],
            "every application path reaches the monitor"
        );
        for path in options.additional_paths {
            assert_eq!(
                path.changes,
                Changes {
                    references: true,
                    index: true,
                    configuration: true,
                    ignores: true,
                    attributes: true,
                    operations: true,
                    layout: true,
                    worktree: Some(Scope::All)
                },
                "application changes conservatively invalidate every cache"
            );
        }
        assert!(
            Args::try_parse_from(["gix", "watch", "--worktree-filter", "repo/.git/worktrees/one"]).is_err(),
            "worktree filtering requires linked-worktree coverage"
        );
        Ok(())
    }

    #[test]
    fn amend_message_options() {
        use clap::Parser;
        for args in [
            vec!["brit", "commit", "--amend", "--no-edit"],
            vec!["brit", "commit", "--amend", "-m", ""],
            vec!["brit", "commit", "--amend", "-F", "-"],
        ] {
            assert!(Args::try_parse_from(&args).is_ok(), "valid amendment options: {args:?}");
        }
        for args in [
            vec!["brit", "commit", "--no-edit"],
            vec!["brit", "commit", "--amend", "--no-edit", "-m", "replacement"],
            vec!["brit", "commit", "--amend", "--no-edit", "-F", "message.txt"],
        ] {
            assert!(
                Args::try_parse_from(&args).is_err(),
                "invalid amendment options: {args:?}"
            );
        }
    }

    #[test]
    fn clap() {
        use clap::{CommandFactory, Parser};

        Args::command().debug_assert();
        for flag in ["--progress", "--progress-keep-open"] {
            assert!(
                Args::try_parse_from(["gix", flag, "env"]).is_err(),
                "removed option {flag} stays unavailable"
            );
        }
    }

    #[test]
    #[cfg(feature = "tix")]
    fn tix_aliases_are_visible_and_route_to_tix() -> gix::error::TestResult {
        use clap::{CommandFactory, Parser};

        let command = Args::command();
        let tix = command.find_subcommand("tix").expect("tix is registered");
        assert_eq!(
            tix.get_visible_aliases().collect::<Vec<_>>(),
            ["tui", "interactive", "i"],
            "all aliases are shown in help"
        );
        for name in ["tix", "tui", "interactive", "i"] {
            let args = Args::try_parse_from(["gix", name])?;
            assert!(
                matches!(args.cmd, Subcommands::Tix(_)),
                "{name} routes to the tix command"
            );
        }

        #[cfg(feature = "tracing")]
        {
            let args = Args::try_parse_from(["gix", "-tt", "tix"])?;
            assert_eq!(args.tracing.trace, 2);
            assert_eq!(
                Args::try_parse_from(["gix", "tix", "-t"])
                    .expect_err("embedded tix does not repeat the trace flag")
                    .kind(),
                clap::error::ErrorKind::UnknownArgument
            );
        }

        for arguments in [
            vec!["gix", "tix", "-x", "main", "--hide", "tag", "topic"],
            vec!["gix", "tix", "amend"],
            vec!["gix", "tix", "spill"],
        ] {
            assert!(
                matches!(Args::try_parse_from(arguments)?.cmd, Subcommands::Tix(_)),
                "the complete tix command is delegated"
            );
        }
        for (arguments, requires_repository) in [
            (vec!["gix", "tix", "worktrunk"], true),
            (vec!["gix", "tix", "worktrunk", "shell-init", "bash"], false),
        ] {
            let Subcommands::Tix(command) = Args::try_parse_from(arguments)?.cmd else {
                panic!("worktrunk routes to the tix command")
            };
            assert_eq!(
                command.requires_repository(),
                requires_repository,
                "repository discovery is required exactly when the worktrunk command needs it"
            );
        }
        assert_eq!(
            Args::try_parse_from(["gix", "tix", "--screen", "half"])
                .expect_err("screen selection is no longer supported")
                .kind(),
            clap::error::ErrorKind::UnknownArgument,
            "alternate-screen operation has no command-line mode"
        );
        for help in ["-h", "--help"] {
            assert_eq!(
                Args::try_parse_from(["gix", "tix", help])
                    .expect_err("help exits through clap")
                    .kind(),
                clap::error::ErrorKind::DisplayHelp,
                "embedded tix supports {help}"
            );
        }
        Ok(())
    }
}
