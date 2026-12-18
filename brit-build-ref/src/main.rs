//! `brit-build-ref` — CLI for build/deploy/validate attestation refs, covenant clauses and epr-meta.

use std::path::PathBuf;

use brit_epr::elohim::{attestation::covenant::CovenantClauseKind, refs::RefError};
use clap::{Parser, Subcommand, ValueEnum};

mod build_cmd;
mod covenant_cmd;
mod deploy_cmd;
mod derivation_cmd;
mod git_dir;
mod lookup_out;
mod meta_cmd;
mod signer_cmd;
mod validate_cmd;

#[derive(Parser)]
#[command(name = "brit-build-ref", about = "Manage build/deploy/validate attestation refs")]
struct Cli {
    /// Path to the git repository (default: current directory).
    #[arg(long, default_value = ".")]
    repo: PathBuf,

    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Subcommand)]
enum TopCommand {
    /// Build attestation refs.
    Build {
        #[command(subcommand)]
        cmd: BuildCmd,
    },
    /// Deploy attestation refs.
    Deploy {
        #[command(subcommand)]
        cmd: DeployCmd,
    },
    /// Validation attestation refs.
    Validate {
        #[command(subcommand)]
        cmd: ValidateCmd,
    },
    /// Session covenant clauses (signed Layer 2 blessings under `refs/notes/brit/covenant`).
    Covenant {
        #[command(subcommand)]
        cmd: CovenantCmd,
    },
    /// Signed derivation records, one fast-forward-only ref per device
    /// (`refs/notes/brit/devices/<did>/derivation`, tree `<key CID>/<note CID>`). brit signs and
    /// carries the body bytes; it never decodes them.
    Derivation {
        #[command(subcommand)]
        cmd: DerivationCmd,
    },
    /// Canonical epr-meta artifacts.
    Meta {
        #[command(subcommand)]
        cmd: MetaCmd,
    },
    /// Show the existing repository signer without creating one.
    Signer {
        /// Print `{\"agentId\": ...}` JSON.
        #[arg(long)]
        json: bool,
    },
}

// ─── Derivation subcommands ───────────────────────────────────────────────────

#[derive(Subcommand)]
enum DerivationCmd {
    /// Sign a `DerivationRecord` body and store the note; prints its CID.
    ///
    /// Signs the exact bytes, including noncanonical input. This proves a key holder's
    /// assertion. It does not prove execution. Readers must verify before decoding.
    Put {
        /// The device DID whose derivation ref this appends to.
        #[arg(long, env = "BRIT_DEVICE_DID")]
        device: String,
        /// The derivation key's CID, computed by the caller (brit never decodes the body).
        #[arg(long)]
        key: String,
        /// The exact body bytes to sign (`-` reads stdin). They are stored unchanged.
        #[arg(long)]
        body_file: PathBuf,
        /// Print `{cid, signerKey, bodyLen}` JSON.
        #[arg(long = "json")]
        output_json: bool,
    },
    /// Verify and show the note stored under a CID.
    Show {
        /// The device DID whose derivation ref to read.
        #[arg(long, env = "BRIT_DEVICE_DID")]
        device: String,
        /// The derivation key's CID.
        #[arg(long)]
        key: String,
        /// The note's CID.
        cid: String,
        /// Write the note's exact body bytes to this file.
        #[arg(long)]
        body_out: Option<PathBuf>,
    },
}

// ─── Covenant subcommands ─────────────────────────────────────────────────────

#[derive(Subcommand)]
enum CovenantCmd {
    /// Sign and record a covenant clause; prints its CID.
    Put {
        /// The agent session the clause binds.
        #[arg(long)]
        session: String,
        /// affirmsStewardOfRecord | declaresPurpose | variesRule | revokesClause | grantsCarry.
        #[arg(long)]
        kind: String,
        /// Who spoke (recorded verbatim, never judged), e.g. `human:matthew`.
        #[arg(long)]
        party: String,
        /// The party's own words, verbatim.
        #[arg(long)]
        quote: String,
        /// Kind-specific payload as JSON text.
        #[arg(long, default_value = "{}")]
        payload_json: String,
        /// ISO-8601 end of validity. Required for grantsCarry; otherwise defaults to the session end.
        #[arg(long)]
        valid_until: Option<String>,
        /// CID of an earlier clause this one restates.
        #[arg(long)]
        supersedes: Option<String>,
        /// Print `{cid, clause}` JSON instead of the bare CID.
        #[arg(long)]
        output_json: bool,
    },
    /// List clauses in validFrom order.
    List {
        /// The session to list.
        #[arg(long, required_unless_present = "kind")]
        session: Option<String>,
        /// The clause kind to list. Scans all sessions when --session is omitted.
        #[arg(long)]
        kind: Option<CovenantClauseKind>,
        /// Print a JSON array of `{cid, clause}`.
        #[arg(long)]
        output_json: bool,
    },
    /// Show one clause by CID.
    Show {
        /// Clause CID.
        #[arg(long)]
        cid: String,
        /// Print compact `{cid, clause}` JSON.
        #[arg(long)]
        output_json: bool,
    },
}

