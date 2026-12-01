# Brit 0.3.18

Brit 0.3.18 handles submodule pin changes when switching branches and fetching pinned commits.

## What 0.3.18 contains

- **`brit switch <branch>` accepts a changed pin at an existing gitlink.** It writes the
  destination pin to the superproject index and leaves the submodule checkout untouched.
- **`brit submodule update --init <path>` can fetch a pin reachable only from a tag.**
  It fetches remote tags if the default fetch leaves the pin missing, then tries the
  object ID directly if needed. The tag fetch is not forced, so a local tag that differs
  and cannot fast-forward is kept. A pin no served ref contains still refuses, naming the
  commit.

## Allocated versions

| Crate | 0.3.17 release | 0.3.18 release |
| --- | --- | --- |
| `brit-cli` | 0.3.17 | 0.3.18 |
| `gitoxide-core` | 0.64.11 | 0.64.12 |
| `gitoxide` | 0.61.11 | 0.61.12 |
