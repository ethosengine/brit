//! Local repository founding and the explicitly selected Git initialization contract.
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

use anyhow::{bail, ensure, Context, Result};
use brit_epr::{
    elohim::repository::{Founding, GitCommit},
    engine::signing::AgentKey,
    BritCid, LocalObjectStore,
};
use gix::bstr::ByteSlice;

#[derive(clap::Args)]
pub(crate) struct Options {
    /// Checkout directory, created if needed.
    #[arg(default_value = ".")]
    directory: PathBuf,
    /// Existing steward signing key for native founding.
    #[arg(long)]
    key: Option<PathBuf>,
    /// Local content-addressed store for the founding record.
    #[arg(long)]
    store: Option<PathBuf>,
    /// Initialize a bare Git repository (Git compatibility only).
    #[arg(long)]
    bare: bool,
    /// Select the initial branch in Git compatibility mode.
    #[arg(short = 'b', long)]
    initial_branch: Option<String>,
}

pub(crate) fn run(options: Options, compat: bool) -> Result<()> {
    if compat {
        ensure!(
            options.key.is_none() && options.store.is_none(),
            "--key and --store apply only to native founding"
        );
        return git_init(&options.directory, options.bare, options.initial_branch.as_deref());
    }
    ensure!(
        !options.bare && options.initial_branch.is_none(),
        "--bare and --initial-branch require brit --compat=git init"
    );
    let key = options.key.context("native init needs --key <existing steward key>")?;
    let store = options
        .store
        .context("native init needs --store <founding object store>")?;
    let founder = AgentKey::load(&key)?.agent_id();
    let dir = &options.directory;
    let store = preflight_store(&store, dir)?;
    let git_dir = dir.join(".git");
    match fs::symlink_metadata(dir) {
        Ok(meta) => ensure!(meta.is_dir(), "native init needs a directory; pass its physical path"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    let new = match fs::symlink_metadata(&git_dir) {
        Ok(meta) => {
            ensure!(
                meta.is_dir(),
                "existing checkout metadata is not a directory; use peer identity bind"
            );
            false
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(err) => return Err(err.into()),
    };
    if new {
        ensure!(
            !gix::open(dir).is_ok_and(|r| r.is_bare()),
            "existing bare repository: use explicit founding or binding"
        );
        fs::create_dir_all(dir)?;
        // Publish the Git data, founding object and local root pointer together. A failure
        // while copying the object to the requested store can then resume from this checkout.
        let staging = tempfile::Builder::new().prefix(".brit-init-").tempdir_in(dir)?;
        write_genesis(staging.path(), &founder)?;
        if let Err(err) = publish(&staging.path().join(".git"), &git_dir) {
            // A concurrent successful founder wins. Re-read and verify its own record below.
            if !fs::symlink_metadata(&git_dir).is_ok_and(|meta| meta.is_dir()) {
                return Err(err.into());
            }
        }
    }
    let repo = gix::open(dir)?;
    let pointer = repo.git_dir().join("brit/founding");
    let root: BritCid = fs::read_to_string(pointer)
        .context("existing repository has no Brit founding pointer; use peer identity found to adopt history, or peer identity bind to join an existing identity")?
        .trim().parse()?;
    let record: Founding = LocalObjectStore::for_git_dir(repo.git_dir()).get(&root)?;
    ensure!(
        record.original_steward == founder,
        "checkout was founded with another steward key"
    );
    let genesis = record.genesis.oid.parse::<gix::ObjectId>()?;
    ensure!(
        record.genesis.algorithm == repo.object_hash().to_string()
            && repo.find_commit(genesis)?.parent_ids().next().is_none(),
        "founding genesis must be a local parentless commit"
    );
    ensure!(
        repo.is_ancestor(genesis, repo.head_id()?.detach())?,
        "current checkout history does not descend from its founding"
    );
    LocalObjectStore::new(store).put(&record)?;
    let output = serde_json::json!({"root": root.to_string(), "genesis": record.genesis, "founder": founder});
    writeln!(std::io::stdout().lock(), "{output}")?;
    Ok(())
}

/// Resolve existing symlinks before appending a potentially uncreated suffix. Requiring
/// every existing component to resolve to a directory also rejects dangling store links.
fn physical_directory(path: &Path) -> Result<PathBuf> {
    let mut resolved = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(part) => {
                resolved.push(part);
                match fs::symlink_metadata(&resolved) {
                    Ok(_) => {
                        resolved = fs::canonicalize(&resolved)?;
                        ensure!(resolved.is_dir(), "expected a directory at {}", resolved.display());
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err.into()),
                }
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    Ok(resolved)
}

fn preflight_store(store: &Path, directory: &Path) -> Result<PathBuf> {
    let store = physical_directory(store).context("invalid founding store")?;
    let git_dir = physical_directory(directory)?.join(".git");
    ensure!(
        !store.starts_with(&git_dir),
        "choose a founding store outside the checkout's Git metadata"
    );
    let existing = store
        .ancestors()
        .find(|parent| parent.is_dir())
        .context("no existing store ancestor")?;
    tempfile::NamedTempFile::new_in(existing).context("founding store ancestor is not writable")?;
    Ok(store)
}

/// Install a completed directory without replacing a concurrent checkout or an empty directory.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "redox"
))]
fn publish(src: &Path, dst: &Path) -> std::io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    Ok(renameat_with(CWD, src, CWD, dst, RenameFlags::NOREPLACE)?)
}

