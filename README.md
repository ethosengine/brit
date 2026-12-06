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

If optional EPR feedback capture fails, Brit reports its cause on stderr once
per session. Use `brit --quiet <command>` or set `BRIT_QUIET=1` to suppress the
notice while still attempting capture. Brit uses the declared EPR session ID
or the exported Claude or Codex session ID when available. Without an exported
ID, Brit reports at most once per UTC day. The notice markers live in the
user's cache directory.

### Search committed content

Use `brit grep <pattern> <rev> [-- <pathspec>…]` to search a revision without
reading working files. `brit grep <rev> -- <pattern>` also works. Add `-n` for
line numbers, `-i` to ignore case, `-l` for file names, `-F` for literal
patterns or `-E` for extended regular expressions.

Use `brit log --oneline -S <string> [<rev>] [-- <pathspec>…]` to find commits
that change the number of occurrences of a literal string in a file. Moving
the string within a file preserves the count.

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
A check that loads several peer files can print `{"loaded":[{"path":"/absolute/path","blob":"<Git blob ID>"}]}`.
Brit verifies each file and records its checkout-relative path, sorted by path, in a version 2 receipt.
Add `--subject <sha256-hex-or-cid>` before `--` to bind the caller's closure to that receipt.
For reuse, compare the receipt subject with the expected closure and require `lastCheck.current`.
Portable receipts are limited to 16 KiB. Share version 2 receipts with a version 2 capable EPR reader.

`brit peer status` shows the peer-state directory and its source. Set an absolute `XDG_STATE_HOME`
on a persistent volume when the workspace discards home-directory state.

For a version 1 receipt, omit the subject and report one input.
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

### Resolve a repository before checkout

An invited reader can verify the repository using the founding CID, the original
steward's independently trusted public key, and a local copy of the holder's
CID-addressed records. Obtain the intended root and invitation CID through the
governing circle's addressed channel. Keep the recipient's private key on the
reader's device.

```sh
brit peer resolve "$root" --from "$invitation" --store ./holder-records \
  --trust-founder "$founder_public_key" --recipient-key ./reader.key
```

The result identifies the pinned envelope, NodeSeed, interfaces, governing anchor
and signed branch heads. It verifies the historical chain at that pin. The holder
directory may be copied offline. This command performs no network discovery.
After provisioning the checkout, `peer identity bind --help` shows how to enroll
it against an exact signed branch and founding Git commit. `peer identity show`
and `peer status` read enrolled evidence after the holder disconnects. Each
repository's governing evaluator still decides review and release standing.
`peer identity --help` lists the founding, envelope, rotation and invitation
operations.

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
recognized as the first argument or immediately after `--quiet`. A submodule
bridge also preserves leading Git options in the suggested command.

| Owned by `brit` (daily verbs; `brit --help` lists all) | Bridged to stock Git (exit 2) |
| --- | --- |
| `status`, `diff`, `show`, `log`, `add`, `restore`, `switch`, `commit`, `tag`, `branch`, `merge`, `rebase`, `clone`, `fetch`, `pull`, `push`, `worktree`, `maintenance` | `reset`, `rm`, `mv`, `stash`, `cherry-pick`, `revert`, `checkout` |
| `notes show [--ref <notes-ref>] [<object>]` | `notes add`, `notes list`, and other notes verbs |
| `submodule list`, `submodule update [--init] <path>...` | `submodule init`, `submodule sync`, pathless updates and options such as `--merge` |
| `build`, `snapshot`, `context`, `integrate`, `verify` | |

`brit submodule update --init <path>...` registers missing URLs and checks out
each named submodule at the gitlink recorded in the superproject's index. Brit
refuses unknown paths, local modifications, `--recursive` and `--remote`.
Presets without blocking transport bridge submodule updates to Git.

Transfer a single notes ref with `brit fetch <remote> refs/notes/X:refs/notes/X`
or `brit push <remote> refs/notes/X:refs/notes/X`. Brit accepts creation and
fast-forward updates and refuses wildcard notes refspecs.

`brit maintenance --dry-run` reports the current and planned pack counts
and the bytes in the input packs and indexes. `brit maintenance` combines
the smallest eligible packs to reach `brit.maintenanceTarget` (default 8).
It preserves every packed object, including objects known only to linked
worktrees, reflogs, or repositories that borrow this object store through
alternates. Loose objects and packs marked `.keep`, `.promisor`, or
`.mtimes` stay in place. Those packs count toward the target.
On Unix, a replacement combines packs with matching read permissions and
ownership. Stores with mixed permissions may take more than one run to reach
the target.

After a successful fetch, Brit attempts one maintenance batch if the pack
count exceeds `brit.maintenanceFetchThreshold` (default 24). It selects at
most 24 input packs and reports maintenance errors as warnings. Run
`brit maintenance` again to finish an interrupted consolidation.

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

## Found a repository

`brit init <directory> --key <steward-key> --store <objects>` creates a local
working repository and authors an empty, parentless founding commit. Use an
existing steward key. The JSON result gives the tagged genesis commit, original
steward and stable founding CID. Two projects founded with the same key get
distinct genesis commits. The local pointer is stored at `.git/brit/founding`.
If writing to the requested store fails, run the same command again to finish
with the founding already in the checkout. Reading invitations, steward
succession and elected heads are available through `brit peer identity`.

An existing Git history can acquire a founding through `brit peer identity
found` with its parentless commit. To join an addressed repository, use its
verified invitation and `brit peer identity bind`. To found a fork, use
`peer identity found --parent <root> --fork-nonce <nonce>`.

`brit --compat=git init [directory]` creates an unborn branch. It accepts
`--bare` and `-b <branch>` and preserves the branch and commits on ordinary
reinitialization. Both contracts run locally through Brit. The compatibility
contract covers these initialization effects. Its CLI rejects other Git init
flags. Scripts that depend on Git's precise diagnostics, template upgrades,
or alternative repository layouts can use stock Git.

The global selector precedes the command and applies to a single invocation.
`brit --cli-surface-json` lists each compiled top-level command’s purpose, default route and explicit Git contract, alongside named external Git bridges. Each supported Git contract links its executable evidence.
`existing-brit-command` identifies a command whose current behavior continues
through the existing dispatcher. `elohim` identifies an authored native
operation. For example, `brit snapshot seal` records a selected Git tree as an
immutable local content closure. A command with an undeclared Git contract
refuses the explicit selector before running.

## Stage and inspect local edits

```bash
brit add -- src/example.rs README.md
brit diff --cached                    # HEAD → index; --staged is an alias
brit diff -- src/example.rs           # index → working file
brit restore README.md                # copy the index version to the working file
brit restore --source HEAD~1 README.md # copy an older version to the working file
brit restore --staged README.md       # copy HEAD to the index and keep working bytes
brit commit -m "Describe the staged change"
```

Name literal files, optionally after `--`. Add supports additions, modifications
and tracked deletions. Restore works in the primary checkout and linked
worktrees. Combine `--staged --worktree` to restore both from HEAD or
`--source <rev>`. Each selected file must exist in the restore source.
These operations run locally without invoking Git. Directory or
interactive staging, pathspec patterns, custom filter/diff drivers and special
index states require stock Git. Plain `brit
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
