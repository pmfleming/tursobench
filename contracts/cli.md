# Command-line contract

`tursobench-cli` reads Turso databases from a terminal or an agent, without
the desktop window. It is a separate binary built from `crates/tursobench-cli`;
it links the same database layer as the app and adds no network code.

## Recording

Every command that names a database is recorded in TursoBench's activity
store *before* it runs; a command that cannot be recorded does not run. The
record holds the command, who ran it, when, and how it ended: rows, rows
changed, whether the result was cut, elapsed time and the error kind. The
store is `$XDG_STATE_HOME/tursobench/activity.db` (or
`~/.local/state/tursobench/activity.db`), in a 0700 folder, mode 0600. The CLI
and the app hold it open at once through Turso's multiprocess WAL.

Commands from one caller form one session. The caller is the nearest process
above the CLI that is not a shell or wrapper (an agent's process, normally),
named by its `/proc` command name; `TURSOBENCH_SESSION=<name>` groups
commands under a name instead. This is a label, not authentication.

A database is **sensitive** unless the user marks it otherwise. A sensitive
database's records keep no SQL, parameters, arguments or error text; only the
command, the caller, the time and the outcome. A database marked not
sensitive also keeps the SQL, its parameter values and the arguments.

A running command whose process ends without recording an outcome is shown
as interrupted (the record keeps its process ID and start time, so a reused
PID is not mistaken for it). Each database keeps its newest 200 sessions.

## Reads

Every command opens the database read-only unless it writes. Opening follows
the app's admission rules: a file held by a legacy writer, or reserved by
another read-only session, is busy (exit 3). Two read-only sessions cannot
share one file, so a command retries a busy open for up to 2 seconds; parallel
commands on one file take turns.

`query` runs on a dedicated connection opened with `PRAGMA query_only = 1`,
which sees committed data only. A parser gate accepts exactly one `SELECT`
(including `WITH` and `VALUES`), `EXPLAIN [QUERY PLAN]` of one, or a PRAGMA
from a fixed list that only reports (`table_info(t)`, `index_list(t)`,
`page_count`, `integrity_check` and the like). Anything else is refused with
exit 4 before it is prepared; the engine refuses writes on that connection
even if the gate were wrong.

Results keep at most `--rows` rows (default 1,000, at most 10,000) and
`--bytes` of values (default and most 8 MiB). A value longer than
`--cell-bytes` (default 64 KiB) is kept as its size, storage class and first
64 bytes. A cut result says so in `result.delivery` (`limited`) and a note.

Ctrl-C, SIGTERM or SIGHUP stop a running read, close the session (releasing
its locks) and record the command as failed with kind `interrupted`. A second
signal exits at once.

### Rows and paging

`rows` reads a table page by page on the app's browse path: filters bind
typed values, identifiers are quoted, and ties are broken by the primary
key. A page that may have more rows prints `next_page`, an opaque token for
`--after`. It names the table, the filters and the order, and is refused
with any others. When the table has a non-null primary key of up to eight
columns, the token seeks past the last row; otherwise it continues by
offset. No snapshot spans pages: committed changes between pages can move
rows. A full page always offers a token, so the last page can be empty.

`refs` reads what a row's foreign keys name and every table whose foreign
keys name the row, with counts and up to `--rows` referring rows each.
Implicit parent keys resolve through the parent's ordered primary key.

### Large values

A row's value longer than the cell budget stays in the session as a handle
(64 MiB per value, 256 MiB per session). `value` reads it in 64 KiB requests
(`--as hex|text|base64`, from `--offset`, at most 1 MiB per command), loads it
whole up to 16 MiB to decode it (UUID, vector, image size, JSON, JSONB, BSON,
CBOR, plist, geometry), searches it for 1-1,024 bytes from an offset, or
saves its exact bytes to a new file with atomic, no-overwrite publication.
Handles end with the command, so each command looks the row up again.

### Transfers

`export` streams every row of a table (with `--where`, `--in` and `--sort`)
or of a read to a new typed JSONL v2 file with an exact final row count,
published atomically and never over an existing file. Its SQL passes the
same gate as `query`. A query export runs on the session's editor
connection, so, attached to the app, it can see a transaction the app's
editor has open. `import preview` reads at most ten rows / 1 MiB of a JSONL,
JSON, CSV or TSV file as an import would, and writes nothing.

`schema diff` opens the other database read-only (it must not be open
elsewhere) and lists added, removed and changed objects. The migration
draft it prints is only text; nothing is run.

### Coverage

Every operation of the database layer is either reached by a command or
withheld with a reason: `help --json` lists them under `operations`. The
mapping is an exhaustive `match` in `crates/tursobench-cli/src/coverage.rs`,
so a new operation does not compile until it is classified.

## Writes and approval

`query --write`, `script --write`, `edit`, `import`, `migrate`, `checkpoint`
and `backup` change the database, and none of them runs until a person
approves it. The command records itself as pending and asks in the activity
store, with what will run: the SQL and parameter values, an edit as plain
statements, an import's file, table and mapping. It then waits (`--wait`,
default 300 s). A person decides with the card in TursoBench's chat for that
database, or with `approvals approve <id>` at a terminal. Without a decision
in time the command exits 7 (`pending`); the same command with
`--approval <id>` continues it. A request expires after `--expires` (default
15 minutes), exit 6. A rejection exits 5 and nothing runs.

