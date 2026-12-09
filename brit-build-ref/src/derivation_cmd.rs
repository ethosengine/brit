//! `derivation` subcommand: sign and carry `DerivationRecord` bodies (station C, D1/D7).
//!
//! brit signs the body bytes it is handed and stores them unchanged; it never decodes them. The
//! reader that admits a record (ark) decodes the body and checks its signer against `computedBy`.

use std::{io::Read, path::Path};

use brit_epr::{
    elohim::{
        attestation::derivation::{DerivationCheck, DerivationNote},
        refs::{BritRefManager, Lookup},
    },
    engine::signing::AgentKey,
};

use crate::git_dir::agent_key_path;

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
        // Writing to a String cannot fail.
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn read_body(body_file: &Path) -> anyhow::Result<Vec<u8>> {
    if body_file == Path::new("-") {
        let mut body = Vec::new();
        std::io::stdin().read_to_end(&mut body)?;
        return Ok(body);
    }
    std::fs::read(body_file).map_err(|e| anyhow::anyhow!("cannot read --body-file {}: {e}", body_file.display()))
}

/// Sign the body read from `body_file` (`-` for stdin) and append the note under derivation key
/// `key` in `device`'s derivation ref; print the note's CID.
pub fn put(repo: &Path, device: &str, key: &str, body_file: &Path, output_json: bool) -> anyhow::Result<()> {
    let body = read_body(body_file)?;
    anyhow::ensure!(!body.is_empty(), "the derivation body is empty");
    let refs = BritRefManager::new(repo)?;
    let agent_key = AgentKey::load_or_generate(&agent_key_path(repo)?)?;
    let note = DerivationNote::sign(body, &agent_key);
    let cid = refs.put_derivation_note(device, key, &note)?;
    if output_json {
        brit_epr::outln!(
            "{}",
            serde_json::json!({ "cid": cid, "signerKey": hex(&note.key), "bodyLen": note.body.len() })
        )?;
    } else {
        brit_epr::outln!("{cid}")?;
    }
    Ok(())
}

/// Show the verified note stored under `cid`, its exact body bytes as `bodyHex`; with `body_out`,
/// also write them there.
pub fn show(repo: &Path, device: &str, key: &str, cid: &str, body_out: Option<&Path>) -> anyhow::Result<()> {
    let refs = BritRefManager::new(repo)?;
    let note = match refs.get_derivation_note(device, key, cid)? {
        Lookup::Verified(note) => note,
        Lookup::Absent => anyhow::bail!("no derivation note with cid {cid}"),
        Lookup::Unverifiable { at, reason } => {
            anyhow::bail!("no derivation note with cid {cid}: unverifiable: {at} {reason}")
        }
        Lookup::Held { at, reason } => anyhow::bail!("no derivation note with cid {cid}: held: {at} {reason}"),
        Lookup::MisplacedAttestation { at, reason } => {
            anyhow::bail!("no derivation note with cid {cid}: misplaced-attestation: {at} {reason}")
        }
    };
    // The lookup verified it; check again so the printed signer is the one the signature names.
    let DerivationCheck::Verified { signer } = note.check() else {
        anyhow::bail!("derivation note {cid} did not verify");
    };
    if let Some(path) = body_out {
        std::fs::write(path, &note.body)?;
    }
    brit_epr::outln!(
        "{}",
        serde_json::json!({
            "cid": cid,
            "epoch": note.epoch,
            "scheme": note.scheme,
            "signerKey": hex(&signer),
            "bodyLen": note.body.len(),
            "bodyHex": hex(&note.body),
        })
    )?;
    Ok(())
}
