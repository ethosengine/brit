//! The checkout plan is immutable once sealed. Only ownership and the irreversible
//! decision move thereafter. Private preparation can restart from verified pins.
use super::*;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

pub(super) const PACK: &str = "payload-pack";
pub(super) const MEMBERS: &[&str] = &["plan", "inventory", PACK, "index-ready", "part.next"];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Record {
    Preparing(Box<Manifest>),
    Sealed {
        plan: String,
        pid: u32,
        process: String,
        scratch: Option<payload::ScratchDirectory>,
        locks: Vec<Lock>,
        decision: bool,
        aborting: bool,
        hook: String,
    },
}

pub(super) fn encode(state: &Manifest) -> Result<Vec<u8>> {
    let body = if let Some(plan) = &state.plan {
        serde_json::to_vec(&Record::Sealed {
            plan: plan.clone(),
            pid: state.pid,
            process: state.process.clone(),
            scratch: state.scratch.clone(),
            locks: state.locks.clone(),
            decision: state.decision,
            aborting: state.aborting,
            hook: state.hook.clone(),
        })?
    } else {
        ensure!(state.preparing, "cannot publish an unsealed checkout");
        // Serialize a borrowed view: never clone the checkout or the fetch inventory.
        #[derive(Serialize)]
        enum Intent<'a> {
            Preparing(&'a Manifest),
        }
        serde_json::to_vec(&Intent::Preparing(state))?
    };
    let mut out = format!("brit-checkout-{VERSION} {}\n", digest(&body)?).into_bytes();
    out.extend(body);
    Ok(out)
}

pub(super) fn decode(bytes: &[u8], mut read: impl FnMut(&str) -> Result<Vec<u8>>) -> Result<Manifest> {
    let split = bytes.iter().position(|b| *b == b'\n').map_or(bytes.len(), |i| i + 1);
    let (header, body) = bytes.split_at(split);
    ensure!(
        header.starts_with(format!("brit-checkout-{VERSION} ").as_bytes()),
        "unsupported recovery journal version; finish or abort with the originating Brit binary (Brit 0.4.4 for v3)"
    );
    ensure!(
        header == format!("brit-checkout-{VERSION} {}\n", digest(body)?).as_bytes(),
        "corrupt switch journal checksum; evidence retained"
    );
    let mut state = match serde_json::from_slice(body)? {
        Record::Preparing(state) => {
            ensure!(state.preparing, "invalid preparation record");
            *state
        }
        Record::Sealed {
            plan,
            pid,
            process,
            scratch,
            locks,
            decision,
            aborting,
            hook,
        } => {
            let data = read("plan")?;
            ensure!(digest(&data)? == plan, "corrupt checkout plan; evidence retained");
            let mut state: Manifest = serde_json::from_slice(&data)?;
            ensure!(
                !state.preparing && !state.decision && !state.aborting,
                "invalid checkout plan"
            );
            state.plan = Some(plan);
            state.pid = pid;
            state.process = process;
            state.scratch = scratch;
            state.locks = locks;
            state.decision = decision;
            state.aborting = aborting;
            state.hook = hook;
            state
        }
    };
    if let Some(pull) = &mut state.pull {
        ensure!(pull.fetched == pull.inventory.is_some(), "incomplete fetch inventory");
        if let Some(hash) = &pull.inventory {
            let data = read("inventory")?;
            ensure!(digest(&data)? == *hash, "corrupt fetch inventory");
            pull.objects = serde_json::from_slice(&data)?;
        }
    }
    Ok(state)
}

/// Whether neither the group nor others have any permission: the lowest six mode bits are clear.
pub(super) fn owner_only(metadata: &fs::Metadata) -> bool {
    metadata.mode().trailing_zeros() >= 6
}

pub(super) fn member(root: &Path, name: &str) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(root.join(name))?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.uid() == fs::metadata(root)?.uid() && owner_only(&m) && m.nlink() == 1,
        "unsafe private checkout member {name}"
    );
    Ok(file)
}

pub(super) fn read(root: &Path) -> Result<Manifest> {
    let read_bytes = |name: &str| -> Result<Vec<u8>> {
        let mut data = Vec::new();
        member(root, name)?.read_to_end(&mut data)?;
        Ok(data)
    };
    decode(&read_bytes("manifest.json")?, read_bytes)
}

pub(super) fn write_part(root: &Path, name: &str, bytes: &[u8]) -> Result<String> {
    payload::check_growth(root, bytes.len() as u64)?;
    write_reserved(root, name, bytes)
}
pub(super) fn write_reserved(root: &Path, name: &str, bytes: &[u8]) -> Result<String> {
    let temp = root.join("part.next");
    if present(&temp)? {
        fs::remove_file(&temp)?;
    }
    private_write(&temp, bytes)?;
    #[cfg(feature = "switch-test-faults")]
    measure(
        if name.starts_with("started-") {
            "transition"
        } else {
            name
        },
        bytes.len() as u64,
    )?;
    fs::rename(temp, root.join(name))?;
    sync_dir(root)?;
    digest(bytes)
}

