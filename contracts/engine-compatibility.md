# Turso 0.8.4 compatibility and safety

## Baseline and reproduction

Run `nix-shell --run 'cargo run --locked -p engine-spike'` (or use Rust and
Python 3 directly). The harness creates and deletes only disposable fixtures.
No tursotui backend code is imported. `turso = "=0.8.4"`, default Cargo features
OFF, `fts` explicitly ON, and `experimental_index_method(true)` enabled on every
production database open, including read-only opens. Experimental multiprocess WAL
is enabled for coordinated source sessions; a protected standalone read-only
session uses legacy reading under held main/coordination locks.
`experimental_custom_types(true)` and `experimental_generated_columns(true)` are
enabled on every open too: without the first the engine shows the encoded form of a
custom type and accepts values its schema forbids; without the second one virtual
generated column stops the whole database from opening. Other experimental builder flags remain OFF. Turso is the only engine. See `docs/fts.md` for syntax, the
scoped compression dependency patch, and local-project validation.

Observed on Linux x86_64, Rust 1.95.0:

| Probe | Observed |
| --- | --- |
| Database/Connection/Statement Send + Sync | Compile-time assertions pass |
| Current-thread Tokio | Works on a dedicated OS thread |
| Typed bindings, NULL, text, blob, RETURNING | Round-trip passes |
| Empty CTE result metadata | Four columns available before stepping |
| table_info / table_xinfo | Supported |
| Foreign keys | OFF by default: application must enable and verify |
| Explicit transaction failure + rollback | Original row preserved; connection reusable |
| Dropped transaction | Autocommit false until reuse; deferred rollback observed |
| Contended connection | Busy after configured 50 ms; no retries performed |
| 100,000 recursive result rows | ~0.95 s drained in debug, no result retention |
| 1 MiB blob | Materialized by engine before application budget check |
| Two-process viewer, WAL flag off/on | Read succeeded with parent handle open; NOT proof of safe live writes |
| Qualified shared WAL readers/writers | Separate-process checkpoints, crash/restart, contention, optimistic conflicts, FTS updates and exact write accounting pass; see `docs/shared-access.md` |
| SDK mixed-mode admission | Raw SDK admits legacy/shared writers together; application OFD locks reject this before opening |
| Standalone read-only reservation | Main-file reader lock plus exclusive `-tshm` reservation prevent later legacy/native writers; source content preserved |
| Read-only reopen | Writes rejected; main and existing WAL bytes unchanged |
| Read-only missing path | Error, no file created |
| Corrupt file / Unix permissions | NotAdb / PermissionDenied |
| Closed standard SQLite fixture | Basic schema/row read through Turso passes |
| Local scratchpad/agenda/notification schemas | All-table browse, paging/filtering, typed edits and close rollback pass on synthetic Turso fixtures |
| Local clip-daemon native n-gram FTS schema | Open/reopen, indexed queries, generated edits, conflicts, constraint rollback and read-only byte preservation pass |
| Native FTS creation through the editor | Prepared CREATE INDEX/RETURNING/fts_match work; index creation and updates rejected in read-only mode |

## Decisions

- Dedicated serialized worker per database session, current-thread Tokio runtime.
  Persistent editor connection; separate browse and edit connections. GUI never
  holds engine handles. Enable and verify foreign keys on writable connections.
- Existing regular files only. Default read-only. No implicit creation, repair or checkpoint. Writable opening may migrate a
  DELETE journal to WAL before SQL execution; the access panel discloses this
  before opt-in and writable opening performs read-only schema preflight.
  Mode changes require clean close/reopen.
- **Coordinated local access on Linux.** Compatible Turso 0.8.4 SDK peers must enable
  experimental multiprocess WAL. Main-file OFD read locks reject legacy writers.
  Native coordination telemetry is verified; standalone read-only sessions reserve
  the legacy path against future writers using an exclusive coordination-file lock.
  Process enumeration is advisory and never authorizes access. No user assertion
  of exclusive use remains. A writable coordination sidecar is required even for
  read-only sessions. Core/CLI opens may conservatively refuse while the main-file
  admission lock is held. No arbitrary SQLite/old-engine coexistence claim.
  Do not copy a live main file without its WAL. Verified backup reserves native
  coordination after engine close and refuses publication if a peer remains.
