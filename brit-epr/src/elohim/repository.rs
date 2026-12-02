//! Repository identity is a founding record. Signed descriptions and addressed
//! invitations each have their own CID and domain-separated signature.
use crate::{elohim::attestation::note::EnvelopeBody, BritCid, ContentNode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Full Git commit identifier, with the object format explicit on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitCommit {
    /// Git object format, sha1 or sha256.
    pub algorithm: String,
    /// Canonical full hexadecimal object ID.
    pub oid: String,
}

/// A separate founding on shared Git history. A fork has no authority over its parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fork {
    /// Stable address of the parent founding record.
    pub parent: BritCid,
    /// Fresh canonical UUID distinguishing this fork.
    pub nonce: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// Domain separator for stable repository identity.
pub enum FoundingKind {
    /// Original founding schema.
    #[serde(rename = "brit.repo.founding@1")]
    Repository,
}

/// The repository address is the CID of this immutable body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Founding {
    /// Domain discriminator included in the addressed bytes.
    pub kind: FoundingKind,
    /// The founding Git root commit.
    pub genesis: GitCommit,
    /// Canonical Ed25519 public key at founding.
    pub original_steward: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Fork origin and unique founding nonce, if applicable.
    pub fork: Option<Fork>,
}
impl ContentNode for Founding {
    fn content_type(&self) -> &'static str {
        "brit.repo.founding@1"
    }
}

/// A signed snapshot of the title, elected heads, governing record and NodeSeed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoContentNode {
    /// Stable founding record CID.
    pub root: BritCid,
    /// Predecessor signed envelope, absent only at founding.
    pub previous: Option<BritCid>,
    /// Public key signing this record.
    pub steward: String,
    /// Key authorized for subsequent envelopes and invitations.
    pub next_steward: String,
    /// Mutable human-readable name.
    pub title: String,
    /// CID of the exact native NodeSeed.
    pub seed: BritCid,
    /// Governing EPR record CID.
    pub anchor: BritCid,
    /// Authorized full branch names and Git object IDs.
    pub heads: BTreeMap<String, GitCommit>,
}
impl EnvelopeBody for RepoContentNode {
    const EPOCH: u16 = 2;
    const CONTENT_TYPE: &'static str = "brit.repo@2";
    const SIGNING_DOMAIN: &'static [u8] = b"brit:repo@2:";
    fn signer_id(&self) -> &str {
        &self.steward
    }
}

/// An invitation grants the named recipient an addressed repository reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryInvitation {
    /// Optional addressed first-parent commit metadata proof. Old invitations omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_metadata: Option<BritCid>,
    /// Stable founding record CID.
    pub root: BritCid,
    /// Exact signed repository envelope addressed by this invitation.
    pub envelope: BritCid,
    /// Public key signing this record.
    pub steward: String,
    /// Addressed recipient public key.
    pub recipient: String,
}
impl EnvelopeBody for RepositoryInvitation {
    const EPOCH: u16 = 2;
    const CONTENT_TYPE: &'static str = "brit.repo.invitation@2";
    const SIGNING_DOMAIN: &'static [u8] = b"brit:repo-invitation@2:";
    fn signer_id(&self) -> &str {
        &self.steward
    }
}

/// Canonical first-parent Git metadata explicitly granted to a repository invitation's recipient.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FirstParentProof {
    /// Repository founding CID.
    pub root: BritCid,
    /// Signed envelope selecting this branch, binding approvals of disclosure to exact bytes.
    pub envelope: BritCid,
    /// Full authorized Git branch.
    pub branch: String,
    /// Addressed public key; a different invitation cannot transfer this grant.
    pub recipient: String,
    /// Raw Git commit payloads from selected head to parentless genesis, inclusive.
    pub commits: Vec<serde_bytes::ByteBuf>,
}
impl FirstParentProof {
    /// Decode a caller-bounded DAG-CBOR record before checking its canonical CID.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, serde_ipld_dagcbor::DecodeError<std::convert::Infallible>> {
        serde_ipld_dagcbor::from_slice(bytes)
    }
}
impl ContentNode for FirstParentProof {
    fn content_type(&self) -> &'static str {
        "brit.repo.first-parent-commit-metadata@1"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn founding_cid_is_stable_across_holders_and_changes_with_git_algorithm() {
        let mut record = Founding {
            kind: FoundingKind::Repository,
            genesis: GitCommit {
                algorithm: "sha1".into(),
                oid: "ab".repeat(20),
            },
            original_steward: "01".repeat(32),
            fork: None,
        };
        assert_eq!(
            record.compute_cid().unwrap().to_string(),
            "bafyreiczui4k2ozsxqc4tzuy7tg7sumq6nzsnhqjbdblqsvcklh76ep7my"
        );
        record.genesis = GitCommit {
            algorithm: "sha256".into(),
            oid: "ab".repeat(32),
        };
        assert_eq!(
            record.compute_cid().unwrap().to_string(),
            "bafyreigygg7rsjc2b6cc3veftusxtfdgm64djrfoyhjiuo6khxtyg7g4ay"
        );
    }
}
