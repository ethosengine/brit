//! Attestation ContentNode types for the Elohim Protocol.

/// Build attestation — records an agent producing an output artifact.
pub mod build;
/// Session covenant clause — a signed Layer 2 blessing over a governance rule.
pub mod covenant;
/// Deploy attestation — records an agent confirming an artifact is live.
pub mod deploy;
/// Derivation notes — a signed carrier for one `DerivationRecord` body, verified over its exact bytes.
pub mod derivation;
/// Versioned notes: the frozen legacy format (epoch 1) and the envelope format (epoch 2).
pub mod note;
/// Validation attestation — records a named check applied to an artifact.
pub mod validation;
