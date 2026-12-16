//! Literal-file helpers and bounded staged restoration. All index mutations hold the lock from read through publication.
use std::{borrow::Cow, io::Read};

use gix::{
    Result,
    bstr::{BStr, BString, ByteSlice},
    error::{ResultExt, bail},
    index::entry::{Flags, Mode, Stat},
};

/// Resolve explicit literal file paths without following directory symlinks.
pub fn literal_paths(repo: &gix::Repository, paths: &[BString]) -> Result<Vec<BString>> {
    literal_paths_with_directories(repo, paths, |_| false)
}

pub(crate) fn literal_paths_with_directories(
    repo: &gix::Repository,
    paths: &[BString],
    allow_directory: impl Fn(&BStr) -> bool,
) -> Result<Vec<BString>> {
    let root = repo
        .workdir()
        .ok_or_else(|| gix::error::message("A worktree is required").validation_error())?;
    if paths.is_empty() {
        bail!("At least one explicit file path is required".validation());
    }
    let mut out = Vec::new();
    for input in paths {
        let raw = input.as_bytes();
        if raw.is_empty() || raw[0] == b':' || raw.iter().any(|b| b"*?[]\\\0".contains(b)) {
            bail!("Only literal file paths are supported; use Git for pathspecs".unsupported());
        }
        let input_path = gix::path::from_bstr(Cow::Borrowed(input.as_bstr()))?;
        if input_path.is_absolute()
            || input_path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            bail!("Use relative file paths without parent traversal".unsupported());
        }
        let path = repo.normalize_path(input)?.into_owned();
        let directory_allowed = allow_directory(path.as_bstr());
        if raw.ends_with(b"/") && !directory_allowed {
            bail!("Only literal file paths are supported; use Git for pathspecs".unsupported());
        }
        if path.is_empty()
            || path == b".".as_bstr()
            || path.split(|b| *b == b'/').any(|c| c.eq_ignore_ascii_case(b".git"))
        {
            bail!("Repository root and .git paths cannot be authored".validation());
        }
        validate_relative_path_with_directory(root, path.as_bstr(), directory_allowed)?;
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

pub(crate) fn component_options() -> gix::validate::path::component::Options {
    gix::validate::path::component::Options {
        protect_windows: cfg!(windows),
        // Protect Git metadata aliases on every platform without imposing Windows filename rules.
        protect_hfs: true,
        protect_ntfs: true,
    }
}

pub(crate) fn validate_relative_path(root: &std::path::Path, path: &gix::bstr::BStr) -> Result<()> {
    validate_relative_path_with_directory(root, path, false)
}

pub(crate) fn validate_relative_path_with_directory(
    root: &std::path::Path,
    path: &BStr,
    allow_directory: bool,
) -> Result<()> {
    let mut current = root.to_owned();
    let components: Vec<_> = path.split(|b| *b == b'/').collect();
    for (position, component) in components.iter().enumerate() {
        gix::validate::path::component(component.as_bstr(), None, component_options()).or_error()?;
        current.push(gix::path::from_bstr(Cow::Borrowed(component.as_bstr()))?.as_ref());
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if position + 1 < components.len() && !meta.is_dir() => {
                bail!("File paths must not traverse symlink or non-directory ancestors".validation());
            }
            Ok(meta) if position + 1 == components.len() && meta.is_dir() && !allow_directory => {
                bail!("Directory staging is not supported; name explicit files".unsupported());
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err).or_error(),
        }
    }
    Ok(())
}

/// Refuse index forms whose special semantics are not supported by this bounded command.
pub fn validate_index(index: &gix::index::State) -> Result<()> {
    validate_index_for_staging(index)?;
    if index.entries().iter().any(|entry| entry.stage_raw() != 0) {
        bail!("Conflicted indexes require Git for this operation".unsupported());
    }
    Ok(())
}