// ─── Meta subcommands ─────────────────────────────────────────────────────────

#[derive(Subcommand)]
enum MetaCmd {
    /// Seal a directory subtree into a canonical EprMeta.
    Seal {
        /// Directory to seal.
        #[arg(long)]
        dir: PathBuf,
    },
    /// Verify a stored EprMeta against its CID.
    Verify {
        /// CID to verify.
        #[arg(long)]
        cid: String,
    },
    /// Print the cite verdict (ok/held/stale/dead) for every doc-cite under dir.
    Status {
        /// Directory to scan.
        #[arg(long)]
        dir: PathBuf,
    },
}

// ─── Build subcommands ────────────────────────────────────────────────────────

#[derive(Clone, Copy, ValueEnum)]
enum BuildEpoch {
    #[value(name = "2")]
    Two,
    #[value(name = "3")]
    Three,
}

#[derive(Subcommand)]
enum BuildCmd {
    /// Record a build attestation.
    #[command(
        after_help = "Exit status:\n  0  Note written\n  3  A newer-epoch note stands at this commit and nothing was written\n  2  Usage error\n  1  Any other failure"
    )]
    Put {
        /// Pipeline step name.
        #[arg(long)]
        step: String,
        /// CID of the build manifest.
        #[arg(long, required_unless_present = "manifest_path", conflicts_with = "manifest_path")]
        manifest: Option<String>,
        /// Path to the build manifest file; its raw-codec CID is recorded as the manifest CID.
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        /// CID of the artifact produced.
        #[arg(long, required_unless_present = "output_json", conflicts_with = "output_json")]
        output: Option<String>,
        /// A JSON verdict to store as the step's output (a gate that produces no artifact
        /// records what it observed); its CID is recorded as the output CID.
        #[arg(long)]
        output_json: Option<String>,
        /// Content hash of all declared inputs at build time.
        #[arg(long)]
        inputs_hash: String,
        /// Whether the build succeeded.
        #[arg(
            long,
            action = clap::ArgAction::Set,
            num_args = 0..=1,
            default_missing_value = "true",
            default_value_t = true
        )]
        success: bool,
        /// Hardware profile JSON.
        #[arg(long, default_value = "{}")]
        hardware: String,
        /// Build duration in milliseconds.
        #[arg(long, default_value_t = 0)]
        duration_ms: u64,
        /// Git commit revision.
        #[arg(long, default_value = "HEAD")]
        commit: String,
        /// Build note epoch. This release defaults to 2. Use `--epoch 3` or `BRIT_BUILD_EPOCH=3`
        /// to write brit.build@3, which signs the commit. Readers refuse an epoch-3 note attached
        /// to a different commit. The default will become 3 in a later release, with epoch 2
        /// writing removed in the release after that.
        #[arg(long, value_enum, default_value = "2", env = "BRIT_BUILD_EPOCH")]
        epoch: BuildEpoch,
        /// Print one JSON line with the CID, signer, build time, step, and full commit ID.
        #[arg(long)]
        json: bool,
    },
    /// Retrieve a build attestation.
    Get {
        /// Pipeline step name.
        #[arg(long)]
        step: String,
        /// Git commit revision.
        #[arg(long, default_value = "HEAD")]
        commit: String,
    },
    /// List all build attestation step names.
    List,
    /// Find build attestations by their inputs hash, across every commit of a step.
    Find {
        /// Pipeline step name.
        #[arg(long)]
        step: String,
        /// Content hash of the declared inputs, as `build put --inputs-hash` recorded it.
        #[arg(long)]
        inputs_hash: String,
    },
}

// ─── Deploy subcommands ───────────────────────────────────────────────────────

#[derive(Subcommand)]
enum DeployCmd {
    /// Record a deploy attestation.
    Put {
        /// Pipeline step name.
        #[arg(long)]
        step: String,
        /// Deployment environment label.
        #[arg(long)]
        env: String,
        /// CID of the artifact deployed.
        #[arg(long)]
        artifact: String,
        /// Base URL of the deployed service.
        #[arg(long)]
        endpoint: String,
        /// EPR reference for the liveness health check.
        #[arg(long)]
        health_check_epr: String,
        /// Health status (healthy|degraded|unreachable).
        #[arg(long, default_value = "healthy")]
        health: String,
        /// Liveness TTL in seconds.
        #[arg(long, default_value_t = 300)]
        ttl: u64,
    },
    /// Retrieve a deploy attestation.
    Get {
        /// Pipeline step name.
        #[arg(long)]
        step: String,
        /// Deployment environment label.
        #[arg(long)]
        env: String,
    },
    /// List all deploy attestation names.
    List,
}

