# Brit 0.3.21

`brit init <directory> --key <existing-steward-key> --store <directory>` founds a local repository. It creates an empty parentless commit and prints its founding CID, genesis and steward. Repeating the command returns the same CID, including after a failed write to the selected store.

Use `brit --compat=git init` to create an unborn Git branch. It supports `-b`, `--bare` and reinitialization. `brit --cli-surface-json` describes each top-level command's purpose, native behavior and declared Git compatibility. The `init` entry links to its conformance tests.

## Daily use

- A sibling worktree can stage and commit unrelated changes while another worktree has a replay conflict. The owner can still inspect, continue or abort that replay.
- Fetched packs and indexes honor the checkout's sharing policy. Fetch and repack support Git reverse indexes so a guest with read access can read the new objects.
- Buffered `log` and `status --no-write` can inspect a checkout with no writable temporary directory. EPR installations also need a launcher that can resolve an existing release from a read-only store.
- Redirecting push output preserves success or refusal diagnostics and omits terminal erase sequences.

The EPR adapter requires `elohim-epr` 0.2.1. Both signature implementations now use the patched `curve25519-dalek` 5.1.0 for RUSTSEC-2026-0620.

## Registry packages

The following crates contain the implementation changes. The other patch allocations below update the dependency locks embedded in their immutable Nexus archives.

| Crate | Previous | New |
| --- | --- | --- |
| `brit-cli` | 0.3.20 | 0.3.21 |
| `brit-epr` | 0.2.9 | 0.2.10 |
| `gitoxide` | 0.61.13 | 0.61.14 |
| `gitoxide-core` | 0.64.12 | 0.64.13 |
| `gix` | 0.90.4 | 0.90.5 |
| `gix-object` | 0.66.4 | 0.66.5 |
| `gix-pack` | 0.77.2 | 0.77.3 |
| `gix-status` | 0.37.2 | 0.37.3 |
| `gix-utils` | 0.5.5 | 0.5.6 |

### Dependency lock updates

| Crate | Previous | New |
| --- | --- | --- |
| `brit-bridge` | 0.1.10 | 0.1.11 |
| `brit-build-ref` | 0.1.17 | 0.1.18 |
| `brit-graph` | 0.2.12 | 0.2.13 |
| `gix-archive` | 0.39.2 | 0.39.3 |
| `gix-attributes` | 0.37.5 | 0.37.6 |
| `gix-blame` | 0.20.2 | 0.20.3 |
| `gix-command` | 0.12.4 | 0.12.5 |
| `gix-commitgraph` | 0.42.1 | 0.42.2 |
| `gix-config` | 0.62.4 | 0.62.5 |
| `gix-config-value` | 0.21.4 | 0.21.5 |
| `gix-credentials` | 0.42.4 | 0.42.5 |
| `gix-diff` | 0.70.2 | 0.70.3 |
| `gix-dir` | 0.32.1 | 0.32.2 |
| `gix-discover` | 0.57.4 | 0.57.5 |
| `gix-filter` | 0.36.6 | 0.36.7 |
| `gix-fs` | 1.0.1 | 1.0.2 |
| `gix-fsck` | 0.27.4 | 0.27.5 |
| `gix-fsmonitor` | 0.1.2 | 0.1.3 |
| `gix-glob` | 0.29.4 | 0.29.5 |
| `gix-hash` | 0.28.4 | 0.28.5 |
| `gix-hashtable` | 0.18.4 | 0.18.5 |
| `gix-ignore` | 0.24.4 | 0.24.5 |
| `gix-imara-diff` | 0.3.5 | 0.3.6 |
| `gix-index` | 0.58.1 | 0.58.2 |
| `gix-lock` | 27.0.1 | 27.0.2 |
| `gix-merge` | 0.23.2 | 0.23.3 |
| `gix-negotiate` | 0.38.1 | 0.38.2 |
| `gix-note` | 0.3.4 | 0.3.5 |
| `gix-odb` | 0.87.2 | 0.87.3 |
| `gix-pathspec` | 0.22.6 | 0.22.7 |
| `gix-prompt` | 0.19.4 | 0.19.5 |
| `gix-protocol` | 0.68.3 | 0.68.4 |
| `gix-quote` | 0.10.4 | 0.10.5 |
| `gix-ref` | 0.69.4 | 0.69.5 |
| `gix-refspec` | 0.47.5 | 0.47.6 |
| `gix-revision` | 0.52.1 | 0.52.2 |
| `gix-revwalk` | 0.38.1 | 0.38.2 |
| `gix-shallow` | 0.15.4 | 0.15.5 |
| `gix-submodule` | 0.36.7 | 0.36.8 |
| `gix-tempfile` | 27.0.1 | 27.0.2 |
| `gix-tix` | 0.6.4 | 0.6.5 |
| `gix-transport` | 0.62.2 | 0.62.3 |
| `gix-traverse` | 0.64.1 | 0.64.2 |
| `gix-url` | 0.40.4 | 0.40.5 |
| `gix-worktree` | 0.59.1 | 0.59.2 |
| `gix-worktree-state` | 0.37.2 | 0.37.3 |
| `gix-worktree-stream` | 0.39.2 | 0.39.3 |