pub(crate) fn validate_index_for_staging(index: &gix::index::State) -> Result<()> {
    index.verify_entries()?;
    if index.is_sparse() || index.link().is_some() {
        bail!("Sparse and split indexes require Git".unsupported());
    }
    for entry in index.entries() {
        if entry
            .flags
            .intersects(Flags::ASSUME_VALID | Flags::SKIP_WORKTREE | Flags::INTENT_TO_ADD)
        {
            bail!("Assume-unchanged, skip-worktree, and intent-to-add indexes require Git".unsupported());
        }
    }
    Ok(())
}

/// Refuse when a configured external filter driver could convert any of `paths`, so brit never runs
/// or bypasses one.
///
/// A path is refused when `attributes` resolve `filter=<name>` for it and `<name>` is a configured
/// driver; a path whose filter names no configured driver converts like Git, without one. Attribute
/// state that cannot be known in full fails closed whatever the paths: an attribute macro that assigns
/// `filter`, or a source in which parsing dropped a line. A source that cannot be read fails while the
/// stack is primed. Macros and dropped lines are judged after every path has been primed, because
/// `attributes` only loads the sources on the way to each path.
pub(crate) fn refuse_external_filters<'a>(
    repo: &gix::Repository,
    attributes: &mut gix::AttributeStack<'_>,
    paths: impl IntoIterator<Item = &'a gix::bstr::BStr>,
) -> Result<()> {
    use gix::attrs::{State, StateRef};
    let drivers = gix::filter::Pipeline::options(repo)?.drivers;
    if drivers.is_empty() {
        return Ok(());
    }
    let mut outcome = attributes.selected_attribute_matches(Some("filter"));
    for path in paths {
        attributes.at_entry(path, None)?.matching_attributes(&mut outcome);
        for matched in outcome.iter_selected() {
            if let StateRef::Value(name) = matched.assignment.state {
                let name = name.as_bstr();
                if drivers.iter().any(|driver| driver.name == name) {
                    bail!("External filter '{name}' applies to {path}; use Git".unsupported());
                }
            }
        }
    }
    let collection = attributes.attributes_collection();
    if let Some(source) = collection.sources_with_rejected_lines().first() {
        bail!(
            "Attribute source {} has lines that cannot be parsed, so a filter may apply; use Git".unsupported(),
            source.display()
        );
    }
    if let Some((name, _)) = collection.iter().find(|(_, meta)| {
        meta.macro_attributes.iter().any(|assignment| {
            assignment.inner.name.as_str() == "filter" && matches!(assignment.inner.state, State::Value(_))
        })
    }) {
        bail!("Attribute macro '{name}' assigns a filter; use Git".unsupported());
    }
    Ok(())
}

/// Read a validated worktree file in Git's canonical representation. Never executes external filters.
pub fn worktree_entry(
    repo: &gix::Repository,
    index: &gix::index::State,
    path: &BString,
) -> Result<Option<(Mode, Vec<u8>)>> {
    let budget = gix::utils::stream::Budget::new(&std::env::temp_dir()).or_error()?;
    let Some((mode, mut source)) = worktree_entry_spooled(repo, index, path, &budget)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    source.read_to_end(&mut bytes).or_error()?;
    Ok(Some((mode, bytes)))
}

