//! Derivation notes (`brit.derivation@2`): a signed carrier for one `DerivationRecord` body.
//!
//! Ruling D7 of the native dev plane design: a signed atom is `{body: bytes, sig}`, and the
//! signature covers the body bytes exactly as received. This differs from the other envelope
//! kinds ([`super::note::EnvelopeNote`]), which hold a typed body and re-encode it before
//! verifying. Here the body is kept as the stored bytes and never re-encoded, so a writer on a
//! newer version may add fields under `ext` without breaking the signature for an older reader.
//!
//! ```text
//! { "epoch": 2, "scheme": u16, "key": [multikey bytes], "sig": [signature bytes], "body": [bytes] }
//! ```
//!
//! The signed bytes are `elohim_epr`'s transcript v1 with the domain `brit:derivation@2:` over
//! the body bytes as stored.
//!
//! brit does not interpret the body: its meaning belongs to `eprfs-core`
//! (`DerivationRecord::decode_known_epoch`). This module authenticates the bytes and names the
//! signer; the caller decodes the body and checks that the record's `computedBy` is that signer.
//!
//! A reader's three cases (D7): a known epoch and scheme verifies here, then the body decoder
//! decides on its fields; an unknown epoch or scheme is [`DerivationCheck::Held`]: the note is
//! kept, named once by its caller, and treated as absent for every decision.

use elohim_epr::signature::{signing_transcript, Multikey, SignatureCheck, SignatureEnvelope, SignatureScheme};
use serde::{Deserialize, Serialize};

use super::note::HeldReason;
use crate::engine::{
    cid::BritCid,
    content_node::{CborError, ContentNode},
    signing::{AgentKey, ED25519_SCHEME},
};

/// The derivation note epoch this build reads and writes.
pub const DERIVATION_NOTE_EPOCH: u16 = 2;
/// The stored note's content type.
pub const DERIVATION_NOTE_FORMAT: &str = "brit.derivation@2";
/// The signature transcript's domain.
pub const DERIVATION_SIGNING_DOMAIN: &[u8] = b"brit:derivation@2:";

/// One derivation note as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationNote {
    /// The note epoch.
    pub epoch: u16,
    /// The signature scheme code (`0` = Ed25519).
    pub scheme: u16,
    /// The signer's key as canonical multikey bytes.
    #[serde(with = "serde_bytes")]
    pub key: Vec<u8>,
    /// The signature bytes.
    #[serde(with = "serde_bytes")]
    pub sig: Vec<u8>,
    /// The record body, exactly as signed.
    #[serde(with = "serde_bytes")]
    pub body: Vec<u8>,
}

impl ContentNode for DerivationNote {
    fn content_type(&self) -> &'static str {
        DERIVATION_NOTE_FORMAT
    }
}

/// The outcome of checking a derivation note's signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DerivationCheck {
    /// The signature holds over the body bytes as stored; the signer is this multikey.
    Verified {
        /// The signer's multikey bytes (`ed 01 ‖ key` for scheme 0).
        signer: Vec<u8>,
    },
    /// The signature, the key or the framing does not hold. Never admitted.
    Invalid,
    /// A frame this reader does not implement. Neither authentic nor forged here; no effect.
    Held(HeldReason),
}

impl DerivationNote {
    /// Sign `body`, the exact record body bytes, with `key` under scheme 0 at epoch 2.
    pub fn sign(body: Vec<u8>, key: &AgentKey) -> Self {
        let multikey = Multikey::ed25519(&key.public_key_bytes());
        let transcript = signing_transcript(
            DERIVATION_SIGNING_DOMAIN,
            DERIVATION_NOTE_EPOCH,
            ED25519_SCHEME,
            multikey.as_bytes(),
            &body,
        )
        .expect("a fixed brit domain and a 34-byte Ed25519 multikey frame in transcript v1");
        Self {
            epoch: DERIVATION_NOTE_EPOCH,
            scheme: ED25519_SCHEME,
            key: multikey.as_bytes().to_vec(),
            sig: key.sign_raw(&transcript).to_vec(),
            body,
        }
    }