// ─── Validate subcommands ─────────────────────────────────────────────────────

#[derive(Subcommand)]
enum ValidateCmd {
    /// Record a validation attestation.
    Put {
        /// Pipeline step name.
        #[arg(long)]
        step: String,
        /// Check name (e.g. lint@v1).
        #[arg(long)]
        check: String,
        /// CID of the artifact validated.
        #[arg(long)]
        artifact: String,
        /// Validation result (pass|fail|warn|skip).
        #[arg(long)]
        result: String,
        /// Human-readable result summary.
        #[arg(long, default_value = "")]
        summary: String,
        /// Version of the validator tool.
        #[arg(long, default_value = "")]
        validator_version: String,
    },
    /// Retrieve a validation attestation.
    Get {
        /// Pipeline step name.
        #[arg(long)]
        step: String,
        /// Check name.
        #[arg(long)]
        check: String,
    },
    /// List all validation attestation names.
    List,
}

// ─── Entry point ──────────────────────────────────────────────────────────────

/// Whether the command only reads: a closed stdout then ends it as Git killed by `SIGPIPE`.
fn is_read_only(command: &TopCommand) -> bool {
    match command {
        TopCommand::Build { cmd } => !matches!(cmd, BuildCmd::Put { .. }),
        TopCommand::Deploy { cmd } => !matches!(cmd, DeployCmd::Put { .. }),
        TopCommand::Validate { cmd } => !matches!(cmd, ValidateCmd::Put { .. }),
        TopCommand::Covenant { cmd } => !matches!(cmd, CovenantCmd::Put { .. }),
        TopCommand::Derivation { cmd } => !matches!(cmd, DerivationCmd::Put { .. }),
        TopCommand::Meta { cmd } => !matches!(cmd, MetaCmd::Seal { .. }),
        TopCommand::Signer { .. } => true,
    }
}

