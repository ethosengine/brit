//! Pending captures for a root whose recorder is still running.

use std::{fs, io, path::Path, time::SystemTime};

use serde::Serialize;

use super::{
    markers::{self, GapWrite},
    Observation,
};

#[derive(Serialize)]
struct Deferred<'a> {
    v: u8,
    at: String,
    producer: &'static str,
    operation: &'a str,
    outcome: &'a str,
    invocation: &'a str,
    elapsed_ms: u64,
    root: &'a Path,
    claim: &'a str,
    emitter: &'a str,
}

pub(super) fn write(observation: &Observation<'_>) -> io::Result<GapWrite> {
    let directory = markers::xdg_dir("XDG_STATE_HOME", ".local/state")
        .ok_or_else(|| io::Error::other("deferred capture directory unavailable"))?
        .join("feedback-deferred");
    let now = SystemTime::now();
    let nanos = markers::unix_nanos(now).to_string();
    let key = markers::digest(&[
        observation.invocation.as_bytes(),
        observation.claim.id().as_bytes(),
        nanos.as_bytes(),
    ]);
    let path = directory.join(format!("{}.json", &key[..32]));
    let bytes = serde_json::to_vec(&Deferred {
        v: 1,
        at: markers::utc_seconds(now)?,
        producer: "brit",
        operation: observation.operation,
        outcome: observation.outcome,
        invocation: &observation.invocation,
        elapsed_ms: observation.elapsed_ms,
        root: observation.root,
        claim: observation.claim.id(),
        emitter: observation.emitter,
    })?;
    fs::create_dir_all(&directory)?;
    let _lock = markers::lock_file(&directory.with_extension("lock"))?;
    if !markers::spool_has_space(&directory)? || bytes.len() > markers::SPOOL_LIMIT {
        return Ok(GapWrite::Full);
    }
    markers::publish_record(&path, &bytes)
}