/// Read canonical worktree bytes into operation-owned, quota-charged storage.
pub fn worktree_entry_spooled(
    repo: &gix::Repository,
    index: &gix::index::State,
    path: &BString,
    budget: &std::sync::Arc<gix::utils::stream::Budget>,
) -> Result<Option<(Mode, gix::utils::stream::Spool)>> {
    let relative = gix::path::from_bstr(Cow::Borrowed(path.as_bstr()))?;
    let root = repo
        .workdir()
        .ok_or_else(|| gix::error::message("A worktree is required").validation_error())?;
    validate_relative_path(root, path.as_bstr())?;
    let absolute = root.join(relative.as_ref());
    let meta = match std::fs::symlink_metadata(&absolute) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).or_error(),
    };
    if meta.file_type().is_symlink() {
        gix::validate::path::component(
            path.rsplit(|b| *b == b'/').next().unwrap_or_default().as_bstr(),
            Some(gix::validate::path::component::Mode::Symlink),
            component_options(),
        )
        .or_error()?;
        let target = std::fs::read_link(absolute).or_error()?;
        let target = gix::path::into_bstr(target)?;
        let mut bytes = budget.spool().or_error()?;
        gix::utils::stream::copy(&mut target.as_bytes(), &mut bytes, &gix::interrupt::IS_INTERRUPTED).or_error()?;
        std::io::Seek::rewind(&mut bytes).or_error()?;
        return Ok(Some((Mode::SYMLINK, bytes)));
    }
    if !meta.is_file() {
        bail!("Only regular files and symlinks can be staged".unsupported());
    }
    if repo.config_snapshot().try_boolean("core.symlinks")? == Some(false)
        && index
            .entry_by_path(path.as_bstr())
            .is_some_and(|entry| entry.mode == Mode::SYMLINK)
    {
        bail!("Emulated symlinks require Git".unsupported());
    }
    let mut attributes = repo.attributes_only(
        index,
        gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping,
    )?;
    refuse_external_filters(repo, &mut attributes, [path.as_bstr()])?;
    let mut pipeline = gix::filter::Pipeline::new(repo, attributes.detach())?;
    let mut file = std::fs::File::open(absolute).or_error()?;
    let mut bytes = budget.spool().or_error()?;
    gix::utils::stream::copy(&mut file, &mut bytes, &gix::interrupt::IS_INTERRUPTED).or_error()?;
    std::io::Seek::rewind(&mut bytes).or_error()?;
    let bytes =
        pipeline.convert_to_git_stream(bytes, relative.as_ref(), index, budget, &gix::interrupt::IS_INTERRUPTED)?;
    let mut mode = executable_mode(&meta);
    if repo.config_snapshot().try_boolean("core.filemode")? == Some(false) {
        mode = index
            .entry_by_path(path.as_bstr())
            .filter(|entry| matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE))
            .map_or(Mode::FILE, |entry| entry.mode);
    }
    Ok(Some((mode, bytes)))
}

#[cfg(unix)]
fn executable_mode(meta: &std::fs::Metadata) -> Mode {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o100 != 0 {
        Mode::FILE_EXECUTABLE
    } else {
        Mode::FILE
    }
}
#[cfg(not(unix))]
fn executable_mode(_: &std::fs::Metadata) -> Mode {
    Mode::FILE
}

/// Stage the named literal files or directories, including deletions, under one index transaction.
pub fn add_paths(repo: gix::Repository, paths: &[BString]) -> Result<()> {
    if paths.is_empty() {
        bail!("At least one explicit path is required".validation());
    }
    super::staging::stage_paths(repo, paths, false)
}

/// Restore only named index entries from HEAD, without writing worktree files.
pub fn restore_staged(repo: gix::Repository, paths: &[BString]) -> Result<()> {
    restore_index_paths(repo, paths, None, false)
}

/// Restore selected index entries and working files from the same HEAD snapshot.
/// The index stays locked throughout; worktree publication remains atomic per file.
pub fn restore_staged_and_worktree(repo: gix::Repository, paths: &[BString]) -> Result<()> {
    restore_index_paths(repo, paths, None, true)
}

/// Read the original index form, refusing split-index expansion and special files.
pub(crate) fn read_index(repo: &gix::Repository) -> Result<gix::index::File> {
    let index = read_index_for_staging(repo)?;
    validate_index(&index)?;
    Ok(index)
}

