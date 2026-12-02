# brit

**Brit** (בְּרִית, “covenant”) is a Git-compatible developer tool for the
[Elohim Protocol](https://github.com/ethosengine/elohim), built on
[gitoxide](https://github.com/GitoxideLabs/gitoxide). One `brit` executable brings
together Git operations, build planning and verified, content-addressed source
snapshots.

The ambition is bigger than a different Git client: connect what a developer
intended, the exact source they changed, who reviewed it, what was built, and what
another person can retrieve and verify. **The model composes; the record proves.**
That complete governed delivery journey is the direction, not a claim that every
commit already has it.

## Why a covenant?

Code carries knowledge, contributors create value, and maintainers exercise
governance. Conventional version control records content and authorship but does
not establish the relationships between those three concerns. Elohim names them
**lamad** (knowledge), **shefa** (value) and **qahal** (governance).

Brit aims to make attributable work and verifiable evidence part of finishing
development—not paperwork attached afterward. The distinctive goal is a chain
from source-tree CID through reproducible build and authorized release to
verified bytes on another peer. A CID proves content identity; it does **not**
by itself prove authorship, permission, elected-head authority or availability.

## What works today

| Surface | Current capability |
| --- | --- |
| Git | Inspection and operations including status, diff, log, clone, fetch and push; use each command's help for its actual contract. |
| `brit build` | Build graph discovery, affected-step analysis, plans, fingerprints and baseline refs. This namespace plans builds; it is not a complete build/release executor. |
| `brit peer` | Attach independent checkouts locally, check the actual source pair, and use installed EPR for review and scoped discovery. |
| `brit snapshot` | Seal a selected Git tree into an explicit local content store, verify its closure, restore supported content to a fresh directory, or export its exact Git tree into another object database. |
| `brit-epr` / `brit-verify` | Covenant trailer parsing and structural pillar validation. These do not automatically authorize publication. |
| `brit-build-ref` | Separate supporting executable for build evidence and metadata operations; not a synonym for `brit verify`. |

`brit build affected --inputs <sources|all>` opts into classified reasons:
`sources` selects a step from its source globs after subtracting that step's own
`buildProcess`, while `all` keeps both classes and reports which one matched.
Omitting the flag preserves the legacy affected-plan JSON.
`brit build fingerprint <manifest> --inputs <sources|all>` uses the same distinction;
it defaults to `all` for the existing fingerprint, while `sources` excludes the
step's build-process paths from its CID. `brit build plan` retains its legacy
all-input behavior.

The public executable is **`brit`**, built by package **`brit-cli`**. The root
package `gitoxide` supplies linked Git CLI functionality and the auxiliary `ein`
binary. Rakia remains a separately owned build/release concern; Brit consumes its
published libraries. The old invocation name `rakia` has a deprecated
compatibility path, but installation does not require renaming binaries or
replacing a standalone Rakia installation.

### Work on two repositories in one workspace

With sibling checkouts at `/projects/team-a` and `/projects/team-b`, open both
folders in Che. Attach once and inspect from either checkout.

```sh
brit -C /projects/team-a peer attach ../team-b
brit -C /projects/team-b peer status
brit -C /projects/team-a peer check --peer ../team-b -- tests/check-peer
```

The check is a tracked executable relative to team-a. It gets the absolute
team-b path in `BRIT_PEER_ROOT`. It runs its integration assertions, writes
diagnostics to stderr, and reports one JSON object on stdout on success.
Report `loadedPath` from the dependency the runtime actually loaded and
`loadedBlob` as the Git blob ID of the bytes it consumed. Brit compares both
against the selected checkout and records the check and dependency paths and
blob IDs, both commit IDs, and a content address of the arguments. Trust in
the runtime observation depends on the named check. A dirty pair produces a
local observation. Sharing includes evidence only for a current clean pair.

Attachments and check receipts live under `$XDG_STATE_HOME/brit/peers` (default
`~/.local/state/brit/peers`). Each repo keeps its own refs and release pins.
Status displays matching gitlinks when a submodule fetch URL matches the
attached checkout's origin. For a governance reading, add
`--target refs/heads/main --source refs/heads/topic` to `peer status`.
`--peer-target` and `--peer-source` select different branches in the sibling.
Each member's `reviewLookupElapsedMs` measures the local evaluator round trip.
The signed approval timestamps describe observed review turnaround.
`brit peer review` forwards proposal actions to EPR. `brit peer share --help`
lists the sender's target refs and recipient options. `brit peer discover`
uses EPR's authenticated discovery with the recipient's local checkouts.
Use `brit peer read` to verify a saved discovery receipt against local anchors.

### Not yet a drop-in daily driver

Command names are not a promise of Git porcelain parity. In particular, current
`brit commit` creates commits from the persisted index and runs commit hooks,
with regression coverage for staged bytes and linked worktrees. Noninteractive
message cleanup is selectable with `--cleanup`, and `-F` reads a message file.
Path-scoped commit authoring still refuses. `brit push` executes pre-push hooks
with transport-resolved updates; hook rejection stops transmission. Unproven
fast-forward updates and unsupported lease protections refuse with a stock Git
fallback. Scoped staging and worktree creation use explicit stock Git commands.
`brit integrate --acceptance <CID> --root <repo>` delegates to installed `epr`:
the accepted report must pin both branch tips and the quality command, and the
target must be a fast-forward branch that no worktree has checked out. This local
adapter requires an epr version supporting `integrate`; it never pushes.
Installed release delivery and the complete two-developer workflow still need
qualification. Keep stock Git available; do not alias `git` to `brit`.

Operations brit owns and operations it leaves to stock Git are named, never
guessed. A bridged name prints `brit: <name> is a Git bridge operation; run: git
<name> <the same arguments>` to stderr and exits with status 2; it changes nothing,
does not fall back to Git and is not an alias. Top-level bridge names are
recognized as the first argument. A submodule bridge also preserves leading
global options in the suggested Git command.

| Owned by `brit` (daily verbs; `brit --help` lists all) | Bridged to stock Git (exit 2) |
| --- | --- |
| `status`, `diff`, `show`, `log`, `add`, `restore`, `switch`, `commit`, `tag`, `branch`, `merge`, `rebase`, `clone`, `fetch`, `pull`, `push`, `worktree` | `reset`, `rm`, `mv`, `stash`, `cherry-pick`, `revert`, `checkout`, `notes` |
| `submodule list`, `submodule update [--init] <path>...` | `submodule init`, `submodule sync`, pathless updates and options such as `--merge` |
| `build`, `snapshot`, `context`, `integrate`, `verify` | |

`brit submodule update --init <path>...` registers missing URLs and checks out
each named submodule at the gitlink recorded in the superproject's index. Brit
refuses unknown paths, local modifications, `--recursive` and `--remote`.
Presets without blocking transport bridge submodule updates to Git.

Two milestones remain distinct:

- **Developer entry point:** Brit owns the accountable development journey;
  explicitly identified Git bridge operations may remain underneath.
- **Canonical authority:** native content/history and peer-held evidence become
  authoritative, with Git as an interoperability projection. This additionally
  requires history/head semantics, authorized release, peer retrieval and a
  fresh-peer restore—not merely a successful local snapshot.

See the [active through-line plan](docs/plans/2026-09-27-native-developer-through-line.md)
for acceptance checks, ownership, evidence and remaining work. Older phase
roadmaps are historical context, not a current capability inventory.

## Install from this checkout

Standalone Brit consumes published Elohim, EPRFS and Rakia crates; no Elohim
monorepo build or sibling checkout is required. You need Rust/Cargo, Git, and a
read credential for the private `elohim` Cargo registry configured in
[`.cargo/config.toml`](.cargo/config.toml). Provision credentials through secure
local storage or the process environment; never put tokens in tracked files.
Cargo also needs a credential provider such as `cargo:token`.

The frontend declares Rust 1.89 for the patched bundled SQLite used by query and
corpus commands. The dedicated MSRV CI job checks `gix` at Rust 1.88, not the whole
frontend. Builds and release qualification use the pinned Rust 1.100 toolchain;
verify another toolchain independently.

From the repository root, choose an **unused** install prefix and an external
target directory. In an Elohim workspace, follow its Cargo pool policy instead
of creating another build cache.

```bash
export RUSTFLAGS=""
export CARGO_TARGET_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/brit/target"
export BRIT_INSTALL_ROOT="${XDG_DATA_HOME:-$HOME/.local/share}/brit-dev-0.1.5"
export CARGO_REGISTRY_GLOBAL_CREDENTIAL_PROVIDERS=cargo:token

cargo install --locked --path brit-cli --bin brit --root "$BRIT_INSTALL_ROOT"
export PATH="$BRIT_INSTALL_ROOT/bin:$PATH"
brit --version --verbose
brit --help
brit build --help
brit snapshot --help
```

The default frontend feature preset is `max`; other presets include `max-pure`,
`small` and `lean-async`. Source version output is diagnostic, not an attestation
of clean or authorized source. Install auxiliary tools only if you need them:

```bash
cargo install --locked --path brit-build-ref --root "$BRIT_INSTALL_ROOT"
cargo install --locked --path brit-verify --root "$BRIT_INSTALL_ROOT"
brit-verify HEAD
```

`brit-verify HEAD` checks pillar trailers and may correctly reject an ordinary
Git commit. `brit verify` instead checks repository/object integrity.

## Stage and inspect local edits

```bash
brit add -- src/example.rs README.md
brit diff --cached                    # HEAD → index; --staged is an alias
brit diff -- src/example.rs           # index → working file
brit restore --staged -- README.md    # restore index from HEAD; keep working bytes
brit commit -m "Describe the staged change"
```

Name literal files after `--`; additions, modifications and tracked deletions
are supported. These operations run locally without invoking Git. Directory or
interactive staging, pathspec patterns, custom filter/diff drivers and special
index states require stock Git. Restore requires an existing HEAD. Plain `brit
diff` inspects tracked working changes; new files become visible in cached diff
after staging. Existing `diff tree` and `diff file` commands remain available.
See the [native authoring scope and verification](docs/plans/2026-09-28-daily-driver.md#native-authoring-sprint--2026-10-12)
for the full compatibility limits.

## Compare branches

```bash
brit log origin/dev -n 5                    # revisions instead of HEAD
brit log origin/dev..HEAD                   # also ^A, A...B, A^@ and A^!
brit log --oneline origin/dev..HEAD -- src  # only commits changing src
brit diff tree --name-only origin/dev...HEAD  # paths changed since the merge base
brit diff tree --name-only A B              # two trees; also A..B and --merge-base A B
```

Without paths, `brit log` lists exactly the commits reachable from the included
revisions and not from the excluded ones, ordered like `git rev-list --date-order`
(Git's limiter can stop early under clock skew; the order of commits with identical
commit times is unspecified). With literal paths after `--` it lists them like
`git log <revisions> -- <paths>`, following Git's limiter and its default history
simplification. Every form stops at a shallow boundary. `--name-only` lists paths like
`git diff --name-only --no-renames`: a rename is its deleted and added path.

For linear replay, edit-stop authoring and interrupted-operation recovery, see
[Native rebase and retained-copy recovery](docs/rebase.md), including the bounded
Linux interface and separate retained-copy helper installation.

## Try a verified local snapshot

Run against a disposable repository first. Sealing reads the selected committed
tree; it does not collect unstaged or staged changes absent from that revision.
The following creates a new private store outside the source checkout:

```bash
snapshot_demo=$(mktemp -d)
brit snapshot seal --repo . --revision HEAD --store "$snapshot_demo/store"
```

The JSON result contains `root` (the tree CID), `gitTree` (the original Git tree
OID), and `published: false`. Copy the returned values into these variables:

```bash
tree_cid='<root from seal>'
git_tree='<gitTree from seal>'
brit snapshot verify --root "$tree_cid" --store "$snapshot_demo/store"

# Linux: restore into an absent directory; existing destinations are refused.
brit snapshot restore --root "$tree_cid" --store "$snapshot_demo/store" \
  --destination "$snapshot_demo/restored"

# Use the source repository's object format (sha1 or sha256).
git init --bare --object-format=sha1 "$snapshot_demo/export.git"
brit snapshot export-git --root "$tree_cid" --store "$snapshot_demo/store" \
  --repo "$snapshot_demo/export.git" --expected-tree "$git_tree"
```

This preserves tree content and Git tree identity, **not commit history**. Export
writes objects, not refs or the index. Stock Git can inspect the exported tree.
Verification reports local closure integrity separately from authority.

Important boundaries:

- Tree nodes use CIDv1 DAG-CBOR with SHA-256; file bytes use raw-codec CIDs.
  Shared EPRFS crates own encoding, byte custody and safe local restore;
  `brit-bridge` owns Git translation. There is no second Brit storage protocol.
- Git round trips cover binary content, byte-oriented names, executable modes,
  symlinks and SHA-1/SHA-256 object formats. Submodule pins are opaque external
  boundaries: sealing preserves them but does not fetch their content.
- Filesystem restore currently requires Linux, an absent destination under a
  trusted parent, and no external boundaries. Git can hold names a particular
  host cannot materialize. Restore does not promise power-loss durability or
  protection from a hostile process replacing the trusted parent.
- Verification and expansion are bounded. Current defaults include 1 GiB of
  expanded content and a 64 MiB per-object limit in the local store. The source
  Git object database is trusted for decompressor resource safety.
- These commands do not elect heads, distribute content to peers, publish
  releases or confer governance authority. They do not start an IPFS/libp2p
  service. Peer delivery belongs to the existing Elohim transport architecture.

## Covenant metadata

`brit-epr` separates a generic covenant engine (`AppSchema`, trailer parsing and
validation) from the feature-gated Elohim vocabulary (`elohim-protocol`, enabled
by default). Lamad/Shefa/Qahal trailers remain ordinary Git commit-message text;
they are not automatically added to every commit. Structural validity is not
proof that a claim is true or that its signer has authority.

Git objects and refs remain interoperable with stock Git. Additional build or
evidence refs need explicit transport; an ordinary clone does not automatically
carry every custom notes ref. Environment-aware EPR resolution, governed forks
and automatic economic recognition are aspirations, not guaranteed behavior of
the installed CLI.

## Development and delivery

With the registry credential and external native target configured:

```bash
cargo test --locked -p brit-bridge -p brit-cli
cargo build --locked -p brit-cli --bin brit
BRIT_BIN="$CARGO_TARGET_DIR/debug/brit" \
  cargo test --locked -p cli-journey --test shared_tree
```

Reuse the isolated fixtures in `tests/cli-journey` and `gix-testtools`; never run
write/recovery probes against a developer's live checkout. See [AGENTS.md](AGENTS.md)
for repository instructions and `just --list` for the broader feature matrix.

Brit's [own CI](https://github.com/ethosengine/brit/actions/workflows/ci.yml)
qualifies changes on `run-ci/**` before integration into `main`. Main publication
to Nexus, its fresh registry-consumer check, and tagged binary releases are
separate delivery steps. At source `f8a0e14cd`, the
[main CI and Nexus publication](https://github.com/ethosengine/brit/actions/runs/36458363380)
passed, including the repaired macOS fixtures and Windows ARM tests. That receipt
does not declare the full developer cutover or native authority complete.

`gix-main` is the maintained upstream mirror, not a tested Brit integration.
First-party composition lives in `brit-*` crates; upstream `gix-*` maintenance
and Git parity remain distinct from native Elohim workflow work.

## Further reading

- [Native developer through-line](docs/plans/2026-09-27-native-developer-through-line.md)
- [Canonical EPR metadata and Git bridge design](docs/specs/2026-06-29-canonical-epr-meta-git-bridge-design.md)
- [Composition snapshots and canonical citations](docs/specs/2026-06-29-epr-meta-composition-snapshot-canonical-cites-design.md)
- [Elohim schema and trailer vocabulary](docs/schemas/elohim-protocol-manifest.md)
- [Historical roadmap](docs/plans/README.md)

## License

MIT OR Apache-2.0, following gitoxide's dual license. Brit builds on the work of
Sebastian Thiel and the gitoxide contributors.
