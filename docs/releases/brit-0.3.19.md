# Brit 0.3.19

Brit 0.3.19 documents the feedback qualification contract used by epr.

## What 0.3.19 contains

- **The feedback qualification pair is a cross-repo contract.**
  `epr feedback qualify` relies on `brit status --no-write` and
  `brit log --unknown-secret-option`. The `qualification_pair_contract`
  test pins both probes.

## Allocated versions

| Crate | 0.3.18 release | 0.3.19 release |
| --- | --- | --- |
| `brit-cli` | 0.3.18 | 0.3.19 |