pub(super) fn seal(repo: &gix::Repository, state: &mut Manifest) -> Result<()> {
    let root = journal(repo);
    if !state.payloads.is_empty() {
        let file = member(&root, PACK)?;
        sync_file(&file, &root.join(PACK))?;
        sync_dir(&root)?;
    }
    state.preparing = false;
    payload::validate(&root, state)?;
    state.plan = Some(write_part(&root, "plan", &serde_json::to_vec(state)?)?);
    checkpoint("plan-durable")?;
    save(repo, state)
}

/// Called under the ordinary index lock, after the first pin is durable.
/// A restarted preparation must not adopt the new contents of a changed index.
pub(super) fn begin_pack(repo: &gix::Repository, state: &mut Manifest) -> Result<()> {
    let root = journal(repo);
    let pack = root.join(PACK);
    if present(&pack)? {
        member(&root, PACK)?;
        fs::remove_file(&pack)?;
    }
    private_write(&pack, &[])?;
    state.staging_bytes = payload::usage(&root)?;
    let budget = state.budget.clone().context("missing checkout budget")?;
    let before = payload::snapshot(repo, state, &repo.index_path(), &budget)?;
    ensure!(before == state.index.before, "index changed before lock acquisition");
    checkpoint("index-pinned")
}

pub(super) fn prepare_commit(repo: &gix::Repository, state: &Manifest) -> Result<()> {
    let root = journal(repo);
    ensure!(
        payload::fingerprint(&repo.index_path())? == state.index.before,
        "index changed before checkout decision"
    );
    ensure_index(repo, state)?;
    checkpoint("index-ready")?;
    payload::validate(&root, state)?;
    ensure!(
        payload::fingerprint(&repo.index_path())? == state.index.before,
        "index changed before decision"
    );
    // Check that the sealed plan still matches before the point of no return.
    let durable = read(&root)?;
    ensure!(durable.plan == state.plan, "checkout plan changed");
    Ok(())
}

pub(super) fn ready(root: &Path, hash: &str, size: u64) -> Result<bool> {
    Ok(
        matches!(payload::fingerprint(&root.join("index-ready"))?,State::StoredFile{checksum,size:n,..} if checksum==hash && n==size),
    )
}

pub(super) fn ensure_index(repo: &gix::Repository, state: &Manifest) -> Result<()> {
    if payload::fingerprint(&repo.index_path())? == state.index.after {
        return Ok(());
    }
    let State::StoredFile { size, checksum, .. } = &state.index.after else {
        bail!("invalid prepared index")
    };
    let root = journal(repo);
    let copy = root.join("index-ready");
    if present(&copy)? {
        let meta = fs::symlink_metadata(&copy)?;
        ensure!(
            meta.is_file() && meta.nlink() == 1 && meta.uid() == fs::metadata(&root)?.uid(),
            "foreign index copy"
        );
        // Publication can stop after chmod but before rename.
        if meta.mode() & 0o077 != 0 {
            ensure!(payload::fingerprint(&copy)? == state.index.after, "foreign index mode");
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&copy, fs::Permissions::from_mode(0o600))?;
        }
        let file = member(&root, "index-ready")?;
        if ready(&root, checksum, *size)? {
            sync_file(&file, &copy)?;
            sync_dir(&root)?;
            return Ok(());
        }
        fs::remove_file(&copy)?;
    }
    payload::check_growth(&root, *size)?;
    let mut source = payload::range(&root, &state.payloads, *size, checksum)?;
    private_copy(&copy, &mut source)?;
    sync_dir(&root)?;
    ensure!(ready(&root, checksum, *size)?, "invalid index publication copy");
    Ok(())
}

pub(super) fn publish_index(root: &Path, destination: &Path, change: &Change, actual: &State) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let copy = root.join("index-ready");
    let file = member(root, "index-ready")?;
    file.set_permissions(fs::Permissions::from_mode(file_mode(&change.after, 0o644)))?;
    sync_file(&file, &copy)?;
    ensure!(
        payload::fingerprint(&copy)? == change.after && payload::fingerprint(destination)? == *actual,
        "index changed before publication"
    );
    fs::rename(copy, destination)?;
    sync_dir(root)
}

/// Fault builds report logical writes at their origin, independently of disk
/// compression, process accounting and the checkpoint trace.
#[cfg(feature = "switch-test-faults")]
pub(super) fn measure(kind: &str, value: u64) -> Result<()> {
    if let Some(path) = std::env::var_os("BRIT_CHECKOUT_TRACE") {
        writeln!(
            fs::OpenOptions::new().create(true).append(true).open(path)?,
            "{kind} {value}"
        )?;
    }
    Ok(())
}
