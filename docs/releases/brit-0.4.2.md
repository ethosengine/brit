# Brit 0.4.2 candidate

A push with an explicit lease now requires a fast-forward, even with
`--force` or `--no-verify`. This differs from Git. Scripts that used a
matching lease to replace history will receive a refusal. The expected
tip must be available locally and be an ancestor of the proposed tip.

For a peer that advertises a branch through Git receive-pack, use the full
expected object ID from the peer and one explicit branch destination.

```sh
brit push --ff-only --force-with-lease=refs/heads/dev:"$expected" peer HEAD:refs/heads/dev
```

Brit checks branch and notes ancestry using the stored commits, ignoring
local replacement refs and cached graph data. The peer still needs to
authenticate the proposed head and enforce its own update policy. A bare
repository test establishes transfer and stale-tip refusal only.

`brit-build-ref derivation put` signs the supplied bytes unchanged. Readers
verify before decoding and decide separately whether the execution counts.
`build find` selects verified rows by both step and input hash.

Release archives declare `archive_format` in `BUILD-INFO.txt`. Packaging
fixes member order, modes, owners and timestamps so a change of staging
directory, clock or umask leaves identical payloads reproducible with the
same compression toolchain. Comparing builds across producers also requires
comparing the actual executable bytes.
