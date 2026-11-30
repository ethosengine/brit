# Frozen `brit.build@3` note

`build-note.json` is the compact JSON note blob, including its final newline.
A one-off test signed the fixed body in [build_v3_vectors.rs](../../build_v3_vectors.rs)
with the seed `[0x07; 32]` and ed25519-dalek 3, then encoded the note as a JSON
value in the same way as the Git notes writer. The body uses the full Git ID
`0123456789abcdef0123456789abcdef01234567` as its signed `commit`.

`build-note.preimage.bin` is the exact signing transcript. It contains the
`brit:build@3:` domain, epoch 3, scheme 0, the Ed25519 multikey, and the body's
canonical DAG-CBOR. `build-note.cid` is the CID of the whole signed envelope's
canonical DAG-CBOR.
