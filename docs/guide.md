# TursoBench guide

[← Back to the README](../README.md)

A local-first **Turso-only** desktop database workbench, written in Rust with
eframe/egui and pinned to **Turso 0.8.4**. Linux preview; not a multi-engine client.

## Run

```sh
cargo run --locked -p tursobench-ui -- /path/to/existing.db
# Pinned Nix development environment (no global Cargo installation required):
nix develop -c cargo run --locked -p tursobench-ui
```

### Nix environment

`flake.nix` / `flake.lock` pin Nixpkgs and the Rust overlay. The shell reads
`rust-toolchain.toml` for Rust 1.101.0 and includes Cargo, rustfmt, Clippy,
rust-analyzer, Rust sources, a C compiler, Python, headless Weston and Wayland
desktop libraries.

Enter the environment with `nix develop`, then run Cargo normally. The legacy
`nix-shell` entry point uses the same pinned inputs and environment.

For automatic activation when entering this folder, enable direnv's hook in your
shell and approve the project's `.envrc` once:

```sh
direnv allow
cargo run --locked -p tursobench-ui
```

For Bash without an existing hook, run `eval "$(direnv hook bash)"` in your terminal
(or add it to your Bash configuration). Otherwise use `nix develop`; no direnv hook
is required. `.direnv/` is local cache data and is ignored by Git. Nix requires
`nix-command` and `flakes` enabled; the first activation may download dependencies.

Rust 1.101.0 is the tested toolchain. The default Linux build uses native Wayland,
OpenGL/EGL and libxkbcommon. Hyprland is the primary development desktop.
The preview package requires a Wayland session; it does not fall back to Xwayland.
For an X11-only compatibility build, use
`cargo run --locked -p tursobench-ui --no-default-features --features x11`.
That build also requires `libxkbcommon-x11.so.0` (`libxkbcommon-x11-0` on Ubuntu).
To build both backends, add `--features x11` while retaining the defaults.
Accessibility remains enabled; its transitive dependencies can include X11 code
even though the default app explicitly selects Wayland and has no X11 renderer.
The native file dialog requires the D-Bus runtime library
(`libdbus-1.so.3`) and an XDG portal with a file chooser backend. The Nix shell
provides the library; the desktop session provides the portal. Typing a path
works without a portal. No database is created by Open. For a disposable sample:

```sh
python3 tests/fixtures/generate.py /tmp/tursobench-sample.db
```

**Use trusted local files.** Compatible Turso 0.8.4 SDK applications can share WAL
access on Linux when they enable experimental multiprocess WAL. Other writers
are rejected through held file locks; no exclusive-use checkbox is required.
When opening a file alone read-only, TursoBench reserves access and blocks writers
until closed. The database and WAL contents stay unchanged; a `-tshm` coordination
sidecar may be created, so the folder and sidecar must be writable. An MVCC database
opened for writing is held exclusively: other applications cannot open it until you
close it. Application
detection is informational and can be incomplete. See [shared access](shared-access.md).

Back up before trying writes. Do not copy only the main file of a live database.
Verified backup requires other shared connections to close and refuses publication
if it cannot reserve the source. Cloud sync, encryption and other engines remain
unsupported. Shared access is an experimental Linux preview feature.

## Features

- Startup database discovery across application data/state and development folders, with recent files, Turso/SQLite/unknown type icons, a per-file SQLite override, and search-folder controls. See [discovery behavior and limits](database-discovery.md).
- Persistent database navigator and six tiles (Relationships, Table data, Record, Structure, SQL and the assistant) in columns you arrange: drag a tile by the grip at the left of its header into another column, or past the last column to start a new one. Compact local ribbons, full-length draggable dividers, a draggable line between SQL and its results, minimize-to-header and workspace expansion. The arrangement and proportions, including the SQL split, are saved per database; **Reset layout** in the command palette returns a database to the default.
- Engine-enforced read-only opening by default; read/write is explicit opt-in.
- Searchable schema/DDL, native index/FK details, related-row navigation and read-only diagnostics.
- Relationship-arranged schema home: tables, keys, composite/self/cyclic FKs, Map/List fallback and saved map layout.
- Bounded scroll fetches, indexed/keyset paging where supported, row jumps, explicit
  total/filtered counts, multi-column sorting, grouped AND/OR and typed IN filters,
  cell filtering, sampled facets and cached FK previews.
- Virtualized results, keyboard range selection and numeric summaries, inline staged edits, typed inspection and selection copy.
- Ctrl P sidebar database/object search and Ctrl K actions; Ctrl J SQL view with highlighting, selection execution, completion and EXPLAIN.
- Single statements including CTEs, PRAGMAs and RETURNING; sequential or atomic
  run-all scripts, per-step results, convenient JSON bindings and query deadlines.
- Native Turso FTS and experimental index methods enabled: open existing FTS
  databases, create `USING fts(...)` indexes and query with `fts_match(...)`.
  See [FTS support and validation](fts.md).
- Turso custom types (`uuid`, `numeric`, `json`, your own `CREATE TYPE`…) shown
  decoded, and validated on every edit and import.
