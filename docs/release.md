# 0.1.0 Linux preview status

The original six delivery phases and the eight-stage 2026-11-04 review remediation
have implementation commits. This remains a **Linux preview**. Completed features,
local verification and open production gates are separate below. The detailed
issue map and reproducible scenarios are in [review remediation](review-remediation.md).

## Wayland qualification (2026-11-04)

Native Wayland is now the default build and preview-package target. X11 rendering
is opt-in and has a separate CI compilation check. Required native CI and package
smokes run under isolated headless Weston/Mesa, without an X display, and verify
the actual application display handle. Failure logs are retained and uploaded.

Local verification passes formatting, strict all-target Clippy, 197 regular tests
(one manual profile ignored), X11-only and combined feature builds, the engine
probe, native desktop/discovery/four-project smokes, resized screenshot captures,
and extraction/install/startup of the rebuilt release archive. Screenshot checks
verify laptop and widescreen client dimensions, rather than assuming the
compositor honored a resize.

On Hyprland 0.56.2 at 1.25x scaling and 75 Hz, the app and presentation probe pass
hidden startup, show/hide/show and native close. All 30 observed compositor pings
receive matching pongs. Each settled seven-second hidden sample uses at most one
CPU tick; the probe resumes at 75 FPS when visible. The actual app is native
Wayland with app ID `tursobench`, matching the packaged desktop launcher.

Interactive keyboard/clipboard, portal selection/cancellation, and pointer
alignment across other scaling/output configurations remain desktop acceptance
checks; headless CI does not certify them. X11 runtime behavior is secondary and
is not qualified by its compile check. Earlier Xvfb evidence below is historical.

## Implemented and locally exercised

- Rust 1.101, eframe/egui 0.37 and Turso 0.8.4 with explicit native FTS support.
  Pinned wrapper methods expose existing SDK interruption/deadlines and coordination telemetry; the engine
  version and implementation are unchanged. Vendor patches include provenance.
- Worker-owned connections, bounded admission/delivery, queue state, stale-event
  protection, explicit write opt-in, held admission locks, managed transaction cleanup and truthful
  partial/unknown outcomes. Committed writes invalidate other retained views.
- Supported metadata FK validation, visible catalog truncation, lazy DDL, indexed
  ordering/keyset paging where qualified, byte-aware continuation and stable scroll
  eviction. Grouped typed filters, multi-sort, row jumps and explicit counts.
- Bounded large-value text/hex viewer/save, cursor/selection execution, sequential
  or atomic scripts, convenient JSON parameters, typed inserts and staged bulk
  deletion. Draft review is cached and virtualized.
- Complete-table / execute-once query JSONL export; typed JSON/JSONL and mapped
  CSV/TSV imports; standard versus explicitly protected/annotated delimited files;
  lossless SQL-number validation; explicit checkpoint and coordinated verified backup.
- Formatting and all-target Clippy with warnings denied pass. **196 regular
  workspace tests pass** with shared access, including separate-process WAL,
  contention, recovery, FTS and backup-admission scenarios. One manual frame
  profile is ignored by default and was exercised separately at the remediation commit.
  Application fault tests cover commit/rollback boundaries, lost durable-COMMIT
  acknowledgement, output writer failure, actual worker unwind, preference
  corruption, spool quota/handle exhaustion and oversized inputs/metadata.
- Native Xvfb/Mesa debug smoke against a closed 100,000-row fixture passes
  (open, schema, page, diagram, typed query, read-only rejection and close).
  Isolated startup discovery and all four exact local-project schema/desktop
  smokes pass. Existing headless UI coverage includes both themes, laptop and
  widescreen layouts, 1.5× scale, staged edits, dialogs and chooser outcomes.
- A Linux release archive is rebuilt, extracted and installed into a temporary
  prefix; the installed release binary passes the native desktop smoke. Notices,
  docs, lockfile, installer, launcher and icons are bundled. Archive metadata is
  deterministic; this is not proof of reproducible binary compilation.

The archive/package evidence above belongs to the earlier remediation baseline;
the shared-access changes have not been repackaged into a new release archive.

The 1M-row release SQL benchmark measures the intended indexed/keyset paths;
the 1,000-draft profile measures review rendering and lookup costs. Exact host
observations, methodology and caveats are in the remediation record. Timings do
not certify general latency or total process-memory limits.

## Remaining release gates and scope limits

