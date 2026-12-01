# Brit feedback

Brit publishes its claim declarations through `brit feedback claims` (one ID per
line) and `brit feedback claims --json`. Release archives ship the JSON as
`claims.json` and record its SHA-256 as `claims_sha256` in `BUILD-INFO.txt`.
The JSON object has a `claims` array and a `cures` array.

A claim ID has the form `<producer>/<claim>[:<param>]`, for example
`brit/capability-absent:cherry-pick.range`. IDs are compiled into Brit and are
append-only. A parameter can name a canonical verb or form, such as
`cherry-pick.range`, or a declared cause, such as `timeout`. Input values such
as paths, revisions, and remotes never enter an ID.

Each declaration contains these fields.

| Field | Meaning |
| --- | --- |
| `id` | The published claim ID. |
| `asserts`, `contradictedBy` | One sentence each describing the claim and what would contradict it. |
| `validityHorizon` | An ISO 8601 duration, currently `P14D` (14 days). |
| `supersedes` | Earlier claim IDs superseded by this declaration. Those IDs stay in the table. |
| `clears` | Clearing conditions drawn from `release-current:<tool>`, `release-at-least:<tool>@<ver>`, `path:<p>`, `bound:<measure@v>`, and `observed`. |
| `polarity` | `negative` or `positive`. |
| `severity` | `trace`, `debug`, `info`, `warn`, `error`, or `fatal`. |
| `weight` | A small nonnegative integer. |
| `ceiling` | `device`, `steward`, `collective`, or `commons`. Brit uses `device` or `steward`. |
| `retireWhen` | An optional retirement condition, serialized as `null` for every current row. |
| `cure` | Optional short action text, omitted when absent. |

Each reviewed entry in `cures` has five required fields. `claim` is a declared
ID. `release` is a Brit version. `state` is `cured` or `withdrawn`. `cite` points
to the commit, landing, or note with the root-cause analysis. `summary` is one
plain-text sentence. Both states require a citation and a summary.

The list is cumulative from the floor release 0.3.10 and is append-only. Each
claim has at most one entry per release. Releases are ordered by semantic-version
precedence. A claim's state comes from its latest entry by release in the
declaration of the head release the device has taken. Brit currently ships an
empty list.

When a mapped form completes successfully and the claim's latest entry is
`cured`, Brit also captures that claim with outcome `passed`. The parsed
`cherry-pick` actions map to the published
`cherry-pick.single`, `.range`, `.list`, `.continue`, `.abort`, `.skip`, or
`.status` capability claim.

## Local capture and markers

Capture is enabled by `EPR_FEEDBACK_ROOT` or a `.epr-meta/feedback-policy.json`
in the working directory or an ancestor. Brit passes `EPR_FEEDBACK_CLAIM` and
`EPR_FEEDBACK_EMITTER` to `epr feedback capture` in the child environment. The
argument list is unchanged from earlier releases. Its `--operation` word comes from the
closed vocabulary every installed recorder accepts (`status`, `log`, `help`, `version`,
`surface`, `parse`, `bridge`, `guard`, `build`, `snapshot`, `context`, `integrate`, `init`,
`clone`, `fetch`, `push`, `pull`, `add`, `commit`, `diff`, `branch`, `switch`, `merge`,
`rebase`, `restore`, `tag`, `remote`, `submodule`, `other`), and any other command is sent
as `other`. The claim names the command exactly. The
emitter is `EPR_BIN_RECORD` when set, otherwise
`unrecorded:<version>+<sha12>`. When the build SHA is `unavailable`, the
fallback is `unrecorded:<version>+exe.<sha12>` using SHA-256 over the running
executable, cached by canonical path, size, and mtime.

Brit uses the first nonblank session value from `ELOHIM_SESSION_ID`,
`CLAUDE_SESSION_ID`, `CLAUDE_CODE_SESSION_ID`, `CODEX_THREAD_ID`, and
`CODEX_SESSION_ID`. A nonblank `EPR_FEEDBACK_INVOCATION` further scopes the
session. The key hashes the trimmed session value and, when present, a NUL
separator followed by the trimmed invocation. Brit prefixes that hash with
`session-` or `invocation-`. With neither variable it uses `day-<UTC epoch day>`.

Brit uses `XDG_CACHE_HOME` for markers and notices and `XDG_STATE_HOME` for
the spool when the respective variable is absolute. Otherwise, Brit uses
`.cache` or `.local/state` under an absolute `HOME`. On Windows, if `HOME` is
unset, empty, or relative, Brit uses the same subdirectory under the Windows
profile directory if it is absolute. Without an applicable absolute path,
Brit has no local capture directory for that store.

A successful capture creates a marker in `brit/feedback-markers/` under the
resolved cache directory. The marker key includes the session, emitter, claim
(including its producer), and outcome. Brit skips the recorder when the
marker exists. Gap notices use marker files in `brit/feedback-notices/` under the
same cache directory, one per session, feedback root, and recorder failure cause.

