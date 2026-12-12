---
id: brit-local-developer-cutover
status: proposed
date: 2026-09-26
---

# Brit local developer cutover

## Decision and measured baseline

Qualify `92f5fafef2cc1b470f074d51919ff3741e61490e` (current brit `main` and the Elohim `dev` gitlink on 2026-09-26). The first sprint builds toward **A, developer entry-point cutover**. Git remains an explicit, inspectable bridge for object storage, transport, and the parent repository's fast-forward integration. **B, canonical authority cutover**, requires an independent fresh-peer restore and is not implied by A.

The existing `gitoxide` package builds `brit` from `src/gix.rs`; `brit-cli` builds `rakia` and advertises build-graph verbs. `ethosengine/rakia` owns `rakia-core` and `rakia-brit` and describes a future `rakia-cli`. The public developer command will be one `brit` executable owned by package `brit-cli`, combining the gitoxide-backed repository verbs with EPR and gate verbs. Rakia remains the build-domain command and its CLI ownership moves to the rakia repository; preserve a documented compatibility period for the current `rakia` executable and its scripts. `brit-build-ref` and `brit-verify` remain first-party specialist tools until their functions are exposed through `brit`; they do not become alternate meanings of `brit verify`. There will be no `git` shell alias.

The current `brit` can inspect, clone, and fetch, but its CLI journey tests explicitly say `brit push` is absent and `brit commit` does not create a commit. `brit-build-ref::meta::seal` collects only immediate regular files and stores their CIDs in a metadata object; `verify` checks that object's CID, not the file bytes. The attestation commands use `repo/.git/brit/agent-key`, which fails in a linked worktree because `.git` is a file. `reach_cmd` collects ref names, and `compute_reach` checks only whether the corresponding lists are nonempty. Parent `pre-push` calls `plan --target origin/dev`, although current `rakia` accepts `--since` or `--files`, and the helper swallows failures. These are measured implementation boundaries, not completed delivery claims.

Local disposable probe: `meta seal` returned `bafyreiceuhaesin2rpqge2rbwfnssukf5sjd5riuafvy2gubwtogtlfzgq`; after both an immediate file and a nested file changed, `meta verify --cid` still returned exit 0. In a linked worktree, `meta seal` returned exit 1 (`Not a directory`) on its `.git` file. These are failing acceptance probes for tasks 2 and B1, not reasons to modify the source checkout during qualification.

The installed `brit-verify` binary returned exit 3 (`Failed to load the git configuration`) on both a disposable repository and the brit source repository; clearing system/global Git config did not change it. Its `--help` is parsed as a revision and also returns exit 3. Do not count this tool as a working pillar gate until a real commit fixture verifies both valid and invalid trailers with the intended exit codes.

The installed `rakia plan --target origin/dev` returned exit 2 (`unexpected argument '--target'`), confirming that the current parent pre-push invocation cannot produce the intended plan even when the binary is present. The helper currently converts that failure into exit 0.
With the newly installed prefix first on PATH, the parent helper selected `brit plan --target origin/dev`; `brit` rejected the `plan` subcommand with exit 2, then the helper printed an advisory warning and returned exit 0. That is the current end-to-end enforcement behavior.
`rakia --version` prints `brit 0.1.1`, while `brit-build-ref --version` is unsupported. The command migration must make these install and diagnostics contracts unambiguous.