- **Coordinated local files on Linux.** Experimental multiprocess WAL is qualified
  with compatible Turso 0.8.4 SDK peers. Held OFD admission locks reject legacy
  writers and protect standalone read-only sessions, including future coordinator
  startup. Shared read-only fallback is verified rather than assumed. See
  [shared access](shared-access.md) for setup, sidecar requirements and CLI limits.
  Writable opening may migrate DELETE journal mode to WAL. Backup requires a
  post-close exclusive coordination reservation and refuses a live-peer copy.
  MVCC databases are never shared: a writable session holds the file exclusively.
  These local scenarios are not broad production multiprocess certification.
- Engine deadlines and stops are cooperative. Application budgets do not bound engine
  allocations, a complete incoming row, process memory or shutdown latency.
  Process OOM, physical engine disk-full/I/O faults and every storage syscall
  failure have not been certified. Deterministic boundary/writer failures test
  application outcome handling and must not be described as full storage fault
  qualification.
- Keyset paging requires supported non-null keys; fallback OFFSET can be slow.
  Paging is not a snapshot. Deferred values expire at explicit quotas. Viewer
  search covers its current chunk. Imports are limited to documented record and
  decoded-row sizes. Generated editing excludes views/keyless tables, WITHOUT
  ROWID, hidden/generated columns and array, struct or union columns, and keys of a
  user-defined type with its own DECODE. Other database engines are out of scope.
- No old tursotui-engine fixture or broad file-format compatibility claim. No
  live external application stores were used. A database with a STORED generated
  column cannot be opened at all, because the engine refuses its schema. One with a
  virtual table Turso has no module for (SQLite FTS5, R-Tree) opens read-only, and
  only its tables created before that one can be read. Sync/encryption and other
  experimental engine features remain disabled/unqualified.
- Fresh `cargo audit` (2026-11-04) exits successfully with **four upstream
  warnings**, none suppressed: `lru` RUSTSEC-2026-0253 and the unmaintained
  `zvariant`, `zbus_names`, `zvariant_derive` notices RUSTSEC-2026-0370/0371/0372.
  The LRU fix requires >=0.18.2, outside the pinned engine's 0.16 dependency range;
  D-Bus notices require an upstream ecosystem migration. These remain explicit
  dependency review gates, not a clean security certification. The prior scoped
  zstd patch remains in place. Audit refreshed advisories but its crates.io-index
  update warned unavailable; locked dependency/advisory scanning completed.
- License collection verifies bundled/supplement hashes, including both path
  patches. **Five missing texts remain**: `crc32c`, `genawaiter`,
  `genawaiter-macro`, `htmlescape`, `pack1`. A fresh immutable-source supplement
  lookup found no additional texts. Do not invent copyright notices or treat SPDX
  metadata as replacement permission. Manual licensing review is required before
  public distribution; inspect bundled `MISSING-LICENSE-TEXTS.txt`.
- Native portal/file-picker and broader compositor/window-manager manual checks
  remain. Headless Weston and egui interaction tests cannot qualify every desktop.
  Linux x86_64 is the local target; configured Ubuntu CI has not run here.
  Nix-linked artifacts require the Nix runtime environment. macOS/Windows and
  cross-host binary reproducibility need separate qualification.

## Package workflow

Subsequent preferences storage change: application settings/history/layouts now
use a local Turso `preferences.db`, with transactional current/previous snapshots,
worker-owned writes and shutdown draining. JSON files and legacy formats are not
imported. Persistence regression tests replace the former JSON migration tests;
see [current storage details](data-formats.md). Rebuild preview packages to include
this subsequent change.

`bash scripts/package-linux.sh` builds with `--locked --release`, collects notices
and creates `target/tursobench-0.1.0-preview-linux-x86_64.tar.gz` plus SHA-256.
The manual GitHub workflow produces preview artifacts, not a stable release.
Extract and run `bash install.sh /desired/prefix`; the default is `$HOME/.local`.
`bash scripts/package-smoke.sh` verifies the trusted local archive, installs into
a temporary prefix and runs the installed binary under headless Weston/Mesa,
verifying native Wayland. Default packages require a Wayland session. The package
workflow also checks release-binary discovery and all four local-project smokes.
X11 is an opt-in compatibility feature and does not qualify the primary release.
The desktop launcher expects `tursobench` on PATH. Validate on the intended Linux
baseline and clear the dependency/license gates before public distribution.