- Tables with virtual generated columns can be browsed, filtered and exported; SQL
  export leaves those columns out so the file can be loaded again.
- Persistent SQL-editor transactions, explicit commit/rollback, managed close.
- Local staged inserts/updates/deletes, direct explicit commit, optional SQL/binding review and atomic commits
  with optimistic conflicts. Only suitable non-engine-managed primary-key base tables are editable.
- Typed cell editing, row cloning, draft overlays and per-cell/row/operation undo.
- Timed searchable history, named database-scoped bookmarks, themes and keyboard help.
- Large text/hex viewer with chunk navigation/search and exact-byte save.
- Retained-result typed JSONL/JSON, standard or annotated/protected CSV/TSV and SQL
  INSERTs; complete table/query JSONL export, mapped imports, checkpoint and backup.

See the [UI guide and capability map](ui-redesign.md) for workspace navigation,
responsive behavior, diagram limits and validation. By default Relationships sits above Table data,
Record, Structure and SQL share the next column and the assistant has the last; tiles can be moved
between columns. Record and Structure follow the selected table. SQL editors keep drafts and linked results
inside the SQL tile. Within each database workspace, views share its editor session and transaction; different database workspaces are independent.
Settings opens in one application-wide, resizable window over the workspace.
The separate Settings button, the Settings command and Ctrl+, open the same window.
Its Appearance, Discovery, Resources, Queries and Assistant pages keep the selected database tool
intact. Escape closes Settings; reopening remembers the last page during this run.
Pages are chosen from an icon rail, named on hover; below 480 px wide it becomes a row. Long pages scroll while
navigation stays visible; Discovery scrolls only its folder list.
Back restores typed filters, sorting, the retained browse window and matching row selection. Explicit
table/related counts preserve the grid and drafts; automatic counts remain deferred. Painter icons include accessible names;
native AccessKit integration is enabled. At 1280×720, the default table view shows
at least 15 complete rows when expanded.

See the [tursotui functionality review](tursotui-review.md) for changes,
shortcuts, evidence and the remaining gaps—not a claim of complete parity.

### Navigator tools

Tables, History, Saved queries, Checks, Limits and Agent work on the selected
database, so their six icons sit directly under its row in **Open databases** and
appear only while it is open. **Limits** sets this database's own rows, Slow ≥,
busy wait and deadline, each with an undo icon back to the default from Settings →
Queries, and **Load large values**, off by default. **Agent** sets what every agent
may read in this database, with an undo icon back to the default. The foot of the sidebar holds application-wide controls, which also work
without an open database, as three icons: Settings (Ctrl+,), the command palette
(Ctrl K) and the keyboard reference (F1). The reference is grouped by where each
key or gesture applies, the palette lists common actions with their shortcuts, and
context menus show the matching shortcut or gesture beside each action. Hover
controls for their names.

Access mode uses the same icons throughout the app: a lock for **Read only** and a
pencil for **Read/write**, with matching tooltips and accessible names. The opening
card places the icons at the top right beside the database name and highlights the
selected mode. The status-bar icon shows the current mode;
clicking it asks for confirmation before closing and reopening with different access.

Database navigation stays in the sidebar. **Open databases** shows each live session,
its access mode (lock for read only, pencil for read/write, with tooltips), transaction
and staged-edit status, an integrated close button, and the retained/limit
meter. Selecting a row expands that database’s schema and collapses the previous tree.
Ctrl PageUp/PageDown cycles retained workspaces, including disconnected sessions
with drafts or uncertain outcomes. Switching preserves results and drafts.

The **Search** section has three scope icons with tooltips:
overlapping squares for **All open**, a database for **This database**, and a
magnifying glass for **Databases** (names and paths). The selected icon is highlighted,
and the search field hint follows the scope.
Ctrl P or `/` focuses it; arrows choose, Enter opens, and Escape clears the query.
Object results group by database; selecting one switches to its session and opens the
object. All open shows six object matches per database, with an omitted-match count.
This database filters its schema tree and matching columns. Column metadata loads for the searched sessions, with loading/errors and
metadata limits shown inline. Results stop at 100; refine the query to see others.
**Databases** matches filenames and containing paths, including files not yet open.
Ctrl K remains an actions-only palette.

The separate **Open database** section contains **Browse database files** and the
**Available** list of recent and discovered files that are not open. Select a row to
choose the lock or pencil access icon beneath it, then click **Open**. The row keeps its
place in the list; only a typed or browsed path that is not listed is reviewed above
the list. **Browse database
files** or Ctrl O opens the native file chooser; **Enter a path…** works without a portal.
Read-only is the default for a new path; likely SQLite files still require a per-file
override. Errors, recheck and retry stay in the card. Right-click a file to forget it;
Refresh reruns discovery and becomes Stop while a search is running. Configure
search folders only in Settings → Discovery. Available can be collapsed. Its list renders only
visible rows and uses cached file identities; file checks run during discovery or
explicit selection/opening. Access review reserves a workspace slot, and another workspace opens only when the configured count and memory budget allow it.

