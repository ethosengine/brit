//! Printing a verified read without moving the contracts other tools parse.

use brit_epr::{
    diagnostic::emit,
    elohim::{
        attestation::note::{NoteBody, VersionedNote},
        refs::{HeldReason, Lookup, MisplacedAttestation},
    },
};

/// Print a verified note's view with its canonical `cid` as pretty JSON on stdout.
/// Otherwise `miss` is the first stderr line — the line other tools parse, unchanged
/// whether nothing is stored, what is stored failed verification, or what is stored is held —
/// followed by the reason when a stored record was refused or held. Exit 0 either way: a lookup
/// that git answered is an answer.
pub fn print<B: NoteBody>(lookup: Lookup<VersionedNote<B>>, miss: &str) -> anyhow::Result<()> {
    match lookup {
        Lookup::Verified(note) => brit_epr::outln!("{}", serde_json::to_string_pretty(&view_with_cid(&note)?)?)?,
        Lookup::Absent => emit(miss),
        Lookup::Unverifiable { at, reason } => {
            emit(miss);
            unverifiable(&at, &reason);
        }
        Lookup::Held { at, reason } => {
            emit(miss);
            held(&at, reason);
        }
        Lookup::MisplacedAttestation { at, reason } => {
            emit(miss);
            misplaced_attestation(&at, &reason);
        }
    }
    Ok(())
}

/// Add the CID of the typed, verified note to its flat JSON view.
pub fn view_with_cid<B: NoteBody>(note: &VersionedNote<B>) -> anyhow::Result<serde_json::Value> {
    let mut view = note.view()?;
    let fields = view
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("attestation view must be a JSON object"))?;
    fields.insert("cid".into(), note.compute_cid()?.to_string().into());
    Ok(view)
}

/// The one stderr line for a stored record that failed verification.
pub fn unverifiable(at: &str, reason: &str) {
    emit(format_args!("unverifiable: {at} {}", reason.replace('\n', " ")));
}

/// The one stderr line for a stored record this reader holds: framed in a note epoch or
/// signature scheme it does not implement. Never a row, never a reuse candidate, and not an
/// `unverifiable:` line — it is neither authentic nor forged here.
pub fn held(at: &str, reason: HeldReason) {
    emit(format_args!("held: {at} {reason}"));
}

/// The stderr line for a build note attached to a different commit than it signed.
pub fn misplaced_attestation(at: &str, reason: &MisplacedAttestation) {
    emit(format_args!(
        "misplaced-attestation: {at} {}",
        reason.to_string().replace('\n', " ")
    ));
}
