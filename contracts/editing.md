# Typed staged editing

Only controlled browse results for proven rowid, non-engine-managed base tables
with an engine-reported primary key and no hidden/generated columns are editable.
Tables with virtual generated columns can be browsed, searched and followed. Reserved `__turso_internal_`
storage is inspectable but excluded from generated edits. Views, keyless tables,
arbitrary SQL results and partial/discarded/error results cannot be edited.
Original row keys must be non-NULL. WITHOUT ROWID is disabled. Custom
types are edited as their decoded value and validated by the engine; tables with an
array, struct or union column are read-only, and so are tables keyed by a
user-defined type that has its own DECODE.

Drafts are local owned typed data. Rendering, clicking and focus changes issue no
writes. The inspector stages explicit typed values. The UI requires editor autocommit
before staging, preventing drafts from blocking the transaction controls needed to
finish a pre-existing manual transaction. Typed insert fields distinguish Default/Omit,
NULL and Value. Optional insert JSON has one optional
value per column: JSON `null` means omit/use default; `{"type":"Null"}` means
SQL NULL. Text remains text; blobs remain byte arrays. New non-finite reals and cells over 64 KiB are rejected. Original infinity values
can be matched for updates/deletes; deferred originals require complete data.
Bulk deletion stages unique selected rows through the same atomic path. At most 1,000 operations and 8 MiB per batch.

The record tile's value view reads a value through lenses (hex, text, tree,
image, vector, contents). A lens is presentation only: it never changes stored
data, row copies or exports, and never changes a value's storage class. Editing
there applies only to a blob held in memory in an editable row: typed hex digits
or characters overwrite or insert bytes, Delete removes the selection, and a file
replaces the value; each stages a BLOB through the same per-cell staging as any
other edit, shown in the pending colour, and writes nothing until commit. A
replacement over the 64 KiB edit limit is refused with the reason and stages
nothing. Set NULL stages NULL. Text is not edited as bytes, and deferred values
cannot be staged.

Spreadsheet paste and fill prepare the entire operation before publishing drafts.
Rectangle destinations use visible column order and retained row identities;
hidden columns are never implicit destinations. A multi-cell selection must match
the pasted dimensions. New-row paste uses explicit, unique column mappings with
unmapped columns omitted for defaults. An unquoted clipboard `\N` is SQL NULL;
empty fields are empty text, and quoted `\N` remains text. Invalid parsing, mapping,
or combined-batch validation leaves all prior drafts and undo history unchanged.
Deleted rows require explicit reversion before paste/fill. Database constraints
and original-value conflict checks still run at commit, rolling back the whole
batch on failure. Bounded view-local undo restores an entire paste/fill checkpoint,
including pre-existing drafts; refreshed results and confirmed commits cannot be
undone. Unknown outcomes disable undo along with other mutations.

Preview shows the exact quoted SQL and separate typed bindings. Explicit COMMIT
is the only staged-write action. Result-changing navigation is locked until commit/discard.
Presentation-mode changes and independent read-only diagram metadata do not replace
row/draft identity and remain available.
The listed operation order is preserved; the app does not reorder dependencies,
disable constraints or solve key swaps. Repeated edits of one cell merge; deletion
supersedes row updates. Editing a deleted row again replaces its deletion.

Commit opens a dedicated fresh connection, enables/verifies foreign keys, begins
IMMEDIATE, rereads schema and rejects changed metadata. UPDATE/DELETE predicates
include all original values, their storage classes, and binary comparisons (not
column case-insensitive collations). Changed keys use ORIGINAL values in the
predicate. Exactly one affected row is required for every operation, including
inserts. A conflict or constraint failure rolls back the entire transaction.
This detects differing values, not ABA changes that return to identical values.
Triggers run normally; their side effects follow engine semantics.

Only confirmed commit clears drafts and refreshes. Rejected batches retain drafts.
Commit failure or rollback failure reports UNKNOWN, retains drafts and disables
further mutations until close/reopen and manual inspection. Never retry
an uncertain outcome automatically. Closing a writable database requires explicit
confirmation that local drafts will be discarded and editor transactions rolled
back. The UI does not claim a rollback undoes already committed work.

Tests cover composite/changed keys, NULL/blob/empty text/defaults, constraints,
foreign-key enforcement independent of editor settings, conflicting writes from
the same application's editor, schema changes, busy editor transactions and
mid-batch atomic rollback. Headless egui pointer interaction proves cell selection
and staging do not write; failed commit retains drafts, successful commit clears.
Cross-process editing is unsupported, not validated by these tests.
