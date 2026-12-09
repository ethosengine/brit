# Brit 0.3.22


## What 0.3.22 contains

- **`brit push --ff-only`.** Nothing in such a push may be a non-fast-forward. With a matching
  `--force-with-lease` it still refuses a non-fast-forward and leaves the remote untouched: the
  lease asks whether the remote is where this push expects it, and `--ff-only` asks whether the
  pushed commit contains it. It refuses before anything is sent when combined with `--force`,
  `--mirror` or a `+refspec`, each of which forces, and with `--delete`, `--prune` or a `:dst`
  refspec, each of which deletes; a deletion any other way is refused per update. A bare lease
  is unchanged and, as in Git,
  still replaces a non-fast-forward.
- **Derivation notes (`brit-build-ref derivation put|show`).** brit signs a `DerivationRecord`
  body over its exact bytes and carries it unchanged; it never decodes the body. Notes append
  to one fast-forward-only ref per device, `refs/notes/brit/devices/<did>/derivation`, under
  `<derivation key CID>/<note CID>`, so records never overwrite one another. The reader
  that admits a record checks its signer against `computedBy`.
