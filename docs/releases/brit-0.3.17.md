# Brit 0.3.17

Brit 0.3.17 adds a machine-readable identity for tool stores probing a candidate binary.

## What 0.3.17 contains

- **Version and help displays skip feedback capture.** A successful display spawns no
  recorder and writes no feedback marker or spool entry. Usage errors still capture
  the `refused` outcome.
- **Recorder timeouts retry per feedback root, session, and recorder identity.** The
  2 s recorder wait still applies. The retry delay starts at 30 s, doubles after each
  consecutive timeout up to 15 minutes, and resets after a successful capture.
- **`brit --version --json` prints one compact JSON line.** The fields are `id` (always
  `brit`), `version`, `sourceCommit`, `sourceState`, and `frontendPresets` (an array).
  The exact forms `brit --json --version`, `brit -V --json` and `brit --json -V` print the same line.
- **The text version layout is pinned.** `brit -V` prints exactly `brit <version>`.
  `brit --version` prints that line followed by `source HEAD: <commit>`,
  `source state: <state>`, and `frontend presets: <features>`, one line each.
- **The release archive's `binary_sha256` in `BUILD-INFO.txt` names the release.**
  The version and source HEAD are labels. A local build between releases reports
  the last bumped version.
- **CI checks `brit feedback claims --json` against the vendored SDK producer-declaration schema.**
  The schema comes from elohim commit `6dc3c80d` and has SHA-256
  `34ddd66772b23c7f74a25aad0f69a8a0d336e182b6b2938dd4cfdf7cabc733e6`.

## Allocated versions

| Crate | 0.3.16 release | 0.3.17 release |
| --- | --- | --- |
| TODO | | to be allocated at release |
