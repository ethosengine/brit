# Brit 0.3.16

Brit 0.3.16 can sign the commit a build attestation is for and moves brit's own signing off the
curve25519-dalek release named in RUSTSEC-2026-0620.

## What 0.3.16 contains

- **`build put` defaults to epoch 2.** The default writes the same `brit.build@2` format as
  0.3.15 and prints the bare CID line. Use `build put --epoch 3` or `BRIT_BUILD_EPOCH=3` to
  write `brit.build@3`. The flag takes precedence over the environment. Once the consumer
  confirms every reader supports epoch 3, a later release will make it the default. The
  following release will remove epoch 2 writing.
- **`brit.build@3` signs the attested commit.** Its signed body carries the full commit ID. A verified read
  (`build get`, `build find`, and the reuse scans) compares that commit with the commit the note
  is attached to, and refuses a mismatch as a misplaced attestation: `build get` and `build find`
  print `misplaced-attestation: <attached> signed commit <signed>` on stderr and return no row
  for it. Re-placement protection applies only to epoch 3 notes, starting with the notes a
  writer creates after opting in. `brit.build@2` and older notes verify exactly as before.
- **A reader older than 0.3.16 holds a `brit.build@3` note.** It neither verifies nor refuses it:
  `build get` prints its miss line and `held: <commit> note epoch 3 is not implemented by this
  reader`, and `build find` omits the note. Update every reader before relying on @3 notes.
- **Build writers preserve newer notes.** `build put` refuses to replace a note with a higher
  epoch on the same step and commit. It exits with status 3, prints the refusal on stderr,
  and leaves stdout empty in both bare and JSON modes. Releases before 0.3.16 still overwrite unconditionally,
  so older writer sessions can still downgrade an existing note.
- **ed25519-dalek 3.** brit-epr signs and verifies with ed25519-dalek 3.0.0 on curve25519-dalek
  5.1.0. brit-epr sets a curve25519-dalek floor of 5.1 so downstream builds also exclude 5.0.0.
  Signatures are byte-identical: the RFC 8032 vector, fixed-seed vectors, frozen @2 notes
  and a real CI note recorded on ed25519-dalek 2 pass unedited. Key files and strict
  verification are unchanged. The lock still carries curve25519-dalek 4.1.3 through
  `elohim-epr` 0.2.0, so the advisory stays open until an `elohim-epr` release on
  ed25519-dalek 3 is taken.

## Allocated versions

| Crate | 0.3.15 release | 0.3.16 release |
| --- | --- | --- |
| `brit-cli` | 0.3.15 | 0.3.16 |
| `brit-epr` | 0.2.7 | 0.2.8 |
| `brit-build-ref` | 0.1.15 | 0.1.16 |
| `brit-graph` | 0.2.10 | 0.2.11 (packaged Cargo.lock only) |

Each crate in the table declares `rust-version = "1.100"`.