After a timeout, a retry marker in `brit/feedback-markers/` stores the
consecutive-timeout count. Its modification time records the last timeout.
Brit waits 30 s before retrying, doubles the delay for each consecutive timeout,
and caps it at 15 minutes. A completed capture clears the retry marker, including
when the recorder refuses. Each recorder attempt still has a 2 s wait limit.

Both directories have the same limits:

| Store | Limit |
| --- | --- |
| `feedback-markers/`, `feedback-notices/` | 4096 entries each. At the limit, Brit removes regular files last modified more than 7 days ago and never removes `*.lock` files. If the directory is still at 4096 entries, Brit skips writing the marker: the recorder may run again, or the notice may print again, but no record is lost. |
| `feedback-spool/` | 256 `.json` records, at most 1024 bytes each. See [Spool v1](#spool-v1). |

## Qualification pair

`epr feedback qualify` runs both probes in a local repository. The same
contract applies with one commit or an unborn HEAD.

| Command | Exit code | Recorder operation | Recorder outcome |
| --- | --- | --- | --- |
| `brit status --no-write` | 0 | `status` | `passed` |
| `brit log --unknown-secret-option` | 2 | `log` | `refused` |

The status probe records claim `brit/command:status`, leaves `.git` and the
worktree untouched, and needs no network. The refusal keeps the unknown
option text out of the recorder input. For the same emitter, a successful
capture is recorded once per claim, outcome, and session. A fresh session ID
records it again. The `qualification_pair_contract` test pins this behavior.

## Spool v1

An unavailable recorder is recorded in `brit/feedback-spool/` under the
resolved state directory. The filename is the first 32 hex characters of
SHA-256 over the session key and recorder identity, followed by `.json`.
Each hash input is framed by its byte length as a little-endian
`u64`. The inputs are the session key, the canonical path's native encoded bytes,
the size as a little-endian `u64`, and mtime as little-endian signed Unix
nanoseconds (`i128`, empty when unavailable). If the executable is missing,
the inputs after the session key are replaced by the bytes of `missing`.
When the recorder is missing or cannot be spawned, Brit skips further spawns for
that session and recorder identity while its record exists. A changed path, size,
or mtime is eligible for another attempt.

Timeout gaps and their retry markers include the feedback root. Brit hashes the
session key and the root's native encoded path bytes using the same length
framing, then uses `timeout-<hex digest>` in place of the session key for filename
hashing. Brit resolves the root to its canonical path when possible and falls
back to an absolute path or the supplied path. The spool uses the same
`<32 hex characters>.json` naming and record fields for all gaps. The retry
marker controls the delay independently of the pending record. Brit leaves older
session-wide timeout files for EPR to drain and ignores them for suppression.
If an older timeout occupies the session-wide filename when a spawn fails,
Brit uses `<session key>\0unavailable` for the new failure's filename hash.

A recorder that *refuses* a record is not unavailable: it may accept others. Its
record is keyed on the session key and the claim ID (`<session key>\0<claim id>`
in place of the session key above), so only that claim is not retried in the
session, and other claims are still captured.

Each file is one JSON object, at most 1024 bytes, written to a temporary file
in the directory and published atomically without overwriting an existing record.

| Key | Value |
| --- | --- |
| `v` | The integer `1`. |
| `claim` | `epr/recorder-unavailable:<cause>`. |
| `cause` | `not-found`, `timeout`, `refused`, or `spawn-failed`. |
| `at` | RFC 3339 UTC timestamp at seconds precision, ending in `Z`. |
| `emitter` | The emitter passed to the recorder. |
| `session` | The lowercase hex SHA-256 of the session key. |
| `recorder` | An object with `path` (resolved path or `null`), `size` (bytes or `null`), and `mtime` (Unix seconds or `null`). |
| `stderr` | The recorder's first stderr line, truncated to 256 bytes at a UTF-8 character boundary, or `null`. |

`stderr` and `recorder.path` are open fields that never cross devices. To fit
the size limit, Brit may shorten or omit `stderr` and set `recorder.path` to
`null`. Brit leaves spool files for EPR to drain. Under the spool lock, Brit
removes regular files with names starting with `.tmp` that were last modified
more than an hour ago. It keeps `.json` records and counts only those records
toward the limit. When the spool already has 256 records, a recorder failure
leaves no spool record. Brit reports the full spool in place of the gap notice,
subject to the same quiet settings and session, root, and cause marker. A local
cache marker preserves the cause and suppresses repeat spawns, with the same
backoff as a spooled timeout and the existing session or claim scope for other
failures.

Che workspaces wipe `$HOME` at restart, and `XDG_STATE_HOME` may be unset.
Spool files can therefore disappear on restart. That loses notices, never
command correctness.