fn main() -> std::process::ExitCode {
    brit_epr::diagnostic::install_panic_hook("brit-build-ref", env!("CARGO_PKG_VERSION"));
    let cli = Cli::parse();
    let read_only = is_read_only(&cli.command);
    match run(cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        // A reader that closed stdout early ends the command quietly, never with a panic or a report.
        Err(error) => {
            if let Some(refusal @ RefError::NewerEpochPresent { .. }) = error.downcast_ref::<RefError>() {
                brit_epr::diagnostic::emit(format_args!("brit build put: {refusal}"));
                return std::process::ExitCode::from(3);
            }
            if let Some(code) = brit_epr::diagnostic::exit_for(error.as_ref(), read_only) {
                return code;
            }
            // The shared printer: the cause chain, last, and a backtrace only on `BRIT_BACKTRACE`.
            brit_epr::diagnostic::emit(brit_epr::diagnostic::report(error.as_ref(), Some(error.backtrace())));
            std::process::ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    let repo = cli.repo.canonicalize().unwrap_or_else(|_| cli.repo.clone());

    match cli.command {
        TopCommand::Build { cmd } => match cmd {
            BuildCmd::Put {
                step,
                manifest,
                manifest_path,
                output,
                output_json,
                inputs_hash,
                success,
                hardware,
                duration_ms,
                commit,
                epoch,
                json,
            } => {
                let manifest = match (manifest, manifest_path) {
                    (Some(cid), _) => build_cmd::ManifestSource::Cid(cid),
                    (None, Some(path)) => build_cmd::ManifestSource::File(path),
                    (None, None) => unreachable!("clap requires --manifest or --manifest-path"),
                };
                let output = match (output, output_json) {
                    (Some(cid), _) => build_cmd::OutputSource::Cid(cid),
                    (None, Some(json)) => build_cmd::OutputSource::VerdictJson(json),
                    (None, None) => unreachable!("clap requires --output or --output-json"),
                };
                build_cmd::put(
                    &repo,
                    &step,
                    manifest,
                    output,
                    &inputs_hash,
                    success,
                    &hardware,
                    duration_ms,
                    &commit,
                    epoch,
                    json,
                )
            }
            BuildCmd::Get { step, commit } => build_cmd::get(&repo, &step, &commit),
            BuildCmd::List => build_cmd::list(&repo),
            BuildCmd::Find { step, inputs_hash } => build_cmd::find(&repo, &step, &inputs_hash),
        },

        TopCommand::Deploy { cmd } => match cmd {
            DeployCmd::Put {
                step,
                env,
                artifact,
                endpoint,
                health_check_epr,
                health,
                ttl,
            } => {
                use brit_epr::elohim::attestation::deploy::HealthStatus;
                let health_status = match health.as_str() {
                    "healthy" => HealthStatus::Healthy,
                    "degraded" => HealthStatus::Degraded,
                    "unreachable" => HealthStatus::Unreachable,
                    other => anyhow::bail!("unknown --health value: {other} (expected healthy|degraded|unreachable)"),
                };
                deploy_cmd::put(
                    &repo,
                    &step,
                    &env,
                    &artifact,
                    &endpoint,
                    &health_check_epr,
                    health_status,
                    ttl,
                )
            }
            DeployCmd::Get { step, env } => deploy_cmd::get(&repo, &step, &env),
            DeployCmd::List => deploy_cmd::list(&repo),
        },

        TopCommand::Validate { cmd } => match cmd {
            ValidateCmd::Put {
                step,
                check,
                artifact,
                result,
                summary,
                validator_version,
            } => {
                use brit_epr::elohim::attestation::validation::ValidationResult;
                let vr = match result.as_str() {
                    "pass" => ValidationResult::Pass,
                    "fail" => ValidationResult::Fail,
                    "warn" => ValidationResult::Warn,
                    "skip" => ValidationResult::Skip,
                    other => anyhow::bail!("unknown --result value: {other} (expected pass|fail|warn|skip)"),
                };
                validate_cmd::put(&repo, &step, &check, &artifact, vr, &summary, &validator_version)
            }
            ValidateCmd::Get { step, check } => validate_cmd::get(&repo, &step, &check),
            ValidateCmd::List => validate_cmd::list(&repo),
        },

        TopCommand::Derivation { cmd } => match cmd {
            DerivationCmd::Put {
                device,
                key,
                body_file,
                output_json,
            } => derivation_cmd::put(&repo, &device, &key, &body_file, output_json),
            DerivationCmd::Show {
                device,
                key,
                cid,
                body_out,
            } => derivation_cmd::show(&repo, &device, &key, &cid, body_out.as_deref()),
        },
        TopCommand::Covenant { cmd } => match cmd {
            CovenantCmd::Put {
                session,
                kind,
                party,
                quote,
                payload_json,
                valid_until,
                supersedes,
                output_json,
            } => covenant_cmd::put(
                &repo,
                &covenant_cmd::PutArgs {
                    session: &session,
                    kind: &kind,
                    party: &party,
                    quote: &quote,
                    payload_json: &payload_json,
                    valid_until: valid_until.as_deref(),
                    supersedes: supersedes.as_deref(),
                    output_json,
                },
            ),
            CovenantCmd::List {
                session,
                kind,
                output_json,
            } => covenant_cmd::list(&repo, session.as_deref(), kind, output_json),
            CovenantCmd::Show { cid, output_json } => covenant_cmd::show(&repo, &cid, output_json),
        },

        TopCommand::Meta { cmd } => match cmd {
            MetaCmd::Seal { dir } => meta_cmd::seal(&repo, &dir),
            MetaCmd::Verify { cid } => meta_cmd::verify(&repo, &cid),
            MetaCmd::Status { dir } => meta_cmd::status(&repo, &dir),
        },
        TopCommand::Signer { json } => signer_cmd::show(&repo, json),
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    fn parsed_success(extra: &[&str]) -> Result<bool, clap::Error> {
        let mut args = vec![
            "brit-build-ref",
            "build",
            "put",
            "--step",
            "elohim",
            "--manifest",
            "bafkrei-example",
            "--output",
            "bafkrei-output",
            "--inputs-hash",
            "deadbeef",
        ];
        args.extend_from_slice(extra);
        let cli = Cli::try_parse_from(args)?;
        let TopCommand::Build {
            cmd: BuildCmd::Put { success, .. },
        } = cli.command
        else {
            unreachable!("test only parses build put")
        };
        Ok(success)
    }

    #[test]
    fn build_put_success_accepts_omitted_bare_and_explicit_values() {
        assert!(parsed_success(&[]).unwrap());
        assert!(parsed_success(&["--success"]).unwrap());
        assert!(parsed_success(&["--success", "true"]).unwrap());
        assert!(!parsed_success(&["--success", "false"]).unwrap());
    }

    #[test]
    fn build_put_success_rejects_invalid_value() {
        assert!(parsed_success(&["--success", "not-a-bool"]).is_err());
    }
}