#[cfg(windows)]
fn publish(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let src: Vec<_> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst: Vec<_> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: Both arguments point to live, NUL-terminated UTF-16 buffers.
    if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(src.as_ptr(), dst.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "redox"
)))]
fn publish(_src: &Path, _dst: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "atomic no-replace directory publication is unavailable",
    ))
}

fn write_genesis(directory: &Path, founder: &str) -> Result<()> {
    let repo = gix::init(directory)?;
    let identity = gix::actor::Signature {
        name: founder.into(),
        email: "".into(),
        time: gix::date::Time::now_local_or_utc(),
    };
    let mut time = gix::date::parse::TimeBuf::default();
    let signature = identity.to_ref(&mut time);
    // Independent projects can share a steward and be founded in the same second.
    let message = format!("Found Brit repository {}\n", uuid::Uuid::new_v4());
    let tree = repo.write_object(gix::objs::Tree::empty())?;
    let genesis = repo.commit_as(signature, signature, "HEAD", message, tree, None::<gix::ObjectId>)?;
    let root = crate::peer::identity::found(
        &LocalObjectStore::for_git_dir(repo.git_dir()),
        founder.to_owned(),
        GitCommit {
            algorithm: genesis.kind().to_string(),
            oid: genesis.to_string(),
        },
        None,
    )?;
    fs::write(repo.git_dir().join("brit/founding"), format!("{root}\n"))?;
    Ok(())
}

