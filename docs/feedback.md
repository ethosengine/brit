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
when the recorder refuses. The default recorder wait limit is 2 s.

Both directories have the same limits:

| Store | Limit |
| --- | --- |
| `feedback-markers/`, `feedback-notices/` | Brit enforces 4096 entries per directory when writing success, timeout, and notice markers. At the limit, Brit removes regular files last modified more than 7 days ago and leaves `*.lock` files in place. If the directory is still at 4096 entries, Brit skips writing the marker. A recorder may run again or a notice may print again. |
| `feedback-spool/` | 256 `.json` records, at most 1024 bytes each. See [Spool v1](#spool-v1). |

## Detached recorder (0.3.20)

Brit sets `EPR_FEEDBACK_CEILING_MS=30000` on every recorder process. On Unix,
when both `CI` and `GITHUB_ACTIONS` are unset or empty, Brit starts the
recorder in its own process group with the feedback root as its working
directory. Stdin and stdout go to the null device. Brit truncates
`brit/feedback-markers/inflight-<K>.stderr` in the cache and directs the
recorder's stderr there. If the recorder exits before the deadline, Brit
handles its exit as usual and uses the file's first line for any gap
diagnostic. If the wait returns an error, such as when ignored `SIGCHLD`
causes the child to be reaped automatically, Brit treats the status as unknown
and leaves the command's result intact. In either case Brit removes the
stderr file and any in-flight marker.

If the recorder is still running after 2 s, Brit publishes an in-flight
marker atomically at `brit/feedback-markers/inflight-<K>.json` and returns
while the recorder continues. Brit prints `brit: feedback recorder still
running; continuing in background` once per root and session. Detaching
writes no timeout gap and leaves the timeout backoff alone. `K` is the first
32 hex characters of SHA-256 over the canonical root's native path bytes,
framed by a little-endian `u64` byte length. Root resolution uses the same
fallbacks as timeout keying.

The in-flight marker contains only process facts in the person's private
record area.

| Key | Value |
| --- | --- |
| `v` | `1` |
| `pid` | Recorder process ID as a `u32`. |
| `start` | Process start time as a `u64`. Linux uses field 22 of `/proc/<pid>/stat` in clock ticks. Brit stores `0` when start time is unavailable, including on macOS. |
| `exe` | Canonical executable observed through `/proc/<pid>/exe` at the 2 s detach deadline on Linux, after a launcher may have called `exec`. Brit uses the canonical launched path when it cannot read the observed path. |
| `spawned_at` | Spawn time in RFC 3339 UTC seconds with a `Z` suffix. |
| `ceiling_ms` | `30000`. |

For a later capture on the same root, Brit checks the marker before spawning.

- On Linux, a live PID with a matching start time is in flight. Until more
  than twice the ceiling has elapsed since `spawned_at`, Brit defers the
  capture without checking the executable, spawning a recorder, or writing
  a gap.
- Once that time has elapsed, Brit sends SIGTERM only if the PID is alive,
  its start time matches, and the current canonical `/proc/<pid>/exe`
  matches `exe`. The signal uses a PID file descriptor to target the
  verified process across PID reuse. Brit defers the capture even if the
  signal cannot be delivered. On delivery it prints `brit: feedback recorder
  exceeded its ceiling; sent it SIGTERM` once per root and session.
- On macOS and other Unix platforms without a start time (`start: 0`), a
  live PID defers the capture until more than twice the ceiling has elapsed.
  Brit never signals a recorder whose start time is unavailable.
- If the process has exited, Brit silently removes the marker and stderr
  file and proceeds with capture.
- A start time mismatch, an overdue live PID without a start time, or an
  overdue executable that differs or cannot be read causes Brit to remove
  the marker and stderr file and proceed without signalling. Brit prints
  `brit: feedback recorder marker could not be verified; removed it` once
  per root and session.

Brit holds a root-scoped startup flock while it checks for an existing recorder,
starts one and publishes its detached marker. A waiting invocation takes the
lock and reads the marker before deciding whether to defer. The recorder does
not inherit the lock. If Brit dies before publishing the marker, the kernel
releases the lock and a subsequent invocation may start a second recorder.

Single-recorder operation is best effort. A launcher that execs after the
two-second observation can leave the original process alive with a different
executable. Once twice the ceiling has elapsed, an invoking Brit can reclaim
that marker and start a second recorder while the first is still running.
The same overlap is possible with an overdue live process whose start time is
unavailable. Recorders sharing a store must coordinate their writes and drain
deferred records safely even during such overlap.

An epr that ignores the ceiling is subject to the SIGTERM check only when a
later Brit capture runs for that root. Without another capture, Brit places
no bound on the recorder's lifetime. A recorder that also ignores SIGTERM
can continue after the check.

Deferred captures go to `brit/feedback-deferred/<32 hex>.json` under the same
resolved state directory as the spool, with the same permissions and
temporary-file cleanup. The name uses the first 32 hex characters of SHA-256
over the length-framed invocation, claim ID, and decimal Unix nanoseconds of
the capture time. Brit publishes records atomically without overwriting.
Each record contains `v: 1`, `at` (RFC 3339 UTC seconds with a `Z` suffix),
`producer: "brit"`, `operation`, `outcome`, `invocation`, `elapsed_ms`
(a `u64`), `root` (canonical path), `claim`, and `emitter`. These are the
capture values for the recorder. The directory holds at most 256 JSON records
of at most 1024 bytes each. Brit drops a capture if it exceeds the byte limit
or the directory is full and issues a spool-full notice with the usual quiet
rules. A stored deferred capture counts toward the existing success
deduplication for the emitter, claim, outcome, and session.

On Windows and with either CI variable nonempty, Brit retains the 2 s wait,
recorder kill, timeout gap, and backoff. On every platform,
`EPR_FEEDBACK_SYNC=1` extends the wait for a spawned recorder to 30 s and
uses the same kill, gap, and backoff if it times out. Other values leave the
default wait in place. SYNC leaves the recorder inputs and record formats
unchanged.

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
Run both probes with `EPR_FEEDBACK_SYNC=1` so newly spawned recorders have
up to 30 s to complete before Brit returns.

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