Closing a writable session with drafts or a transaction shows **Keep open** and
**Roll back & close** beneath its row. Clean sessions close directly. Cancellation
preserves the transaction and drafts. Closing a background row preserves the active
database; closing the active row selects another retained workspace. Cancelling
access review or dismissing its file picker restores the previous database. Confirmation discards local
drafts and waits for execution and rollback acknowledgement; committed writes remain.
Database switching is disabled while a file picker, close confirmation or exit is active.
Disconnected workspaces with local drafts, pending exports or uncertain outcomes remain
reachable in the sidebar. Their path cannot be edited or cleared by cancelling an open.

- **Tables:** browse the active database’s schema; refresh reloads catalog and columns.
- **History:** beside the search field, the filter icon shows only slow queries,
  the down-arrow orders by duration and the agent icon lists everyone's queries,
  only yours or only the agent's. Queries the agent ran from the chat are recorded
  too, marked with the agent icon. Each entry is two lines: its SQL, then timing
  and any failed/slow status; a red or amber edge marks failed and slow entries.
  Click its SQL preview or editor icon to load it. Row icons stay faint until the
  pointer is over the row. Loading clears bindings and does not execute
  SQL. History is scoped to the current database. Stored SQL can
  contain sensitive values; bindings are never saved.
- **Saved queries:** enter a name and use **+** to save the current editor SQL.
  Names can be edited directly in each row. The editor icon loads SQL without
  running it and clears bindings. Search matches both names and SQL.
- The trash icon on a query row removes that entry. The trash icon in the History
  or Saved queries header clears entries **for the current database**, regardless
  of search/slow filters; its tooltip names the file. It is disabled when that file
  has no entries. Older entries with no database scope remain visible under every
  database and are preserved by this action. Remove them individually or use
  Settings → Queries → **All databases** to clear all history or all saved queries,
  including older entries. Those buttons show total counts, work without an open
  database, and are disabled at zero. Clearing is immediate, with no undo.
- **Checks:** Storage contains database files, journal mode, page count and free
  pages; Validation contains integrity and foreign-key checks. All six actions
  are read-only. They run on the browse worker and may take time; Stop ends one.
  The integrity and foreign-key checks run past the read deadline.
  Hover a check for the PRAGMA it runs; its result opens in the SQL tile. **Tools**
  lists the four windows: Compare schemas (F7), PRAGMA dashboard, Data profiling and
  Transfer & maintenance, the separate import/export/checkpoint/backup panel.
  Checkpoint and backup require writable access and editor autocommit. Backup closes
  the source and verifies the new copy before publication.
