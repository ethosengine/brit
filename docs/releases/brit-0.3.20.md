# Brit 0.3.20

Brit 0.3.20 lets local Unix feedback recorders continue after the command
returns.

## What 0.3.20 contains

- **Local Unix capture detaches after two seconds.** Brit publishes an
  in-flight marker and defers subsequent captures for the same root while
  it can verify the original recorder is running.
- **Every recorder gets a 30-second ceiling.** Set `EPR_FEEDBACK_SYNC=1` to
  wait up to 30 seconds for a spawned recorder, including during feedback
  qualification. CI and Windows keep their two-second default timeout.

See [Detached recorder](../feedback.md#detached-recorder-0320) for the
marker, deferred record, and timeout behavior.

## Allocated versions

| Crate | 0.3.19 release | 0.3.20 release |
| --- | --- | --- |
| `brit-cli` | 0.3.19 | TODO |
