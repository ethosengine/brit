# Brit 0.3.20

Brit 0.3.20 adds peer workspaces for independently governed repositories and
lets a local Unix feedback recorder finish after the initiating command returns.

## Peer workspaces

- Run `brit peer attach ../sibling` once and inspect the relationship from
  either checkout with `brit peer status`. Each team keeps its own branches
  and release pins. A consumer can register a nested gitlink explicitly and
  inspect its accepted selection even when its sibling checkout is offline.
- Run a tracked integration check against the sibling with `brit peer check`.
  The check reports the dependency path and Git blob it loaded. Brit compares
  those with the selected checkout and records both revisions. A dirty checkout
  yields a local observation.
- Use `brit peer graph` and `brit peer materialize` with a scope file to
  reconstruct a consumer's nested dependency layout from available local
  repositories. A repeat run preserves edits in materialized checkouts.
- Before checkout, `brit peer resolve` can verify an addressed invitation
  against an independently trusted founding key and the holder's locally
  supplied records. The reading is pinned to the signed envelope. Optional
  first-parent history disclosure includes commit metadata such as author
  names, messages and tree IDs. It requires a grant to the recipient.
- Proposal review, sharing and discovery require a compatible peer-enabled EPR
  installation. Each repository's accepted governance records determine who
  can approve its changes. Attaching two checkouts confers no approval rights.

[Peer workspace commands](../../README.md#work-on-two-repositories-in-one-workspace)
and [repository identity and invitations](../../README.md#resolve-a-repository-before-checkout)
give runnable examples.

## Feedback recording

- **Local Unix capture detaches after two seconds.** Brit publishes an
  in-flight marker and defers subsequent captures for the same root while
  it can verify the original recorder is running.
- **Synchronous capture can wait up to 30 seconds.** Set
  `EPR_FEEDBACK_SYNC=1` to request that wait, including during feedback
  qualification. CI and Windows keep their two-second default timeout.

Brit writes deferred captures locally. Draining them requires an EPR recorder that understands that format. The previously tested EPR build at `4c293710` supports direct capture. An upgrade or rollback should preserve the pending records for a compatible reader.

[Detached recorder](../feedback.md#detached-recorder-0320) describes the
marker, deferred record and timeout behavior.

## Allocated versions

| Crate | 0.3.19 release | 0.3.20 release |
| --- | --- | --- |
| `brit-cli` | 0.3.19 | 0.3.20 |
| `brit-epr` | 0.2.8 | 0.2.9 |
| `brit-build-ref` | 0.1.16 | 0.1.17 |
| `brit-graph` | 0.2.11 | 0.2.12 |
| `gitoxide` | 0.61.12 | 0.61.13 |

The CLI requires the new repository types in `brit-epr`. The
`brit-build-ref` and `brit-graph` archives carry updated dependency locks.
The `gitoxide` archive includes the updated root README.