    /// Check the signature over the stored body bytes. The body is never decoded or re-encoded.
    pub fn check(&self) -> DerivationCheck {
        if self.epoch != DERIVATION_NOTE_EPOCH {
            return DerivationCheck::Held(HeldReason::Epoch(self.epoch));
        }
        if SignatureScheme::from_code(self.scheme).is_none() {
            return DerivationCheck::Held(HeldReason::Scheme(self.scheme));
        }
        let Ok(key) = Multikey::from_bytes(self.key.clone()) else {
            return DerivationCheck::Invalid;
        };
        let envelope = SignatureEnvelope {
            scheme: self.scheme,
            key: self.key.clone(),
            sig: self.sig.clone(),
        };
        match envelope.check_for(&key, DERIVATION_SIGNING_DOMAIN, self.epoch, &self.body) {
            SignatureCheck::Verified => DerivationCheck::Verified {
                signer: self.key.clone(),
            },
            SignatureCheck::Invalid => DerivationCheck::Invalid,
            SignatureCheck::Held { scheme } => DerivationCheck::Held(HeldReason::Scheme(scheme)),
        }
    }

    /// The note's CID over its stored form.
    pub fn compute_cid(&self) -> Result<BritCid, CborError> {
        ContentNode::compute_cid(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> AgentKey {
        let dir = tempfile::tempdir().expect("tempdir");
        AgentKey::generate(&dir.path().join("k")).expect("key")
    }

    #[test]
    fn signs_and_verifies_the_body_bytes_as_stored() {
        let k = key();
        let note = DerivationNote::sign(b"\xa1\x63ext\xa0".to_vec(), &k);
        let expected = Multikey::ed25519(&k.public_key_bytes()).as_bytes().to_vec();
        assert_eq!(note.check(), DerivationCheck::Verified { signer: expected });
    }

    #[test]
    fn a_tampered_body_is_invalid() {
        let mut note = DerivationNote::sign(b"\xa1\x61a\x01".to_vec(), &key());
        note.body[3] = 0x02;
        assert_eq!(note.check(), DerivationCheck::Invalid);
    }

    #[test]
    fn a_substituted_key_is_invalid() {
        let mut note = DerivationNote::sign(b"\xa0".to_vec(), &key());
        note.key = Multikey::ed25519(&key().public_key_bytes()).as_bytes().to_vec();
        assert_eq!(note.check(), DerivationCheck::Invalid);
    }

    #[test]
    fn an_unknown_epoch_is_held_not_invalid() {
        let mut note = DerivationNote::sign(b"\xa0".to_vec(), &key());
        note.epoch = 3;
        assert_eq!(note.check(), DerivationCheck::Held(HeldReason::Epoch(3)));
    }

    #[test]
    fn an_unknown_scheme_is_held() {
        let mut note = DerivationNote::sign(b"\xa0".to_vec(), &key());
        note.scheme = 0x7fff;
        assert_eq!(note.check(), DerivationCheck::Held(HeldReason::Scheme(0x7fff)));
    }

    #[test]
    fn the_signature_is_domain_separated_from_other_kinds() {
        let k = key();
        let body = b"\xa0".to_vec();
        let multikey = Multikey::ed25519(&k.public_key_bytes());
        let other = signing_transcript(b"brit:build@2:", 2, ED25519_SCHEME, multikey.as_bytes(), &body).unwrap();
        let note = DerivationNote {
            epoch: 2,
            scheme: ED25519_SCHEME,
            key: multikey.as_bytes().to_vec(),
            sig: k.sign_raw(&other).to_vec(),
            body,
        };
        assert_eq!(note.check(), DerivationCheck::Invalid);
    }

    #[test]
    fn the_stored_form_round_trips_without_touching_the_body() {
        let note = DerivationNote::sign(b"\xa2\x61a\x01\x63ext\xa1\x61z\x02".to_vec(), &key());
        let bytes = serde_ipld_dagcbor::to_vec(&note).unwrap();
        let back: DerivationNote = serde_ipld_dagcbor::from_slice(&bytes).unwrap();
        assert_eq!(back, note);
        assert!(matches!(back.check(), DerivationCheck::Verified { .. }));
    }
}
