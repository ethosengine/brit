# Frozen `brit.build@2` notes

- `build-note.json` is the exact Git note blob written by brit 0.3.15 with ed25519-dalek 2.2.0 and the fixed seed `[0x07; 32]`. The header of [signature_vectors.rs](../../signature_vectors.rs) records how it was generated. `build-note.cid` is the signed note's canonical DAG-CBOR CID. `build-note.preimage.bin` is the signing transcript, including the domain, epoch, scheme, multikey, and fixed body's DAG-CBOR.
- `origin-ci-elohim-eprfs.json` is an epoch 2 CI attestation copied byte-for-byte from the monorepo's `refs/notes/brit/build/ci%3Aelohim-eprfs`. It is attached to commit `e3b077c8036ec3930ce99543770b3fcb1fdf7a1f` and stored as blob `5b01e15c7a0038d604025f7a9bdd4be50744bec3`. Its `builtAt` is `2026-11-26T13:34:34.061312437+00:00`.