An approval names one exact command: a SHA-256 of the database's canonical
path, the command and its arguments (not `--wait`, `--no-wait`, `--expires`
or `--approval`). A different command cannot use it. It allows one run: the
process that runs the write claims it in the store first, and a second use
is refused. While TursoBench holds the database, the app claims and runs it
on its own session; the control socket refuses any write without an approval
it claims itself, whoever asks. If the app holds the database read-only, the
write waits up to `--timeout` for the person to reopen it read/write (the
card offers this through the usual access dialog), and the approval stays
usable until it expires.

SQL writes run as one atomic script: every statement is checked before the
first runs, transaction statements are refused, the editor must be in
autocommit (so a write never joins a transaction open in the app), and any
failure rolls back the whole script. Writes take named parameters only.
`edit` reads each row by its key and commits through the app's staged-edit
path: every original value is matched inside `BEGIN IMMEDIATE`, so a row
changed since it was read rejects the whole batch. `migrate` runs only
additive DDL, and only while the schema is still the one it was written for.
`backup` needs the database closed everywhere and publishes a verified copy.
An outcome the engine cannot confirm exits 8 (`unknown`).

### Who may approve

Approval needs a person, so `approvals approve` reads from the controlling
terminal (`/dev/tty`), never from standard input, and asks for the request's
number to be typed. It refuses a request made from its own terminal session
or by a process above it (the process that asked is recorded separately from
the session-grouping name, which `TURSOBENCH_SESSION` can change). An agent's
shell has no controlling terminal, so it cannot approve. `approvals pin` sets
a PIN that terminal approvals must also type; its verifier is 200,000 rounds
of salted SHA-256. The asker may withdraw its own request with
`approvals reject` without a terminal; rejecting anyone else's needs one.

These checks stop an agent approving its own writes through the CLI. They
are not a boundary against a program that deliberately writes the activity
store or the database file itself; that program could change the file
directly anyway.

### Sensitive databases

`sensitive <database>` says whether a database is sensitive; `on` or `off`
changes it, at a terminal only. Turning it on says how many stored
statements and parameter sets it will remove and asks for `remove` to be
typed; nothing is removed otherwise. The app offers the same choice under
Records in the database's Agent panel, with the same warning. A database
that is not sensitive also keeps the parameter values of queries in the
app's own query history, and reopening one restores them; making it
sensitive, here or in the app, removes those too. A pending approval keeps
its request (it must be shown to the person) until it is decided or
expires, then a sensitive database's copy is removed.

## Attaching to the app

A database open in TursoBench is reserved by the app's session, so the CLI
cannot open it. Instead the app listens on `control-<pid>.sock` in this
user's private runtime folder (`$XDG_RUNTIME_DIR/tursobench`, mode 0700; the
socket is 0600) and answers only peers with the same UID. Before opening a
file, the CLI asks each such socket which databases it holds (by canonical
path, waiting at most a second each). If one holds the database, the CLI
sends it the whole command and prints the report it returns; the app runs it
on its own session with the same code. `info` reports `attached_to_app`, and
the record marks the command as run by the app.

The app offers a database only while its session is open and ready, and
stops when it closes. Reads still use the `query_only` lane, so they see
committed data only and never join a transaction open in the app's editor.
If the app lets go between the question and the command, the CLI opens the
file itself. `--standalone` never asks the app; while the app holds the file
it is then busy (exit 3). An interrupted CLI stops waiting, but a command the
app is already running continues until it ends or reaches `--timeout`. At
`--timeout` the running statement is stopped, writes included, and undone.

Leftover sockets of apps that have exited are removed when found.

## Output

On a terminal the default format is a table; otherwise JSON:

