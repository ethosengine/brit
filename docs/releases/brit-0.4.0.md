# Brit 0.4.0

Brit now uses Gitoxide 0.91. The update integrates 562 upstream commits through
`110d3abace8d` in [Brit's merge](https://github.com/ethosengine/brit/commit/ee935fd435b26a4dd6f1508ce23a0d1b17e6ffd9).

When a diff alternates between objects in several packs, Brit keeps the indexes
that answered recent lookups near the front of the search order. If maintenance
replaces a pack during a read, Brit retries the lookup against the updated set.

For shared repositories, fetch applies `core.sharedRepository` to received
packs, indexes and shallow metadata. Temporary keep markers remain private.