- The local Rust wrapper patch exposes the pinned SDK's existing interrupt and
  per-statement timeout methods. Reads default to 30 seconds, configurable after
  reopen; writes have no deadline; zero disables. Discard/close interrupt reads; an
  explicit stop interrupts writes. CPU aggregate interruption, interrupted insert,
  update and index-build atomicity, an open transaction surviving a stopped
  statement, manual rollback and connection reuse pass real-engine tests. The
  engine reports an interrupt inside a trigger as "database is locked"; the worker
  reports it as stopped. COMMIT is never interrupted. Engine deadlines are cooperative and do not certify a
  hard process-memory or shutdown bound.
- Bounded application retention and queues, not a hard process memory limit.
  Engine allocates a complete row before delivery; hostile huge values/queries
  can exhaust memory. Use trusted files/SQL only until process isolation exists.
- Single executions and bounded scripts use matching-parser validation. Scripts
  have explicit sequential/atomic policies and preserve partial/unknown outcomes.
- Generated edit transactions use a separate clean connection. Any error triggers
  explicit rollback; failed rollback is reported as unknown, never success.

## Custom column types

Built-in and user-defined types are read decoded and written through their encoder,
in the editor, browse, imports, staged edits and backup verification. Three engine
behaviours are worked around in generated SQL, and still apply to SQL you write:

- `numeric` sorts by its own function but an index seek follows its stored form, so
  a table ordered by one pages by offset, never by seek.
- A type with no `<` operator (`json`, `jsonb`, domains) is refused by ORDER BY;
  the browser sorts it by the value shown.
- A user-defined type with its own DECODE may store values in another order than it
  shows them, and may show two stored values alike. Such a column sorts by the value
  shown and pages by offset, and a table keyed by one is read-only, because the value
  shown does not say which row was meant.
- `column IN (...)` compares the stored form and finds nothing; typed IN filters
  are sent as equality tests.

An export holds the values shown. A user-defined type whose ENCODE does not exactly
undo its DECODE therefore does not import back unchanged; use a backup for a faithful
copy.

Arrays, structs and unions are shown as text the engine does not accept back, so
their tables can be read but not edited.

## MVCC databases

The engine keeps MVCC commit order, log position and checkpoints inside one process
and refuses to open an MVCC database with multiprocess WAL. A writable session
therefore opens it without, holding an exclusive lock on the main file and on the
coordination sidecar until it closes; another reader or writer makes it report Busy.
The engine's own file lock is turned off for that open, because it is a process-owned
POSIX lock that any other descriptor closing on the file would release.

`BEGIN CONCURRENT` stays unavailable, and the journal mode cannot be changed. The
engine names the MVCC log by replacing the file's extension with `db-log`, so two
MVCC databases in one folder that differ only in extension would share one: neither
is opened, and a backup is not published under such a name. Opened read-only, the
engine needs both log files to exist, so a missing one is created empty.

## Schemas the engine refuses

Turso 0.8.4 loads every table when it opens a database. A STORED generated column
stops the whole file, including its other tables; the application says so and leaves
the file unchanged.

A virtual table whose module Turso does not have, such as SQLite's FTS5 and R-Tree,
is worse: the engine opens the file without that table, without anything created
after it, and without any index. Reads of the other tables are right, but a write
does not update the indexes, which breaks UNIQUE and damages the file. The
application therefore refuses to open such a database for writing. Read-only, it
says why a listed table is missing and refuses integrity and foreign-key checks,
which would report the skipped objects as damage.

## Unpassed release gates

Physical engine I/O commit/rollback failure, process OOM, extended multiprocess
soak workloads, old tursotui-engine fixtures, full file-format coverage, and
cross-platform behavior are **not validated**. No old engine compatibility claim.
WITHOUT ROWID, sync, encryption and experimental features other than index methods,
custom types, generated columns and multiprocess WAL are disabled. Only native FTS index methods
have been qualified here; enabling the flag is not a blanket compatibility claim
for every possible index method. Existing live application stores were not used. This implementation is a Linux preview,
not a production-safety certification. New evidence must update this document.

## Review remediation evidence

The eight-stage implementation and reproducible performance/fault scenarios are
recorded in `docs/review-remediation.md`. Deterministic commit/rollback boundary
failures (including a lost acknowledgement after durable COMMIT), output writer
failure, worker unwind, oversized input and bounded spool exhaustion are tested.
These exercise application outcome handling; they do not simulate every native
storage syscall failure or certify total process-resource safety. Full-table/query
transfers, typed imports, native checkpoint and coordinated close/verified backup
are exercised on disposable files. No live external application stores were used.