pub(crate) fn read_index_for_staging(repo: &gix::Repository) -> Result<gix::index::File> {
    let index = match std::fs::symlink_metadata(repo.index_path()) {
        Ok(meta) if meta.is_file() => {
            let index = repo.open_index()?;
            // File::at transparently dissolves split indexes. Inspect the original state as well.
            let bytes = std::fs::read(repo.index_path()).or_error()?;
            let (raw, _) =
                gix::index::State::from_bytes(&bytes, index.timestamp(), repo.object_hash(), Default::default())?;
            if raw.link().is_some() {
                bail!("Split indexes require Git".unsupported());
            }
            index
        }
        Ok(_) => bail!("The index must be a regular file".validation()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            gix::index::File::from_state(gix::index::State::new(repo.object_hash()), repo.index_path())
        }
        Err(err) => return Err(err).or_error(),
    };
    validate_index_for_staging(&index)?;
    Ok(index)
}

pub(super) fn restore_index_paths(
    repo: gix::Repository,
    paths: &[BString],
    source: Option<&BStr>,
    worktree: bool,
) -> Result<()> {
    let mut lock = gix::lock::File::acquire_to_update_resource(
        repo.index_path(),
        gix::lock::acquire::Fail::Immediately,
        None,
        Default::default(),
    )
    .or_error()?;
    // Do not consult the repository's cached index: the lock must precede the read.
    let index = read_index(&repo)?;
    let paths = literal_paths(&repo, paths)?;
    if repo.config_snapshot().try_boolean("core.ignorecase")? == Some(true) {
        for path in &paths {
            for entry in index.entries() {
                for (selected, tracked) in path.split(|b| *b == b'/').zip(entry.path(&index).split(|b| *b == b'/')) {
                    if !selected.eq_ignore_ascii_case(tracked) {
                        break;
                    }
                    if selected != tracked {
                        bail!("Case aliases of indexed paths require Git".unsupported());
                    }
                }
            }
        }
    }
    if repo.config_snapshot().try_boolean("core.precomposeunicode")? == Some(true)
        && paths.iter().any(|path| !path.is_ascii())
    {
        bail!("Unicode precomposition requires Git for non-ASCII paths".unsupported());
    }

    let source = super::restore_source_index(&repo, source.unwrap_or(b"HEAD".as_bstr()))?;
    let mut replacements = Vec::new();
    for path in &paths {
        let existing = index.entry_by_path(path.as_bstr());
        if existing.is_some_and(|entry| entry.mode == Mode::COMMIT) || index.path_is_directory(path.as_bstr()) {
            bail!("Submodules and indexed directories require Git".unsupported());
        }
        if index.entries().iter().any(|entry| {
            let other = entry.path(&index);
            path.starts_with(other.as_bytes()) && path.get(other.len()) == Some(&b'/')
        }) {
            bail!("Replacing an indexed ancestor requires Git".unsupported());
        }
        let entry = source.entry_by_path(path.as_bstr());
        if source.path_is_directory(path.as_bstr()) || entry.is_some_and(|entry| entry.mode == Mode::COMMIT) {
            bail!("Restoring directories and submodules requires Git".unsupported());
        }
        let Some(entry) = entry else {
            bail!("Path is absent from the restore source: {path}".validation());
        };
        replacements.push((path, entry));
    }
    // Rebuild to drop TREE, FSMN, UNTR, REUC and other caches invalidated by entry changes.
    let mut state = gix::index::State::new(repo.object_hash());
    for entry in index.entries() {
        let path = entry.path(&index);
        if !paths.iter().any(|selected| selected.as_bstr() == path) {
            state.dangerously_push_entry(
                entry.stat,
                entry.id,
                entry.flags - Flags::FSMONITOR_VALID,
                entry.mode,
                path,
            );
        }
    }
    for (path, entry) in replacements {
        state.dangerously_push_entry(Stat::default(), entry.id, Flags::empty(), entry.mode, path.as_bstr());
    }
    state.sort_entries();
    let output = gix::index::File::from_state(state, repo.index_path());
    output.write_to(&mut lock, Default::default())?;
    if worktree {
        super::worktree_restore::restore_worktree_from_index(repo, &index, &paths, &source)?;
        lock.commit()
            .or_raise(|| gix::error::message("working files restored, but index publication failed"))?;
    } else {
        lock.commit().or_error()?;
    }
    Ok(())
}
