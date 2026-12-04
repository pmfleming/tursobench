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
app is already running continues until it ends or reaches `--timeout`.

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
| `query` | never | Run one read: SELECT, EXPLAIN of a SELECT, or a PRAGMA that only reads |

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

Run one read: SELECT, EXPLAIN of a SELECT, or a PRAGMA that only reads

```sh
tursobench-cli query <database> <sql> [--params <json>] [--param <value>...] [--rows <n>] [--bytes <n>] [--cell-bytes <n>]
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

Output: Columns and rows, how many rows were seen and whether the result was cut

Example: `tursobench-cli query app.db 'SELECT id, title FROM items WHERE status = ?' --param open`

### Global options

| Option | Default | Meaning |
| --- | --- | --- |
| `--format <format>` |  | Output format. Default: table on a terminal, json otherwise. csv, tsv, typed (lossless typed JSONL) and sql (INSERT statements) need a row result |
| `--timeout <seconds>` | 60 | How long to wait for the database to answer each request |
| `--busy-timeout <ms>` | 250 | How long a locked database is retried (0-5000 ms) |
| `--statement-timeout <ms>` | 30000 | Stop a statement after this long (0 disables; at most 3600000) |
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