Brit CI run [35954632462](https://github.com/ethosengine/brit/actions/runs/35954632462) succeeded on that SHA, including `Tests pass` and the Nexus publication job. `Tests pass` deliberately excludes publication and several upstream parity/platform jobs; inspect their individual jobs. The Nexus index lists `brit-epr`, `brit-graph`, `brit-build-ref`, and `brit-cli` 0.1.1; `brit-verify` is `publish = false`, and no brit GitHub binary release is listed. The inherited release workflow still archives `gix`/`ein` as `gitoxide-*`. The `gix-main` mirror matched upstream at `d9f7c859…` when checked, while brit `main` was 76 upstream commits behind that mirror and had 164 fork-side commits since their merge base. Those upstream commits include linked-worktree creation in `gix`; inspect and integrate that implementation before writing a competing one. Mirror health is separate from integration health.

## P2P design gate for this plan

Sprint A introduces no new persistent protocol entity, DHT entry, HTTP route, or sync message. Git blobs, trees, commits, refs, and the index are explicit bridge data, with Git as their operational source of truth during A. Existing `EprMeta`/`NodeSeed` shapes use content-derived CIDv1; `NodeSeed` is a local snapshot claim until all referenced bytes can be restored. A signed evidence object is a candidate Notarized (A) artifact, but a local signature or Git ref alone is **not** DHT witnessing. The signing secret is Private (B). The evidence must bind the exact commit/tree, validator identity and version, input fingerprint, result, signer, and the parent's target; a rejected or stale result cannot authorize a ref move. Use the parent's participant identity and recovery mechanism after verifying its binding rather than equating a fresh ed25519 key with `agent_cid`.

For B, inspect the existing `Content` and attestation subtype in elohim DNA `content_store_integrity`, its `content_store` coordinator, post-commit signal, SQLite and Automerge projections before proposing any new type or route. A new integrity type would move the DNA hash; a coordinator-only change would not. Estimate the repository's one-year commit and branch-head volume before making any item a recurring DHT head. Thousands of per-commit heads would incur sweep, Kad re-provide, election and conductor costs; evaluate a composite repository root or corpus digest with declared branch heads instead. The future canonical artifact address is a CID; Git OIDs remain bridge addresses. Git remote transport is the A pilot's explicit transport; B must confirm current libp2p/iroh `auto` affinity and byte availability independently of DHT witnessing. The B gate must also name its signer authority, exact head-selection rule, network stakes, counter-evidence floor, consent boundary and what participation an outside observer can infer. No public participation index is introduced by A.

## Sprint 1: safe local authoring slice (10 working days target)

Use the existing `tests/cli-journey` fixture/runner and `tests/cli-test-page`; make missing binaries a test failure, since the current journey tests can silently return success when `target/release/brit` is absent. On this machine, all 16 `tests/cli-journey/tests/brit.rs` cases printed `skipping: brit binary not built` and then reported `ok`, despite an installed binary in the external target/prefix. Count them as unrun CLI coverage. Run the new journey on Ubuntu x86_64 in brit CI. This machine is Linux x86_64 with 15 GiB RAM; its default Rust is 1.93.1, but the locked `brit-cli` dependency `kstring 2.0.5` requires at least 1.96, so use its already-installed Rust 1.98.1 for a complete first-party run. Use an external `CARGO_TARGET_DIR`, `RUSTFLAGS=""`, `--locked`, and one Cargo build job for the native build. Existing macOS and Windows matrix legs remain visible; the cutover pilot is Linux x86_64 until the same journey passes on another platform.

The parent `dev-system-equilibrium` habit already records the brit pin as one attested input. Attach measured A-gate evidence to that acceptance chain when the pilot runs; this plan neither flips its status nor creates a second readiness register.

### 1. Make the command and installation contract coherent (1–2 days)

- **Outcome:** `cargo install --path brit-cli --bin brit` installs the daily developer tool; `brit --help` names repository, evidence and gate groups without conflating `brit verify` (object integrity), pillar validation, and authorization. Existing `rakia` build scripts have a versioned migration path to the rakia-owned CLI.
- **Owner/boundary:** `Cargo.toml`, `src/gix.rs`, `brit-cli`, `elohim/rakia` interface; reuse gitoxide command modules and `rakia-core`/`rakia-brit`. Preserve internal crate modularity; do not rename an executable in isolation.
- **Dependency:** current binary/package map and rakia owner review. **Failing acceptance test:** an isolated PATH with only the new prefix resolves one `brit`, `brit --help` exposes the intended groups, and a versioned `rakia plan --since` compatibility call still works; today the package/binary names disagree.
- **Verify:** `cargo test --locked -p brit-cli`, `cargo install --locked --path brit-cli --bin brit --root <fresh-prefix>`, `brit --help`, `rakia --help`. Add a first-party minimum-toolchain or locked-install check: `brit-cli` declares Rust 1.82 yet its locked `kstring 2.0.5` needs 1.96. Include a real repository smoke for the installed `brit-verify` tool before migrating that function; its current config-load failure is not caught by its build. **Closure evidence:** binary path/hash, source SHA, command inventory, migration table for every parent hook/CI call, and a CI job that installs the shipped artifact.

### 2. Own the staged transaction in two worktrees (3 days)

- **Outcome:** a developer can select paths, inspect exactly the index that will become the commit, create that commit, switch and recover without touching unrelated dirty files. A submodule pin remains a gitlink, not a copied directory.
- **Owner/boundary:** `brit-cli` porcelain over `gix-index`, `gix-worktree`, `gix-submodule`, refs and commit writing; first inspect the linked-worktree creation code already on `gix-main`. Resolve Git common-dir and per-worktree index with gix instead of `repo/.git` joins. Git object storage remains the A bridge.
- **Dependency:** task 1. **Failing acceptance test:** two linked worktrees and an unrelated dirty file; stage a named file plus the brit/rakia submodule pin, inspect the staged diff, commit, interrupt before ref update and recover. Compare tree OIDs, modes, symlink and gitlink entries with stock Git; no unrelated path or lost index state.
- **Verify:** `cargo test --locked -p cli-journey --test brit` plus a new fixture case through its shared isolated Git runner. **Closure evidence:** before/after index and ref OIDs, captured recovery transcript, and stock `git show --raw` parity.

### 3. Bind attribution and evidence to the exact revision (3 days)

- **Outcome:** the author and required checker are attributable across clone/worktree boundaries, with a documented key recovery path. An unrelated, stale, failed, forged or wrong-target proof is rejected.
- **Owner/boundary:** `brit-epr` signing/attestation, `brit-build-ref` storage and ref manager, parent's existing identity resolver; use the current CID codec. Keep personal key material outside `.git` and never infer human standing from an arbitrary public key.
- **Dependency:** task 2 and an explicit identity-binding decision recorded against the parent's current mechanism. **Failing acceptance test:** sign evidence for commit A, change to B, then attempt to qualify B with A's proof; repeat with failed result, modified bytes and an unauthorized signer. All fail before publication; a valid proof survives a second worktree and a recovered profile.
- **Verify:** `cargo test --locked -p brit-epr -p brit-build-ref` plus isolated CLI journey fixtures. **Closure evidence:** signed CID, exact subject OID/CID, signer binding, verification transcript, recovery exercise and an explicit revocation/rotation answer.

### 4. Run the local authoring pilot and measure what remains (1–2 days)

- **Outcome:** one developer completes tasks 1–3 with brit in a disposable Elohim-shaped repository; a second worktree verifies the result with unrelated dirty files present. No push to the real `dev` branch occurs in this sprint.
- **Owner/boundary:** `tests/cli-journey`, `tests/cli-test-page`, brit CI `test-journey`; retain the existing parent gates as a fixture, not a copied governance stack.
- **Dependency:** tasks 1–3. **Failing acceptance test:** the full authoring half of the acceptance story currently requires stock Git stage/commit and cannot bind required evidence to that revision.
- **Verify:** the new `brit` journey in CI plus a local one-job replay on this Linux machine. **Closure evidence:** captured test page, exact CI run/SHA, local receipt and a list of delegated Git operations still visible to the user.

## Follow-on A gate: publication and parent integration (estimated 4–6 days)

### 5. Make the parent boundary fail closed

- **Outcome:** `brit integrate dev` checks the exact candidate revision against the current parent target, runs every required EPR and project quality gate, and fast-forwards only after valid evidence. A second developer fetches and verifies it. Git fetch/push may remain the named bridge backend.
- **Owner/boundary:** brit CLI publication flow, parent `.husky/pre-push.bash`, `genesis/orchestrator/scripts/brit-helper.sh` and `gate-runner.mjs`; fix `--target` versus `--since` and stop treating `brit` and `rakia` as interchangeable. Preserve `epr ready`, codegen, format, tests and sweettest policy. Use exact candidate and target OIDs, not ambient `HEAD` after a race.
- **Dependency:** Sprint 1 evidence and task 3 signer binding. **Failing acceptance test:** invalid evidence or a failing gate currently exits the helper successfully; a target move during the check must refuse publication and permit a safe retry.
- **Verify:** a disposable bare remote, two clones/worktrees, parent hook fixture, `git merge-base --is-ancestor`, and stock `git fetch`/`git fsck`; then brit CI plus the parent project gate for touched files. **Closure evidence:** rejected and accepted transcripts, target OIDs, CI URL, and the retriever's independent verdict.

### 6. Pilot, release, rollback

- **Outcome:** opt-in brit PATH on one Linux developer machine, with a documented return to stock Git that preserves index, refs, notes and worktrees. No automatic alias or production infrastructure change.
- **Owner/boundary:** brit install/release workflow and Elohim developer instructions. Repair inherited `release.yml` asset names, checksums and install command before promising binary delivery; publish nothing from this plan.
- **Dependency:** task 5 and exact-SHA CI plus a fresh-consumer Nexus check. **Failing acceptance test:** a fresh machine cannot install a brit binary from a GitHub release today, and the parent helper would select an unrelated older PATH binary.
- **Verify:** `cargo install --locked` into a fresh prefix, checksum verification, full two-developer acceptance story against a disposable remote, then rollback and replay with stock Git. **Closure evidence:** install manifest, hashes, platform asset list, accepted/rejected run IDs, rollback transcript, and operator sign-off for a real `dev` pilot.

Milestone A is green only when tasks 1–6 pass, including the interrupted-operation, invalid-proof and second-developer checks. A green `Tests pass` job or a successful local commit alone is insufficient. Roll back by removing the opt-in PATH entry and using stock Git against the unchanged bridge repository; preserve all refs and evidence for diagnosis. Do not rewrite shared history.

## B boundary: canonical authority (separate program)

1. Complete a recursive content closure for blobs, trees, symlinks, modes, gitlinks and binary bytes. `seal` must store every referenced byte, detect missing/corrupt objects and restore without the original checkout. Test `seal → remove original → restore → compare` against a fresh store.
2. Define the canonical version DAG and signed, explicitly selected heads using existing EPR types and the full P2P design gate. A head's authority must be declared by the relevant community; newest timestamp never chooses it. Measure one-year head costs and keep high-cardinality commits out of recurring DHT head sweeps.
3. Prove peer retrieval and verification over the current transport architecture, including unavailable peer, invalid witness and counter-evidence cases. Git notes or a forge cannot be the only surviving evidence store.
4. Round-trip a fresh peer's restored content/history/evidence back to stock Git, continue work there, and export a consumable Git repository. Only then can Git be described as a projection rather than the authority.

Unresolved decisions before task 3 implementation: which existing Elohim participant identity/key service signs developer acts on a local machine; how its binding and recovery are proven; which parent checks are required for a path-scoped `dev` integration; and whether the eventual public Rakia CLI is installed from rakia or temporarily bundled during migration. Decide these with repository and operator evidence, record the answer in the task's acceptance fixture, and do not mint a second identity or governance registry.