fn git_init(directory: &Path, bare: bool, branch: Option<&str>) -> Result<()> {
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_TEMPLATE_DIR",
        "GIT_DEFAULT_REF_FORMAT",
    ] {
        ensure!(
            std::env::var_os(variable).is_none(),
            "unsupported Git init environment {variable}; invoke stock Git for this layout"
        );
    }
    if let Some(branch) = branch {
        validate_branch(branch)?;
    }
    let mut git_dir = if bare {
        directory.to_path_buf()
    } else {
        directory.join(".git")
    };
    let existing = if bare {
        git_dir.join("HEAD").try_exists()?
    } else {
        git_dir.try_exists()?
    };
    // Git accepts a pre-created, empty .git directory. Preserve that physical
    // directory and its access policy. A partially populated one needs inspection.
    let empty_git_dir = existing
        && !bare
        && fs::symlink_metadata(&git_dir)?.is_dir()
        && fs::read_dir(&git_dir)?.next().transpose()?.is_none();
    let reinit = existing && !empty_git_dir;
    if reinit {
        let repo =
            gix::open(&git_dir).context("incomplete Git repository; inspect its metadata before reinitialization")?;
        ensure!(
            repo.common_dir().join("config").is_file()
                && repo.common_dir().join("objects").is_dir()
                && repo.common_dir().join("refs").is_dir(),
            "incomplete Git repository; inspect its metadata before reinitialization"
        );
        ensure!(repo.is_bare() == bare, "existing repository has a different layout");
        repo.git_dir().clone_into(&mut git_dir);
        if let Some(branch) = branch {
            writeln!(
                std::io::stderr().lock(),
                "warning: re-init: ignored --initial-branch={branch}"
            )?;
        }
    } else {
        let kind = if bare {
            gix::create::Kind::Bare
        } else {
            gix::create::Kind::WithWorktree
        };
        let mut config = gix::config::File::from_globals()?;
        config.append(gix::config::File::from_environment_overrides()?)?;
        for key in ["init.templateDir", "init.defaultRefFormat"] {
            ensure!(
                config.string(key).is_none(),
                "unsupported Git init configuration {key}; invoke stock Git for this layout"
            );
        }
        let configured = config.string("init.defaultBranch");
        let branch = match (branch, configured.as_ref()) {
            (Some(value), _) => value,
            (_, Some(value)) => value.to_str()?,
            _ => "master",
        };
        validate_branch(branch)?;
        let options = gix::open::Options::default().config_overrides([format!("init.defaultBranch={branch}")]);
        // The bare constructor expects its parent to exist even for a new nested path.
        if bare {
            fs::create_dir_all(directory)?;
        }
        if empty_git_dir {
            init_empty_git_dir(&git_dir, options)?;
        } else {
            gix::ThreadSafeRepository::init_opts(directory, kind, Default::default(), options)?;
        }
    }
    let action = if reinit {
        "Reinitialized existing"
    } else {
        "Initialized empty"
    };
    let path = gix::path::into_bstr(gix::path::realpath(&git_dir)?)?;
    let path = gix::path::to_unix_separators_on_windows(path);
    writeln!(std::io::stdout().lock(), "{action} Git repository in {path}/")?;
    Ok(())
}

/// Populate a pre-existing empty .git in place. Hold HEAD.lock across the transfer
/// and publish HEAD last, so a partial write never advertises a finished checkout.
fn init_empty_git_dir(git_dir: &Path, options: gix::open::Options) -> Result<()> {
    let mut head = gix::lock::File::acquire_to_update_resource(
        git_dir.join("HEAD"),
        gix::lock::acquire::Fail::Immediately,
        None,
        Default::default(),
    )?;
    for entry in fs::read_dir(git_dir)? {
        ensure!(
            entry?.file_name() == "HEAD.lock",
            "Git metadata changed during initialization"
        );
    }
    let scratch = tempfile::Builder::new().prefix(".brit-init-").tempdir_in(git_dir)?;
    gix::ThreadSafeRepository::init_opts(
        scratch.path(),
        gix::create::Kind::WithWorktree,
        Default::default(),
        options,
    )?;
    let staged = scratch.path().join(".git");
    for entry in fs::read_dir(&staged)? {
        let entry = entry?;
        if entry.file_name() != "HEAD" {
            publish(&entry.path(), &git_dir.join(entry.file_name()))?;
        }
    }
    let staged_head = staged.join("HEAD");
    head.write_all(&fs::read(&staged_head)?)?;
    head.with_mut(|file| file.set_permissions(fs::metadata(&staged_head)?.permissions()))?;
    head.commit()?;
    Ok(())
}

fn validate_branch(branch: &str) -> Result<()> {
    if branch.starts_with('-') || branch == "HEAD" {
        bail!("invalid initial branch name");
    }
    gix::validate::reference::branch_name(format!("refs/heads/{branch}").as_bytes().as_bstr())?;
    Ok(())
}