```json
{"command": "query", "database": "/abs/app.db", "ok": true, "exit": 0, "status": "ok",
 "error": null, "result": {"columns": [...], "rows": [[...]], "row_count": 2,
 "rows_seen": 2, "delivery": "complete", "changed": 0, "elapsed_ms": 1}, "notes": []}
```

JSON cells are `null`, numbers, strings, or objects: a blob is
`{"blob_bytes", "kind", "hex"}` (whole up to 1 KiB, otherwise `head_hex`), and
a value too long to keep is `{"deferred_bytes", "storage", "kind", "head_hex"}`.
`kind` names what the bytes are (`png`, `uuid`, `jsonb`, `text`, …). A
non-finite real is a string. `--format typed` prints the lossless typed JSONL
of [data formats](../docs/data-formats.md#typed-jsonl-v1); `csv`, `tsv`,
`sql` and `jsonl` (one object per row) print rows only. Notes and errors go
to standard error in the row formats and the table.

## Reference

The reference below is generated by `tursobench-cli help --markdown`; a test
fails when it differs. `tursobench-cli help --json` describes the same
commands, arguments, defaults and exit codes as one JSON document.

<!-- reference:start -->
| Command | Writes | Summary |
| --- | --- | --- |
| `help` | never | Describe the commands, their arguments, outputs and exit codes |
| `completions` | never | Print a shell completion script |
| `check` | never | Check whether a file can be opened, without opening it or creating anything |
| `info` | never | File size, journal mode, pages, object counts, access and sensitivity |
| `tables` | never | List tables, views, indexes and triggers |
| `describe` | never | Columns, primary key, indexes, foreign keys and DDL of one table or view |
| `query` | with --write | Run one statement: a read, or with --write a change that a person approves first |
| `find` | never | Find Turso and SQLite database files under a folder, by their header |
| `doctor` | never | Integrity and foreign-key checks, with journal mode and free pages |
| `ddl` | never | The CREATE statement of one table, view, index or trigger, however long |
| `relationships` | never | Every table with its primary key and the foreign keys it declares |
| `schema diff` | never | Compare two schemas object by object, with additive migration drafts |
| `rows` | never | Page through a table's rows with filters and sorting |
| `row` | never | One row by its key, every column |
| `refs` | never | What one row refers to, and every row that refers to it |
| `count` | never | Count a table's rows, optionally filtered (a full scan) |
| `profile` | never | Per-column nulls, distinct values, ranges, lengths and averages |
| `explain` | never | The query plan (or bytecode) of a statement, without running it |
| `script` | with --write | Run several statements in order: reads, or with --write changes in one approved transaction |
| `sql check` | never | Parse SQL with Turso's parser and say what each statement would do |
| `sql split` | never | Split a script into statements the way the engine reads it |
| `sql params` | never | The parameters a statement takes, and a --params template |
| `value` | never | Read, decode, search or save one value whole, however large |
| `export` | never | Stream every row of a table or a read to a new typed JSONL file |
| `import preview` | never | Read the first rows of a JSONL, JSON, CSV or TSV file as an import would |
| `edit` | always | Update, insert or delete rows by key, with original-value conflict checks |
| `import` | always | Insert the rows of a JSONL, JSON, CSV or TSV file into a table |
| `migrate` | always | Run additive DDL only while the schema is still the one it was written for |
| `checkpoint` | always | Move the write-ahead log into the database file |
| `backup` | always | A verified copy of a closed database in a new file |
| `approvals` | never | List the writes waiting for approval, on every database |
| `approvals show` | never | Everything a request asks to run |
| `approvals approve` | never | Approve a write, typed at a terminal by a person (never from the session that asked) |
| `approvals reject` | never | Reject a write; its asker may also withdraw its own request this way |
| `approvals pin` | never | Set (or --clear) a PIN that terminal approvals must type |
| `sensitive` | never | Whether this database's records keep SQL and parameters; change it at a terminal |

### `help`

Describe the commands, their arguments, outputs and exit codes

```sh
tursobench-cli help [<command>] [--json] [--markdown]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<command>` | text |  | A command to describe |
| `--json` | flag |  | Describe every command, argument and exit code as JSON |
| `--markdown` | flag |  | The command reference as Markdown |

Output: Text, or with --json one object describing every command

Example: `tursobench-cli help --json`

### `completions`

Print a shell completion script

```sh
tursobench-cli completions <shell>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<shell>` | bash \| zsh \| fish |  | Shell to complete for |

Output: A script for the shell to source

Example: `tursobench-cli completions bash > ~/.local/share/bash-completion/completions/tursobench-cli`

### `check`

Check whether a file can be opened, without opening it or creating anything

```sh
tursobench-cli check <database>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |

Output: openable, and the reason when it is not (busy files exit 3)

Example: `tursobench-cli check app.db`

### `info`

File size, journal mode, pages, object counts, access and sensitivity

```sh
tursobench-cli info <database>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |

Output: One object of facts about the database

Example: `tursobench-cli info app.db`

### `tables`

List tables, views, indexes and triggers

```sh
tursobench-cli tables <database> [--kind <kind>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `--kind <kind>` | table \| view \| index \| trigger \| all | all | Only objects of this kind |

Output: Rows of type, name, table and DDL (DDL over 16 KiB is left out; use `ddl`)

Example: `tursobench-cli tables app.db --kind table`

### `describe`

Columns, primary key, indexes, foreign keys and DDL of one table or view

```sh
tursobench-cli describe <database> <table>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |

Output: One object; as rows, one per column

Example: `tursobench-cli describe app.db items`

### `query`

Run one statement: a read, or with --write a change that a person approves first

```sh
tursobench-cli query <database> <sql> [--params <json>] [--param <value>...] [--rows <n>] [--bytes <n>] [--cell-bytes <n>] [--write] [--approval <id>] [--wait <seconds>] [--no-wait] [--expires <seconds>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<sql>` | sql |  | One SQL statement; `-` reads standard input, `@file` reads a file |
| `--params <json>` | json |  | Parameter values: a JSON array for ?/?NNN, or an object keyed by name with its prefix (":id"). Blobs as {"type":"Blob","value":[bytes]} |
| `--param <value>...` | text |  | One positional parameter, in order; JSON if it parses as JSON, otherwise text. Repeatable; not with --params |
| `--rows <n>` | integer | 1000 | Most rows kept (1-10000); the result says when it was cut |
| `--bytes <n>` | integer | 8388608 | Most value bytes kept across the result (at most 8 MiB) |
| `--cell-bytes <n>` | integer | 65536 | A longer value is kept as a size and its first 64 bytes; read it whole with `value` |
| `--write` | flag |  | Allow changes: the SQL runs once a person approves it, as one transaction that commits or rolls back whole |
| `--approval <id>` | integer |  | Continue an approval request made earlier for this same command, instead of asking again |
| `--wait <seconds>` | integer | 300 | How long to wait for a decision before exiting 7 (pending); the request stays open |
| `--no-wait` | flag |  | Ask for approval and exit 7 (pending) at once with the request's id |
| `--expires <seconds>` | integer | 900 | How long a new request may wait for a decision and, once approved, for its one run |

Output: Columns and rows, how many rows were seen and changed, and whether the result was cut. Without --write only SELECT, EXPLAIN of one and PRAGMAs that only read run

Example: `tursobench-cli query app.db 'SELECT id, title FROM items WHERE status = ?' --param open`

### `find`

Find Turso and SQLite database files under a folder, by their header

```sh
tursobench-cli find [<folder>] [--depth <n>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<folder>` | path |  | Where to look (default: the current folder) |
| `--depth <n>` | integer | 4 | How many folders deep to look (0-12) |

Output: Rows of path, size and whether each could be opened now

Example: `tursobench-cli find ~/projects --depth 3`

### `doctor`

Integrity and foreign-key checks, with journal mode and free pages

```sh
tursobench-cli doctor <database>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |

Output: healthy, and each problem found (a full scan; it may be slow)

Example: `tursobench-cli doctor app.db`

### `ddl`

The CREATE statement of one table, view, index or trigger, however long

```sh
tursobench-cli ddl <database> <table>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |

Output: The statement as stored

Example: `tursobench-cli ddl app.db items`

### `relationships`

Every table with its primary key and the foreign keys it declares

```sh
tursobench-cli relationships <database>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |

Output: Tables and their foreign keys; as rows, one per foreign key

Example: `tursobench-cli relationships app.db --format table`

### `schema diff`

Compare two schemas object by object, with additive migration drafts

```sh
tursobench-cli schema diff <database> <other>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<other>` | path |  | The database to compare with; differences say what would change this one to match it |

Output: Each added, removed or changed object, its details and a migration draft when one is safe

Example: `tursobench-cli schema diff app.db app-next.db`

### `rows`

Page through a table's rows with filters and sorting

```sh
tursobench-cli rows <database> <table> [--where <filter>...] [--in <column=[values]>...] [--sort <column>...] [--rows <n>] [--offset <n>] [--after <page>] [--columns <a,b>] [--cell-bytes <n>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |
| `--where <filter>...` | text |  | Keep rows where `column=value`; also !=, <, >, <=, >=, ~ (contains), `column:null` and `column:notnull`. The value is JSON if it parses, otherwise text. Repeatable; all must hold |
| `--in <column=[values]>...` | text |  | Keep rows whose column is one of a JSON array of values. Repeatable |
| `--sort <column>...` | text |  | Order by a column; `-column` for descending. Repeatable, most significant first; the primary key breaks ties |
| `--rows <n>` | integer | 100 | Rows per page (1-1000) |
| `--offset <n>` | integer | 0 | Skip this many rows first |
| `--after <page>` | text |  | Continue from the `next_page` token a previous page printed, with the same filters and order |
| `--columns <a,b>` | text |  | Print only these columns, in this order |
| `--cell-bytes <n>` | integer | 65536 | A longer value is kept as a size and its first 64 bytes; read it whole with `value` |

Output: One page of rows, and next_page to pass to --after for the next

Example: `tursobench-cli rows app.db items --where status=open --sort -priority --rows 50`

### `row`

One row by its key, every column

```sh
tursobench-cli row <database> <table> --key <column=value>... [--cell-bytes <n>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |
| `--key <column=value>...` | text |  | Identify the row by a column and its value (all primary-key columns, or any unique set). Repeatable |
| `--cell-bytes <n>` | integer | 65536 | A longer value is kept as a size and its first 64 bytes; read it whole with `value` |

Output: The row as an object of column values

Example: `tursobench-cli row app.db items --key id=42`

### `refs`

What one row refers to, and every row that refers to it

```sh
tursobench-cli refs <database> <table> --key <column=value>... [--rows <n>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |
| `--key <column=value>...` | text |  | Identify the row by a column and its value (all primary-key columns, or any unique set). Repeatable |
| `--rows <n>` | integer | 20 | Referring rows shown per relationship (0-100) |

Output: Parents this row's foreign keys name, then each referring table with a count and rows

Example: `tursobench-cli refs app.db projects --key id=1`

### `count`

Count a table's rows, optionally filtered (a full scan)

```sh
tursobench-cli count <database> <table> [--where <filter>...] [--in <column=[values]>...]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |
| `--where <filter>...` | text |  | Keep rows where `column=value`; also !=, <, >, <=, >=, ~ (contains), `column:null` and `column:notnull`. The value is JSON if it parses, otherwise text. Repeatable; all must hold |
| `--in <column=[values]>...` | text |  | Keep rows whose column is one of a JSON array of values. Repeatable |

Output: The count

Example: `tursobench-cli count app.db items --where status=open`

### `profile`

Per-column nulls, distinct values, ranges, lengths and averages

```sh
tursobench-cli profile <database> <table> [--column <column>] [--sample <n>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |
| `--column <column>` | text |  | Only this column |
| `--sample <n>` | integer |  | Profile only the first n rows (1-100000), not the whole table |

Output: One row per metric, one column per profiled column (up to 24; name one for wider tables)

Example: `tursobench-cli profile app.db items --sample 10000`

### `explain`

The query plan (or bytecode) of a statement, without running it

```sh
tursobench-cli explain <database> <sql> [--params <json>] [--param <value>...] [--bytecode]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<sql>` | sql |  | One SQL statement; `-` reads standard input, `@file` reads a file |
| `--params <json>` | json |  | Parameter values: a JSON array for ?/?NNN, or an object keyed by name with its prefix (":id"). Blobs as {"type":"Blob","value":[bytes]} |
| `--param <value>...` | text |  | One positional parameter, in order; JSON if it parses as JSON, otherwise text. Repeatable; not with --params |
| `--bytecode` | flag |  | The engine's bytecode instead of the query plan |

Output: The plan's rows

Example: `tursobench-cli explain app.db 'SELECT * FROM items WHERE project_id = 3'`

### `script`

Run several statements in order: reads, or with --write changes in one approved transaction

```sh
tursobench-cli script <database> <sql> [--params <json>] [--rows <n>] [--bytes <n>] [--cell-bytes <n>] [--write] [--approval <id>] [--wait <seconds>] [--no-wait] [--expires <seconds>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<sql>` | sql |  | One SQL statement; `-` reads standard input, `@file` reads a file |
| `--params <json>` | json |  | Parameter values: a JSON array for ?/?NNN, or an object keyed by name with its prefix (":id"). Blobs as {"type":"Blob","value":[bytes]} |
| `--rows <n>` | integer | 1000 | Most rows kept (1-10000); the result says when it was cut |
| `--bytes <n>` | integer | 8388608 | Most value bytes kept across the result (at most 8 MiB) |
| `--cell-bytes <n>` | integer | 65536 | A longer value is kept as a size and its first 64 bytes; read it whole with `value` |
| `--write` | flag |  | Allow changes: the SQL runs once a person approves it, as one transaction that commits or rolls back whole |
| `--approval <id>` | integer |  | Continue an approval request made earlier for this same command, instead of asking again |
| `--wait <seconds>` | integer | 300 | How long to wait for a decision before exiting 7 (pending); the request stays open |
| `--no-wait` | flag |  | Ask for approval and exit 7 (pending) at once with the request's id |
| `--expires <seconds>` | integer | 900 | How long a new request may wait for a decision and, once approved, for its one run |

Output: One result per statement; the first failure stops the rest (and with --write rolls all back)

Example: `tursobench-cli script app.db @report.sql --params '{":since": "2026-01-01"}'`

### `sql check`

Parse SQL with Turso's parser and say what each statement would do

```sh
tursobench-cli sql check <sql>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<sql>` | sql |  | SQL text; `-` reads standard input, `@file` reads a file |

Output: Each statement, whether `query` accepts it, and its parameters

Example: `tursobench-cli sql check 'SELECT * FROM t WHERE id = :id'`

### `sql split`

Split a script into statements the way the engine reads it

```sh
tursobench-cli sql split <sql>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<sql>` | sql |  | SQL text; `-` reads standard input, `@file` reads a file |

Output: The statements, in order

Example: `tursobench-cli sql split @migration.sql`

### `sql params`

The parameters a statement takes, and a --params template

```sh
tursobench-cli sql params <sql>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<sql>` | sql |  | SQL text; `-` reads standard input, `@file` reads a file |

Output: Parameter names in order and a JSON template

Example: `tursobench-cli sql params 'SELECT * FROM t WHERE a = :a AND b = ?2'`

### `value`

Read, decode, search or save one value whole, however large

```sh
tursobench-cli value <database> <table> --key <column=value>... --column <column> [--as <view>] [--offset <n>] [--length <n>] [--save <path>] [--find <hex>] [--find-text <text>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |
| `--key <column=value>...` | text |  | Identify the row by a column and its value (all primary-key columns, or any unique set). Repeatable |
| `--column <column>` | text |  | The column holding the value |
| `--as <view>` | summary \| hex \| text \| base64 \| decode | summary | summary: size and kind; hex, text or base64: the bytes from --offset; decode: UUID, vector, image size, JSON, JSONB, BSON, CBOR, plist or geometry |
| `--offset <n>` | integer | 0 | First byte to show or search from |
| `--length <n>` | integer | 65536 | Most bytes to show (at most 1048576) |
| `--save <path>` | path |  | Write the exact bytes to a new file (never overwrites) |
| `--find <hex>` | text |  | Find these bytes (hex) and print where |
| `--find-text <text>` | text |  | Find this UTF-8 text and print where |

Output: The value's size and kind, the bytes or decoding asked for, a match offset, or the saved file

Example: `tursobench-cli value app.db pets --key id=1 --column photo --save photo.png`

### `export`

Stream every row of a table or a read to a new typed JSONL file

```sh
tursobench-cli export <database> <file> [--table <table>] [--sql <sql>] [--where <filter>...] [--in <column=[values]>...] [--sort <column>...] [--params <json>] [--param <value>...]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<file>` | path |  | A new .jsonl file (never overwrites) |
| `--table <table>` | text |  | Export every row of this table, in --sort order, kept by --where/--in |
| `--sql <sql>` | sql |  | Export every row of this read (SELECT, or EXPLAIN of one); `-` or `@file` read it |
| `--where <filter>...` | text |  | Keep rows where `column=value`; also !=, <, >, <=, >=, ~ (contains), `column:null` and `column:notnull`. The value is JSON if it parses, otherwise text. Repeatable; all must hold |
| `--in <column=[values]>...` | text |  | Keep rows whose column is one of a JSON array of values. Repeatable |
| `--sort <column>...` | text |  | Order by a column; `-column` for descending. Repeatable, most significant first; the primary key breaks ties |
| `--params <json>` | json |  | Parameter values: a JSON array for ?/?NNN, or an object keyed by name with its prefix (":id"). Blobs as {"type":"Blob","value":[bytes]} |
| `--param <value>...` | text |  | One positional parameter, in order; JSON if it parses as JSON, otherwise text. Repeatable; not with --params |

Output: Rows written; the file ends with an exact row count

Example: `tursobench-cli export app.db items.jsonl --table items --where status=open`

### `import preview`

Read the first rows of a JSONL, JSON, CSV or TSV file as an import would

```sh
tursobench-cli import preview <database> <file> [--format-in <format>] [--null <text>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<file>` | path |  | The file to read |
| `--format-in <format>` | jsonl \| json \| csv \| tsv |  | The file's format; by default from its extension |
| `--null <text>` | text | \N | Unquoted text that means NULL in CSV and TSV |

Output: The file's columns and up to ten rows

Example: `tursobench-cli import preview app.db new-items.csv`

### `edit`

Update, insert or delete rows by key, with original-value conflict checks

```sh
tursobench-cli edit <database> <table> [--key <column=value>...] [--set <column=value>...] [--insert] [--delete] [--batch <json>] [--approval <id>] [--wait <seconds>] [--no-wait] [--expires <seconds>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<table>` | text |  | Table or view name, exactly as stored |
| `--key <column=value>...` | text |  | The row to update or delete, by a column and its value. Repeatable |
| `--set <column=value>...` | text |  | A column's new value (JSON if it parses, otherwise text; {"type":"Null"} for NULL). Repeatable |
| `--insert` | flag |  | Insert a row with the --set values; other columns take their defaults |
| `--delete` | flag |  | Delete the --key row |
| `--batch <json>` | sql |  | Several changes as a JSON array of {"op":"update","key":{…},"set":{…}}, {"op":"insert","set":{…}} or {"op":"delete","key":{…}}; `@file` or `-` read it. At most 1,000 |
| `--approval <id>` | integer |  | Continue an approval request made earlier for this same command, instead of asking again |
| `--wait <seconds>` | integer | 300 | How long to wait for a decision before exiting 7 (pending); the request stays open |
| `--no-wait` | flag |  | Ask for approval and exit 7 (pending) at once with the request's id |
| `--expires <seconds>` | integer | 900 | How long a new request may wait for a decision and, once approved, for its one run |

Output: How many changes committed; a row changed since it was read rejects the whole batch

Example: `tursobench-cli edit app.db items --key id=42 --set status=done`

### `import`

Insert the rows of a JSONL, JSON, CSV or TSV file into a table

```sh
tursobench-cli import <database> <file> --table <table> [--format-in <format>] [--map <source=column>...] [--types <kinds>] [--null <text>] [--batches] [--approval <id>] [--wait <seconds>] [--no-wait] [--expires <seconds>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<file>` | path |  | The file to read |
| `--table <table>` | text |  | The table the rows go into; it must exist |
| `--format-in <format>` | jsonl \| json \| csv \| tsv |  | The file's format; by default from its extension |
| `--map <source=column>...` | text |  | Put a file column into a table column; `source=` skips it. Unmapped columns go to the column of the same name, if any. Repeatable |
| `--types <kinds>` | text |  | For CSV and TSV: each file column's type, comma-separated: text, integer, real or blob (hex). Default text |
| `--null <text>` | text | \N | Unquoted text that means NULL in CSV and TSV |
| `--batches` | flag |  | Commit every 1,000 rows or 8 MiB instead of all or nothing; a later failure keeps the earlier batches |
| `--approval <id>` | integer |  | Continue an approval request made earlier for this same command, instead of asking again |
| `--wait <seconds>` | integer | 300 | How long to wait for a decision before exiting 7 (pending); the request stays open |
| `--no-wait` | flag |  | Ask for approval and exit 7 (pending) at once with the request's id |
| `--expires <seconds>` | integer | 900 | How long a new request may wait for a decision and, once approved, for its one run |

Output: Rows read and inserted, and the batches committed before any failure

Example: `tursobench-cli import app.db new-items.csv --table items --types integer,text`

### `migrate`

Run additive DDL only while the schema is still the one it was written for

```sh
tursobench-cli migrate <database> <sql> [--approval <id>] [--wait <seconds>] [--no-wait] [--expires <seconds>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<sql>` | sql |  | Additive DDL (CREATE … / ALTER TABLE … ADD COLUMN), as `schema diff` drafts it; `-` or `@file` read it |
| `--approval <id>` | integer |  | Continue an approval request made earlier for this same command, instead of asking again |
| `--wait <seconds>` | integer | 300 | How long to wait for a decision before exiting 7 (pending); the request stays open |
| `--no-wait` | flag |  | Ask for approval and exit 7 (pending) at once with the request's id |
| `--expires <seconds>` | integer | 900 | How long a new request may wait for a decision and, once approved, for its one run |

Output: Each statement's outcome; a schema that changed meanwhile runs nothing

Example: `tursobench-cli migrate app.db @add-columns.sql`

### `checkpoint`

Move the write-ahead log into the database file

```sh
tursobench-cli checkpoint <database> [--approval <id>] [--wait <seconds>] [--no-wait] [--expires <seconds>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `--approval <id>` | integer |  | Continue an approval request made earlier for this same command, instead of asking again |
| `--wait <seconds>` | integer | 300 | How long to wait for a decision before exiting 7 (pending); the request stays open |
| `--no-wait` | flag |  | Ask for approval and exit 7 (pending) at once with the request's id |
| `--expires <seconds>` | integer | 900 | How long a new request may wait for a decision and, once approved, for its one run |

Output: Whether the checkpoint completed

Example: `tursobench-cli checkpoint app.db`

### `backup`

A verified copy of a closed database in a new file

```sh
tursobench-cli backup <database> <file> [--approval <id>] [--wait <seconds>] [--no-wait] [--expires <seconds>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<file>` | path |  | A new file for the verified copy (never overwrites) |
| `--approval <id>` | integer |  | Continue an approval request made earlier for this same command, instead of asking again |
| `--wait <seconds>` | integer | 300 | How long to wait for a decision before exiting 7 (pending); the request stays open |
| `--no-wait` | flag |  | Ask for approval and exit 7 (pending) at once with the request's id |
| `--expires <seconds>` | integer | 900 | How long a new request may wait for a decision and, once approved, for its one run |

Output: Where the verified copy was published. Not while TursoBench has the database open

Example: `tursobench-cli backup app.db app-backup.db`

### `approvals`

List the writes waiting for approval, on every database

```sh
tursobench-cli approvals
```

Output: Each request: number, database, command, who asked and when it expires

Example: `tursobench-cli approvals`

### `approvals show`

Everything a request asks to run

```sh
tursobench-cli approvals show <id>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<id>` | integer |  | The request's number |

Output: The request: its command, SQL, parameters and arguments, and its state

Example: `tursobench-cli approvals show 12`

### `approvals approve`

Approve a write, typed at a terminal by a person (never from the session that asked)

```sh
tursobench-cli approvals approve <id>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<id>` | integer |  | The request's number |

Output: The decision. Needs a terminal; asks for the PIN when one is set

Example: `tursobench-cli approvals approve 12`

### `approvals reject`

Reject a write; its asker may also withdraw its own request this way

```sh
tursobench-cli approvals reject <id>
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<id>` | integer |  | The request's number |

Output: The decision

Example: `tursobench-cli approvals reject 12`

### `approvals pin`

Set (or --clear) a PIN that terminal approvals must type

```sh
tursobench-cli approvals pin [--clear]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `--clear` | flag |  | Remove the PIN |

Output: Whether a PIN is set. Needs a terminal

Example: `tursobench-cli approvals pin`

### `sensitive`

Whether this database's records keep SQL and parameters; change it at a terminal

```sh
tursobench-cli sensitive <database> [<on|off>]
```

| Argument | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `<database>` | path |  | Path to the Turso database file |
| `<on\|off>` | on \| off |  | on: keep no SQL, parameters or arguments (removes those already kept, after asking); off: keep them. Without it, says which applies |

Output: Whether the database is sensitive, and what was removed

Example: `tursobench-cli sensitive app.db off`

### Global options

| Option | Default | Meaning |
| --- | --- | --- |
| `--format <format>` |  | Output format. Default: table on a terminal, json otherwise. csv, tsv, typed (lossless typed JSONL) and sql (INSERT statements) need a row result |
| `--timeout <seconds>` | 60 | How long to wait for the database to answer each request; a statement still running is stopped, and a write undone |
| `--busy-timeout <ms>` | 250 | How long a locked database is retried (0-5000 ms) |
| `--statement-timeout <ms>` | 30000 | Stop a statement after this long (0 disables; at most 3600000). A write is limited only when this is given. In a running app it can only shorten --timeout |
| `--standalone` |  | Never hand the command to a running TursoBench; open the file directly (busy while the app has it open) |
| `--help` |  | Show this command's help |

### Exit codes

| Code | Name | Meaning |
| --- | --- | --- |
| 0 | `ok` | The command did what it was asked |
| 1 | `failed` | The command or its SQL failed; nothing more is known to have changed |
| 2 | `usage` | The command line was not understood |
| 3 | `busy` | The database is locked by another program; retrying later may work |
| 4 | `refused` | Not allowed as asked: a write without approval, or a read that would write |
| 5 | `rejected` | A person rejected the write |
| 6 | `expired` | No one answered the approval request in time |
| 7 | `pending` | The approval request is waiting; run the same command with --approval <id> later |
| 8 | `unknown` | A write's outcome is unknown; inspect the database before retrying |
<!-- reference:end -->
