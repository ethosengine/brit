# Brit 0.4.4 candidate

Brit now holds derivation records from a future epoch for a newer reader,
even when those records introduce fields. A held record provides no
verification. Unknown fields in the current epoch, duplicate epochs and
malformed records still fail validation.

Fetch protects this device’s own derivation notes before transfer. It
identifies the local device in bound, chain-root and self-claimed standing.
If it cannot establish that identity, the derivation fetch fails closed.
Other note namespaces do not require this lookup.

The release pairs brit-cli 0.4.4 with brit-epr 0.2.14, brit-graph 0.2.19,
brit-build-ref 0.1.23, gitoxide-core 0.65.4 and gitoxide 0.62.4.
