//! `covenant` subcommand — put/list/show session covenant clauses.
//!
//! brit carries clauses; it does not judge them (see the session-covenant spec).

use std::path::Path;

use brit_epr::{
    elohim::{
        attestation::{
            covenant::{
                validate_clause_window, validate_payload, CovenantClause, CovenantClauseBody, CovenantClauseKind,
                CovenantRecord,
            },
            note::EnvelopeNote,
        },
        refs::{BritRefManager, Lookup},
    },
    engine::{cid::BritCid, object_store::LocalObjectStore, signing::AgentKey},
};

use crate::git_dir::{agent_key_path, common_git_dir};

pub struct PutArgs<'a> {
    pub session: &'a str,
    pub kind: &'a str,
    pub party: &'a str,
    pub quote: &'a str,
    pub payload_json: &'a str,
    pub valid_until: Option<&'a str>,
    pub supersedes: Option<&'a str>,
    pub output_json: bool,
}

pub fn put(repo: &Path, args: &PutArgs<'_>) -> anyhow::Result<()> {
    let kind: CovenantClauseKind = args.kind.parse().map_err(|e: String| anyhow::anyhow!(e))?;
    let payload: serde_json::Value =
        serde_json::from_str(args.payload_json).map_err(|e| anyhow::anyhow!("invalid --payload-json: {e}"))?;
    validate_payload(kind, &payload).map_err(|e| anyhow::anyhow!(e))?;
    let supersedes: Option<BritCid> = args
        .supersedes
        .map(|s| {
            s.parse()
                .map_err(|e| anyhow::anyhow!("invalid --supersedes CID: {e:?}"))
        })
        .transpose()?;
    if let Some(until) = args.valid_until {
        chrono::DateTime::parse_from_rfc3339(until)
            .map_err(|e| anyhow::anyhow!("invalid --valid-until (ISO-8601 expected): {e}"))?;
    }
    let valid_from = chrono::Utc::now().to_rfc3339();
    validate_clause_window(kind, &valid_from, args.valid_until).map_err(|e| anyhow::anyhow!(e))?;

    let refs = BritRefManager::new(repo)?;
    let agent_key = AgentKey::load_or_generate(&agent_key_path(repo)?)?;
    let store = LocalObjectStore::for_git_dir(&common_git_dir(repo)?);

    let body = CovenantClauseBody {
        kind,
        session: args.session.to_string(),
        party: args.party.to_string(),
        quote: args.quote.to_string(),
        payload,
        valid_from,
        valid_until: args.valid_until.map(str::to_string),
        supersedes,
        agent_id: agent_key.agent_id(),
    };
    // New clauses are written in the envelope format (`brit.covenant@2`).
    let note = EnvelopeNote::sign(body, &agent_key)?;

    store.put(&note)?;
    let clause = CovenantClause::Envelope(note);
    let view = clause.view()?;
    let cid = refs.put_covenant_clause(clause)?;

    if args.output_json {
        brit_epr::outln!(
            "{}",
            serde_json::to_string(&serde_json::json!({ "cid": cid, "clause": view }))?
        )?;
    } else {
        brit_epr::outln!("{cid}")?;
    }
    Ok(())
}

/// A record as tools print it: `{cid, clause}` with the clause's view (a frozen clause as stored;
/// an envelope clause as its body plus `epoch`, `scheme`, `key`, `sig`).
fn record_row(record: &CovenantRecord) -> serde_json::Result<serde_json::Value> {
    Ok(serde_json::json!({ "cid": record.cid, "clause": record.clause.view()? }))
}

/// The matching verified clauses in validFrom order; each record that failed verification is
/// dropped and named on stderr as `unverifiable: <ref> <reason>`, each held record (an epoch or
/// scheme this reader does not implement) as `held: <ref> <reason>`.
pub fn list(
    repo: &Path,
    session: Option<&str>,
    kind: Option<CovenantClauseKind>,
    output_json: bool,
) -> anyhow::Result<()> {
    let refs = BritRefManager::new(repo)?;
    let scan = match (session, kind) {
        (Some(session), kind) => {
            let mut scan = refs.list_covenant_clauses(session)?;
            if let Some(kind) = kind {
                scan.verified.retain(|(_, record)| record.clause.body().kind == kind);
            }
            scan
        }
        (None, Some(kind)) => refs.list_covenant_clauses_by_kind(kind)?,
        (None, None) => anyhow::bail!("covenant list requires --session or --kind"),
    };
    if output_json {
        let rows = scan
            .verified
            .iter()
            .map(|(_, record)| record_row(record))
            .collect::<Result<Vec<_>, _>>()?;
        brit_epr::outln!("{}", serde_json::to_string(&rows)?)?;
    } else if scan.verified.is_empty() {
        brit_epr::outln!("[]")?;
    } else {
        for (_, r) in &scan.verified {
            let body = r.clause.body();
            brit_epr::outln!("{} {} {} {}", r.cid, body.valid_from, body.kind.as_str(), body.party)?;
        }
    }
    for (at, reason) in &scan.unverifiable {
        crate::lookup_out::unverifiable(at, reason);
    }
    for (at, reason) in &scan.held {
        crate::lookup_out::held(at, *reason);
    }
    Ok(())
}

/// One verified clause by CID; absent, unverifiable or held is an error.
pub fn show(repo: &Path, cid: &str, output_json: bool) -> anyhow::Result<()> {
    let refs = BritRefManager::new(repo)?;
    let row = match refs.get_covenant_clause(cid)? {
        Lookup::Verified(record) => record_row(&record)?,
        Lookup::Absent => anyhow::bail!("no covenant clause with cid {cid}"),
        Lookup::Unverifiable { at, reason } => {
            anyhow::bail!("no covenant clause with cid {cid}: unverifiable: {at} {reason}")
        }
        Lookup::Held { at, reason } => anyhow::bail!("no covenant clause with cid {cid}: held: {at} {reason}"),
        Lookup::MisplacedAttestation { at, reason } => {
            anyhow::bail!("no covenant clause with cid {cid}: misplaced-attestation: {at} {reason}")
        }
    };
    if output_json {
        brit_epr::outln!("{}", serde_json::to_string(&row)?)?;
    } else {
        brit_epr::outln!("{}", serde_json::to_string_pretty(&row)?)?;
    }
    Ok(())
}
