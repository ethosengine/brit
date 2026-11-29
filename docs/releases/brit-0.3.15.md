# Brit 0.3.15

Brit 0.3.15 lets a reader match a build attestation to the CID its writer printed, and removes a
panic from marker pruning.

## What 0.3.15 contains

- **The CID on every verified read.** `build get` adds `cid` to the attestation object it prints,
  and `build find` adds it to each row's `attestation`. `deploy get` and `validate get` add it
  too. The CID is computed from the typed, verified note, and it equals the CID `build put`
  printed when it wrote that note.
- **`build put --json`.** It prints one compact JSON line with `cid`, `agentId`, `builtAt`,
  `step` and `commit`, where `commit` is the full id of the commit the note was written to.
  Without `--json`, `put` still prints the bare CID line, unchanged, because elohim's
  `brit-attest.mjs` reads it.
- **Marker pruning near the epoch.** The marker cutoff used plain subtraction and panicked when the
  clock read within seven days of 1970. It now uses checked subtraction and clamps to the epoch,
  as the spool cutoff does.

## Allocated versions

| Crate | 0.3.14 release | 0.3.15 release |
| --- | --- | --- |
| `brit-cli` | 0.3.14 | 0.3.15 |
| `brit-build-ref` | 0.1.14 | 0.1.15 |

No library crate changed, so no other crate needs a new version.

Each crate in the table declares `rust-version = "1.100"`.