- **Settings:** Appearance groups theme, font size and the NULL display marker.
  The monitor, sun and moon select system, light and dark appearance; hover **Aa**
  for font information. Theme and font changes preview live. Settings save
  automatically: buttons and toggles immediately, drags on release, text fields
  on focus loss. Switching pages or closing the window saves pending changes.
  Queries groups the default row limits, Slow ≥, busy wait and deadline (each
  database can set its own in its Limits panel), SQL recovery and the
  all-databases clearing actions. Refresh marks identify values that apply after
  reopening a database: busy wait and deadline; zero deadline disables that limit.
  Slow ≥ controls history's slow filter and labels. The NULL marker changes display
  only. Discovery contains all [search-folder controls](database-discovery.md).
  Resources contains the database-count slider and memory estimate. See the
  [native Settings captures](assets/ui/README.md#application-wide-settings--native-wayland).

Parameters accept native JSON such as `[1,"a",null]` or `{":id":42}`, and tagged
values for explicit types/blobs (cell editing also has a typed form), for example:

```json
[{"type":"Integer","value":42},{"type":"Null"},{"type":"Blob","value":[0,255]}]
```

For `:id`, use an object: `{":id":{"type":"Integer","value":42}}`.
Named keys retain their `:`, `$` or `@` prefix; do not mix named and positional placeholders.

The insert form offers Default/Omit, NULL and typed Value per column. Optional
insert JSON uses one entry per column: JSON `null` omits that column (DEFAULT);
`{"type":"Null"}` explicitly inserts SQL NULL. Drafts never write until COMMIT.
History stores SQL literals: clear history if they contain sensitive
information. Parameter values are kept only for a database whose Records are
set to keep SQL and parameters (see [Assistant](#assistant)); loading such an
entry restores them.

### Reading values in the Record tile

Every field in the Record tile says what its value is. A blob shows its bytes
when they are short, otherwise what they are and how large: an image's format
and size (with a thumbnail), text, a UUID, a digest, SQLite JSONB, BSON, a
binary plist, CBOR, a Turso vector, gzip/zlib/zstd contents, a geometry, or one
of about 40 other named formats. A value too large to keep in a page keeps its
first 64 bytes, so it is described the same way. Grid cells show the same
summary. Nothing is decoded while the grid paints.

Selecting a blob grows its row by a short preview through a **lens**: hex, text,
a JSON tree, the image, a vector's bars, inflated contents or a geometry's WKT.
The lens icons at the right of the row switch lens; the choice is remembered for
the column and is also under the column header's **Cell appearance** menu. A
plain float32 vector is read as one automatically only when the column's name or
declared type says it holds vectors. A format without a signature (MessagePack,
untagged CBOR, protobuf) is offered as a possible tree once it parses the whole
value, never chosen on its own.

A value over 64 KiB is held by the session, not in memory. A lens that needs it
whole shows a button with the lens icon and the value's size; pressing it loads
the value, up to 16 MiB, once. It is kept while its field stays selected, and
opening the value reuses it. Turn on **Load large values** in the database's
Limits panel to load such a value as soon as its field is selected. Over 16 MiB,
or with no backing, a warning icon says why it cannot be loaded.

**Enter**, a double-click, or the open icon fills the tile with the value. The
header is the field's own row: back, name, summary, the lenses, find, copy as
(hex, Base64, SQL literal, text, C array, or the image) and save to file. Esc
or the back chevron returns; the ribbon's record stepper stays on the same field.

For WAV, FLAC, MP3, AIFF and Ogg audio, use **Play audio** in the value header.
Playback uses PipeWire's `pw-play` and supports values up to 16 MiB. **Stop
audio**, closing the value or playing a different field stops playback.

The hex lens pages a large value from the session in 64 KiB chunks and keeps 16
of them, with offsets, characters, a selection, and a footer reading the bytes
at the cursor as numbers in either byte order. Click the footer's offset, or
press Ctrl G, to go to an offset; Ctrl F finds bytes (`66 6a 73`) or text after
the cursor across the whole value. A tile wider than about 820 points adds an
entropy strip and the full list of readings.

Decoders run off the interface thread, each bounded: images to 16 MiB encoded,
8,192 pixels a side and 64 MiB decoded (eight textures kept); trees to 10,000
nodes, 64 levels and 1 MiB of text; contents to 16 MiB inflated, one level; a
lens loads at most 16 MiB of a value. Copies stop at the 2 MiB clipboard budget.

In an editable table, a blob held in memory can be changed in the value view:
type hex digits or characters over the bytes, Insert switches to inserting,
Delete removes the selection, **Replace from file** loads up to 64 KiB, and the
hex lens's context menu also sets NULL. Changed bytes show in the pending
colour. Edits are staged like any cell edit and written only on Commit; a blob
stays a blob. A lens never changes a stored value, a row copy or an export.
A record holding a value too large to keep in memory is read-only, since an
edit compares every original value; the other records on the page stay editable.

### Spreadsheet editing

Use the **Edit cells** icon at the end of the Table data ribbon, or right-click a cell, for paste, mapped new-row
paste, typed fill, NULL and undo actions. These require the same complete,
writable primary-key table browse as ordinary cell edits. SQL results remain
read-only. All changes stay local until explicit Commit.

- **Ctrl+V** pastes a tab-separated rectangle at a single selected starting cell,
  or replaces a selected rectangle of exactly the same dimensions. It follows the
  visible column order, skips hidden columns and never spills beyond retained rows
  or visible columns. Numeric and blob destinations use their current storage type;
  NULL destinations use the declared column type. Invalid input rejects the whole
  paste without changing existing drafts.
- **Paste as new rows…** (also **Ctrl+Shift+V** while the grid has focus) opens a
  clipboard input. Paste with Ctrl+V, then choose **Preview clipboard**, map each
  source column to a destination or Skip, and choose its value type. Each destination
  may be mapped once. There is no header row; unmapped table columns use defaults.
  **Stage entire paste** validates every row and the combined edit batch before
  staging any of it. Engine constraints remain checked atomically on commit.
- **Fill selected cells…** applies one explicit typed value to the visible selected
  cells. **Set selected cells to NULL**, or grid **Backspace**, stages SQL NULL.
  Rows already staged for deletion must be reverted before pasting or filling.
- **Ctrl+Z**, while the grid has focus, undoes one local edit operation. A whole
  paste or fill is one operation, preserving earlier drafts. Undo retains up to
  32 checkpoints within 16 MiB per view; it never undoes committed writes.
  Discard, refreshed results and closing the session clear the history.

Clipboard fields support quoted tabs/newlines and doubled quotes. An unquoted
`\N` means SQL NULL; `"\N"` means literal text. Empty fields, including `""`,
mean empty text, never NULL or zero. Integer parsing is exact; reals must be finite;
blobs use hexadecimal pairs without a prefix. Selected-cell copying uses the same
conventions, including quoting empty text and literal `\N`, for round trips.
Clipboard input is limited to 2 MiB, 1,000 rows and 10,000 cells. The existing
1,000-operation / 8 MiB batch and per-cell limits still apply. Inline editors,
SQL editors and dialog text fields retain their normal text paste/undo behavior.

### Assistant

The assistant chats about the open database using the agent CLI you already
installed and signed in to, so it runs on your existing plan. Claude Code is the
default; Settings → Assistant can switch to Codex (through `codex app-server`,
with its shell and web search off and its read-only sandbox on), Antigravity,
Copilot CLI or any other Agent Client Protocol command. Each agent keeps its own
model and privacy choices. One picker in the chat header, showing the agent's
badge, model and reasoning level, chooses all three. Its rail lists the agents,
each with a status dot (hover for signed in, signed out or not installed), and
your favourites; browsing an agent there changes nothing until you pick one of
its models. Search filters the list, Ctrl 1 to 9 pick the listed models, and the
star on a row keeps it in favourites. Changing agent or model starts a new
conversation. Cancelling a sign-in keeps the last
known status. Codex and ACP model lists come from status
checks; Claude offers aliases, and Settings accepts a custom model name. The
panel checks the selected agent the first time it is shown, and again after you
choose another one, so the picker fills without a visit to Settings.
The picker's right column sets the reasoning level: the agent's default or
one of its levels (Claude Code: low to max; Codex: the levels each model lists;
ACP agents: their own thought levels, when they offer them). Unlike the model, a
new level applies from the next message without ending the conversation, and
each agent remembers its own choice.
Settings scans PATH and common installation folders,
shows sign-in status and version, and offers an executable path override.
Status checks never send database metadata; an ACP check may leave an empty
session in the CLI history. Use **Sign in** to start the vendor’s own flow:
Codex opens a browser; ACP agents offer their advertised OAuth methods (including
Antigravity personal or enterprise); Claude Code opens a terminal: `$TERMINAL`
if set, then the desktop’s default (`xdg-terminal-exec`), then Ghostty, GNOME
Terminal, Konsole, WezTerm, kitty, Alacritty, foot or xterm. When the terminal
hands the window to an already running instance, status is checked every second
until the sign-in finishes. Cancel stops
the helper. Agent settings shows each agent's program and a copyable terminal
sign-in command; the pencil sets an absolute executable path.
Status is checked again when sign-in completes. Claude Code and Codex also offer
Sign out; sign out of ACP agents in their own CLI. Signing in or out of the
agent you chat with ends its conversations; other agents’ account changes leave
the chat running. Use Scan again after a manual terminal login.

The assistant is a tile like the others, by default alone in the last column. Show or hide
it with the icon on the right of the status bar. The sidebar toggle stays on the left. Ctrl B
(sidebar) and Ctrl I (assistant), or the command palette, toggle them independently. A hidden
sidebar leaves a thin line at its edge; click it to bring the sidebar back. Ctrl P search and
close confirmations also bring it back. Hidden, the assistant is minimized: alone in its column
it is the same thin line, and stacked with other tiles it is a header like theirs. Each database
remembers whether its assistant is shown; a database opened for the first time starts as the
assistant was last left. Before a database is open, the assistant is a panel on the right.

Tiles sit in columns, and any tile moves. Drag the grip (three dots) at the left of a tile's
header onto another column and it joins at the slot under the pointer, marked by a line. Drag
it past the last column and a new column starts on the right; columns never start on the left
or between columns, and a new one is offered only while every column keeps its minimum width.
A column whose last tile leaves is removed. Alt Shift ←/→ moves the focused tile into the
neighbouring column (right from the last column starts a new one) and Alt Shift ↑/↓ reorders it
within its column; the palette has the same commands. Escape cancels a drag. The layout is saved
per database; **Reset layout** in the palette returns the open database to the default.

Any column folds to a thin line: click it in the picture of the columns at the right of the
status bar, press Ctrl L for the focused tile's column, minimize every tile in it, or drag a
column divider far into it. Click the line, or the picture, to reopen the tiles that were open.

Like any tile, the chat can expand to fill the workspace: use the icon at the right
of its header, and the same icon or Ctrl Alt Enter to restore. The sidebar stays.
Opening proposed SQL, or any tile taking focus, gives the workspace back to the tiles.

Each database shares **Schema and limited results** with every agent by default;
change the default in Settings → Assistant → Sharing. The database's Agent panel,
or three icons in the chat panel header, switch it at any time between **Schema
only**, **Schema and limited results** (at most 200 rows a query) and **Schema and
complete results** (up to the database's row limit, at most 10,000 rows and 2 MiB).
The agent, model and reasoning level stay global.
The agent can list tables, describe one, run one read-only SELECT when results
are shared, and propose SQL. Any other tool it asks for is declined with a notice.
Each query it runs goes into the database's History, marked as the agent's, and
the SQL icon on its row in the chat opens it in a new editor tile without running it.
If an agent never starts these tools, the chat says so after its first reply;
start a new conversation to try again. Proposed SQL, and any SQL block
in a reply, opens in a new SQL editor tile without running; you review and run it.
Enter sends, Shift Enter adds a line and Stop interrupts the turn. The header's
copy buttons put the last reply or the whole conversation on the clipboard, as
Markdown or HTML (Settings → Assistant → Chat → Copy as); the agent's thinking
is left out.

Below the agent list, Agent settings holds any agent's program, terminal sign-in,
model and privacy choices; pick the agent in "Settings for" without changing
the one the chat uses. Each agent keeps its own privacy
choices, all private by default: telemetry and error reports blocked, nothing saved to the
CLI's history, and whether the agent may learn the database's file name (never
its folder). Choices apply to the next conversation. Whatever the choices, the
database's folder is never sent, row values are sent only while query results are
shared, and credentials stay with the CLI: status, sign-in method and plan stay
in memory and email is discarded. Claude Code gets no shell, file or web access;
Codex has no shell or web search and runs in a read-only sandbox; ACP agents keep
their own tools: TursoBench declines their requests to run commands or edit
files, but some can read local files without asking. Copilot CLI and other ACP agents keep their
own telemetry and history settings. Antigravity offers a telemetry switch, while
its history follows its own settings. The notice above an empty conversation links there; it shows the first time each
agent is used and every fifth session after.

![Assistant on the right with a proposed UPDATE in the SQL tile.](assets/ui/assistant/assistant-conversation.png)

![Structure moved under Relationships and SQL in a new fourth column.](assets/ui/assistant/tiles-moved.png)

See the [assistant contract](../contracts/assistant.md) for what is sent, the
read-only guards and process lifecycle.

### Command line

`tursobench-cli` is a second program in the same package. It reads Turso
databases from a terminal or an agent, with the same guards as the app;
`tursobench-cli help` lists the commands and `help --json` describes every
command, argument, default and exit code for an agent. Output is a table on a
terminal and JSON otherwise (`--format` chooses CSV, TSV, typed JSONL, INSERTs
or JSON lines).

```sh
tursobench-cli tables app.db
tursobench-cli rows app.db items --where status=open --sort -priority --rows 50
tursobench-cli refs app.db projects --key id=3
tursobench-cli value app.db pets --key id=1 --column photo --save photo.png
tursobench-cli edit app.db items --key id=42 --set status=done
```

When TursoBench has the database open, the command runs on the app's own
session, so the app need not let go of the file.

Every command that names a database is recorded before it runs. The
History control (clock) in the chat header shows those commands in place of
the conversation: sessions newest first, named by the program that ran them,
then each session's commands as rows like a live conversation's tool calls.
A row's SQL icon opens its SQL, with its parameter values, in a new editor
tile without running it.

![Command-line sessions in the chat, newest first.](assets/ui/assistant/assistant-history.png)

![One session's commands: the SQL ones open in the editor, the others show their arguments.](assets/ui/assistant/assistant-history-session.png)

Writes (`query --write`, `script --write`, `edit`, `import`, `migrate`,
`checkpoint`, `backup`) wait for you. A card above the chat shows who asks
and exactly what would run; **Approve** runs it once, **Reject** stops it. If
the database is open read-only, **Reopen read/write** opens the usual access
dialog, and the approved write runs after it reopens. You can also approve at
a terminal with `tursobench-cli approvals approve <id>`, typing the request's
number; the terminal that asked cannot approve its own request.

Each database is **sensitive** until you say otherwise: its command-line
records keep what ran and how it ended, but no SQL, parameters or arguments,
and its query history keeps no parameter values. Under **Records** in the
database's Agent panel, **Keep SQL and parameters** keeps them from then on.
Going back to **Keep no SQL or parameters** says how many stored statements
and parameter sets it will remove, and asks first; this cannot be undone.

![Before removing what a database kept, the app says how much and asks.](assets/ui/assistant/assistant-sensitive.png)

See the [command-line contract](../contracts/cli.md) for the reference,
approvals, recording and limits.

## Preferences storage

Settings, history, saved queries and workspace layouts are stored in the local
Turso database `~/.config/tursobench/preferences.db` (under `XDG_CONFIG_HOME` when
set). Saves run on a dedicated worker and retain the previous snapshot in the same
transaction. Existing JSON preferences are left untouched and are not imported.
See [storage details](data-formats.md) for the schema, limits and recovery behavior.

## Important limits

Turso refuses a whole database that contains a STORED generated column. A database with
a virtual table Turso has no module for, such as SQLite FTS5 or R-Tree, can only be
opened read-only, because Turso would not keep its indexes up to date. Tables created
after that virtual table cannot be read. Each error names what is in the way.

Stop ends the running statement, whether it reads or writes. A stopped write is
undone in full; an open transaction stays open with its earlier work, and statements
of a script that already finished keep their changes unless the script is atomic.
A commit that has begun finishes. Reads also end at a deadline, 30 seconds by
default; writes, imports, exports and integrity checks run for as long as they
need. Replacing or closing a view ends its read but lets a running write finish.
The engine checks for a stop between steps, so one long step can delay it. Unknown
outcomes block further mutations until reopen and inspection. Engine allocations remain unbounded: a huge
cell/query can exhaust memory even with bounded application retention.

Default query retention is 1,000 rows / 8 MiB / 64 KiB per cell. Oversized values
use bounded anonymous backing: 64 MiB/value, 256 MiB/session and 1,024 handles with
expiration. The viewer searches its current chunk; expired/unavailable originals
cannot be exported or used for optimistic edits. Table pages request at most
100 rows / 512 KiB; row retention has a 200-row minimum and reserves pending work.
Keyset paging requires a suitable non-null PK; other queries use OFFSET. Paging
is not a snapshot, and deep OFFSET fallback can be slow. Committed writes mark
other retained views stale; refresh before paging or staging again.

The SQL command bar has two execution icons: **Run** uses the selection/current
statement (also Ctrl+Enter), and **Run all** opens the sequential/atomic script
choices for the whole buffer. EXPLAIN uses the same selection as Run.
Run all offers sequential stop-on-error or atomic policy, up to 100
statements / 1 MiB. Atomic scripts cannot contain transaction controls or join an
existing editor transaction. See each step's outcome for prior committed effects.

Click a header to sort, again to reverse and once more to clear; a hovered header
previews the sort arrow. Shift-click a header adds another sort column, and each
sorted header then shows its position. Filters support grouped AND/OR and
IN lists with typed values; quote a numeric string to compare as text. Counts and
row jumps are explicit: type a row number and press Enter, or use the arrow. Typed inserts and bulk selection deletion remain local
until staged COMMIT. Arbitrary query results, keyless tables, WITHOUT ROWID,
hidden/generated columns and array, struct or union columns remain ineligible for
generated edits.

Transfers are separate from retained-window exports. Complete query export runs
SQL once and writes a new typed JSONL file; it never silently reruns a retained
result. Imports preview explicit mappings/types and offer atomic or confirmed
batch commits. Standard CSV/TSV preserves values with a normal header; choose
spreadsheet protection explicitly if wanted. Writable opening can migrate the
journal to WAL, as disclosed before opt-in. No automatic checkpoint or repair.

This is a working preview, **not a production safety certification**. See
[compatibility evidence and unpassed gates](../contracts/engine-compatibility.md),
[backend contract](../contracts/backend.md), [editing contract](../contracts/editing.md),
[exports/storage](data-formats.md) and [release status](release.md).

## Validate and package

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run --locked -p engine-spike
cargo build --locked -p tursobench-ui
bash scripts/desktop-smoke.sh  # requires Python 3, Weston, timeout and Mesa
bash scripts/discovery-smoke.sh  # startup scan with an isolated home and disposable files
bash scripts/local-project-smoke.sh  # exact local-project schemas; synthetic data only
bash scripts/package-linux.sh
bash scripts/package-smoke.sh  # install/run the trusted archive in a temporary prefix
```

The smoke test uses 100,000 disposable rows, an isolated preferences directory,
and a real Wayland renderer under headless Weston. All native smoke and capture
scripts use `scripts/wayland-run.py`: a private compositor/socket, software GL,
no X display and an assertion against the app's actual display handle. Its
compositor/client logs remain under `target/wayland-smoke/`, including on failure.
Native Hyprland checks complement CI; see the [desktop checklist](desktop-smoke-test.md).
Packages contain a binary, desktop launcher, documentation, lockfile and dependency
license inventory/texts. Build on the intended Linux distribution; a Nix-linked
binary is not a portable Linux tarball. macOS/Windows packages are not promised.

MIT licensed. No tursotui code or tests have been copied. Dependencies retain their
own licenses; consult generated package notices before redistribution.

### SQL recovery

Settings → Queries → Recover SQL documents enables debounced saves of SQL text, document order
and cursor selections. Recovery is separate from preferences, in `sql-recovery.json`
under the application configuration directory (32 MiB total, 64 database entries,
16 documents per database, 1 MiB SQL per document). Reopen a database explicitly to
restore its editors; nothing executes and parameter values/results/table edits are
never saved. SQL literals may contain sensitive information. A database whose editors
are all empty gives back its entry; Settings → Queries lists each saved database with
a button to remove it. Disable saving or clear
saved recovery in Settings → Queries. Clearing preserves live editors; subsequent edits can
be saved again. Errors remain visible in Settings and preserve the last good save.
Only one application instance can write recovery at a time. A damaged/newer recovery
file is preserved and disables saving until it is moved aside while the app is closed.

### Context completion

Ctrl Space uses cached table/view names and inspected schema-map columns. It resolves
FROM/JOIN aliases, qualified columns and CTE names (explicit column lists, simple
projections and AS aliases), including nested scopes and correlated references.
Identifiers are quoted on insertion. Complex expression/derived-table output names
remain unresolved; prefix keyword/name completion remains available. Completion does
not execute SQL or fetch schema on each keystroke; refresh schema after external DDL.

### Query-plan diagnostics

EXPLAIN opens a collapsible plan tree with scan, indexed-lookup and temporary-sort
notes. Raw rows and bytecode remain available; unknown/cyclic plan shapes retain
raw output. For simple single-table equality filters (optionally followed by a
simple ascending ORDER BY), the tree can offer an index draft using cached metadata.
Existing ordinary indexes are checked. Complex joins, expressions and collations
remain manual. Open a draft in the editor to review and execute explicitly, then
compare plans; suggestions do not establish a runtime improvement.

### Data profiling

Checks → Data profiling opens table/column selection. Generate an exact profile or
an explicitly labeled prefix sample (default first 10,000 rows, up to 100,000).
Choose one column or all visible columns on tables up to 24 columns wide. Results
include actual rows examined, NULLs, distinct non-null values, completeness, min/max,
numeric counts/average/floating-point sum, text lengths and top-five frequencies.
Standard deviation is shown only when supported; otherwise its row explains that
limitation. Mixed-type aggregates use numeric/text values as labeled. Empty-table
ratios are NULL. Samples are not random and cannot establish whole-table uniqueness.
Profiles use committed browse state, the read deadline, Stop and normal result budgets;
changes mark retained profiles stale. Refresh explicitly. Sampling bounds retained
source rows, not engine memory; exact distinct/frequency scans may be expensive.

### Administration dashboard

Checks → PRAGMA dashboard reads effective editor/browse/database settings and main,
WAL and coordination-file sizes. Unsupported settings remain visible with individual
errors. Refresh explicitly; sizes are a filesystem snapshot, not a consistent backup.
The bounded editor busy timeout (0–5000 ms) and cache size (64–65536 KiB) controls
require writable access and editor autocommit. Apply reads effective settings back;
values reset on reopen and do not change saved connection defaults. Busy timeout is
editor-local; cache capacity can affect the shared pager. Foreign-key enforcement is
not disabled. Checkpoint and verified backup reuse the existing maintenance panel.

### Multiple database workspaces

Open database now opens a separate workspace while preserving the current database.
Workspaces retain independent sessions, SQL documents, results, layouts,
transactions and staged edits. Use sidebar rows or Ctrl PageUp/PageDown to switch;
Ctrl P searches across open databases or within the selected scope. Duplicate
paths, symlinks and file identities focus an existing session. New opens still require
access review and default to read-only. Close database closes only the selected session.
Application exit waits for every session/export and retains writable-close confirmation;
uncertain outcomes pause exit. Inactive requests continue draining to their owning views.
Each workspace retains the existing 16-view limit and per-session quotas.
Settings → Resources controls overall admission. No database is
silently reopened writable after restart. Connection-local state never crosses database workspaces.

### Database count and memory budget

Settings → **Resources** has one slider for the maximum number of databases
and shows the estimated memory needed at 512 MiB per workspace. Moving it updates both
the admission count and its memory allowance, saves on release and persists across
restarts. For example, selecting six databases shows an estimate of 3 GiB.
The sidebar shows retained workspaces / effective limit.

The Undo icon restores the system recommendation, calculated using 25% of available memory
detected at startup. A tick on the slider marks the recommendation; hover it to see detected available/total RAM.
Linux detection uses `MemAvailable` and includes cgroup v2 limits for the process and
its ancestors when present. If available RAM cannot be detected, the fallback is at
most 1 GiB, also bounded by a quarter of known total RAM. The recommendation is
recalculated on each launch. The slider extends to the estimated capacity of available
memory, or an existing larger limit. Previously saved resource settings remain in
effect until the slider is adjusted or Undo is clicked.

Lowering the setting leaves current sessions, drafts and exports intact and blocks
additional opens until there is capacity. Access-mode reopening reuses its existing
workspace slot. Retained disconnected workspaces also count.
CLI opening and pending access review use the same admission check. Selecting an
already-open database remains possible at the limit. A budget below 512 MiB admits no
new workspace; Settings remains available to adjust it.

This is an admission budget using estimates. Actual engine and allocator memory can
differ, and no OS memory limit is imposed. Query, per-view and per-session quotas
continue to apply independently.

### Schema comparison and migration drafts

Checks → Compare schemas or F7 compares two open database workspaces. Choose the
**desired schema** and **target database**, then capture both. Capture reads committed
`main` schemas even when the editor has an open transaction; it never writes either
file. Tables, columns, constraints, indexes, views and triggers appear as added,
removed, modified or identical. Definitions are compared literally, so cosmetic SQL
differences can appear modified. Expand an object to inspect/copy both full definitions;
column changes and table-constraint/options changes have additional notes.

New ordinary tables/indexes/views/triggers and unconstrained appended columns offer
**Open guarded migration draft in target editor**. Review the SQL and explicitly run
it in writable mode. Run all always uses an atomic transaction for these drafts and
checks the captured target schema after acquiring the write transaction. Guarded
DDL requires explicit `main` targets to avoid temporary-object name shadowing. A changed
target rejects execution before applying statements; refresh comparison and review a
new draft. Existing editor transactions, non-additive statements and read-only access
are rejected. A failed batch rolls back; any uncertain cleanup is reported explicitly.
Each draft addresses one object; dependent objects may require a deliberate order.

Removals, inferred renames, type/constraint changes, and unsupported definitions get
manual rebuild/dependency/data-mapping guidance. They never generate destructive SQL.
Comparison is capped at 10,000 objects / 8 MiB per schema and 1 MiB per definition;
oversized/inconsistent captures fail explicitly. Filtering shows up to 200 objects,
and expanded definitions show a bounded preview with full-definition copying. Each
database snapshot is internally checked; the two databases are captured independently.
Migration drafts retain their guards only in the live workspace and are excluded from
automatic recovery/history. Refresh comparison after reopening. SQL manually copied or
saved as a bookmark is ordinary SQL without the captured guard.
