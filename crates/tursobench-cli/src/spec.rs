//! The one table of commands. The parser, `--help`, `help --json`,
//! `help --markdown` and shell completions are all generated from it, so
//! they cannot drift apart.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// SQL text; `-` reads it from standard input, `@path` from a file.
    Sql,
    Integer,
    /// A file path, made absolute before the command runs anywhere.
    Path,
    /// Present or absent; takes no value.
    Flag,
    Json,
    Choice(&'static [&'static str]),
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Sql => "sql",
            Self::Integer => "integer",
            Self::Path => "path",
            Self::Flag => "flag",
            Self::Json => "json",
            Self::Choice(_) => "choice",
        }
    }
}

#[derive(Debug)]
pub struct Arg {
    pub name: &'static str,
    pub positional: bool,
    pub kind: Kind,
    pub required: bool,
    pub repeat: bool,
    pub default: Option<&'static str>,
    pub placeholder: &'static str,
    pub help: &'static str,
}
impl Arg {
    /// How the argument is written in a usage line.
    pub fn usage(&self) -> String {
        let core = if self.positional {
            format!("<{}>", self.placeholder)
        } else if self.kind == Kind::Flag {
            format!("--{}", self.name)
        } else {
            format!("--{} <{}>", self.name, self.placeholder)
        };
        let core = if self.repeat {
            format!("{core}...")
        } else {
            core
        };
        if self.required {
            core
        } else {
            format!("[{core}]")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Writes {
    Never,
    /// Only with `--write`, and only once a person approves it.
    WithFlag,
    /// Always a write; always needs approval.
    Always,
}
impl Writes {
    pub fn name(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::WithFlag => "with --write",
            Self::Always => "always",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Help,
    Locate,
    Schema,
    Rows,
    Sql,
    Values,
    Transfer,
    Write,
    Approvals,
}
impl Group {
    pub const ALL: [Self; 9] = [
        Self::Locate,
        Self::Schema,
        Self::Rows,
        Self::Sql,
        Self::Values,
        Self::Transfer,
        Self::Write,
        Self::Approvals,
        Self::Help,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Help => "Help",
            Self::Locate => "Locate",
            Self::Schema => "Schema",
            Self::Rows => "Rows",
            Self::Sql => "SQL",
            Self::Values => "Values",
            Self::Transfer => "Transfer",
            Self::Write => "Write",
            Self::Approvals => "Approvals and privacy",
        }
    }
}

#[derive(Debug)]
pub struct Command {
    pub name: &'static str,
    pub group: Group,
    pub summary: &'static str,
    /// Whether the first positional argument names a database.
    pub database: bool,
    pub writes: Writes,
    pub args: &'static [&'static Arg],
    /// What the result holds, for `help`.
    pub output: &'static str,
    pub example: &'static str,
}
impl Command {
    pub fn usage(&self) -> String {
        let mut line = format!("tursobench-cli {}", self.name);
        for arg in self.args {
            line.push(' ');
            line.push_str(&arg.usage());
        }
        line
    }
    pub fn arg(&self, name: &str) -> Option<&'static Arg> {
        self.args.iter().copied().find(|a| a.name == name)
    }
}

macro_rules! positional {
    ($name:literal, $placeholder:literal, $kind:expr, $help:literal) => {
        Arg {
            name: $name,
            positional: true,
            kind: $kind,
            required: true,
            repeat: false,
            default: None,
            placeholder: $placeholder,
            help: $help,
        }
    };
}
macro_rules! option {
    ($name:literal, $placeholder:literal, $kind:expr, $default:expr, $help:literal) => {
        Arg {
            name: $name,
            positional: false,
            kind: $kind,
            required: false,
            repeat: false,
            default: $default,
            placeholder: $placeholder,
            help: $help,
        }
    };
}
macro_rules! flag {
    ($name:literal, $help:literal) => {
        Arg {
            name: $name,
            positional: false,
            kind: Kind::Flag,
            required: false,
            repeat: false,
            default: None,
            placeholder: "",
            help: $help,
        }
    };
}

pub const FORMATS: &[&str] = &["table", "json", "jsonl", "csv", "tsv", "typed", "sql"];

// Options every command accepts.
pub static FORMAT: Arg = option!(
    "format",
    "format",
    Kind::Choice(FORMATS),
    None,
    "Output format. Default: table on a terminal, json otherwise. csv, tsv, typed (lossless typed JSONL) and sql (INSERT statements) need a row result"
);
pub static TIMEOUT: Arg = option!(
    "timeout",
    "seconds",
    Kind::Integer,
    Some("60"),
    "How long to wait for the database to answer each request; a statement still running is stopped, and a write undone"
);
pub static BUSY_TIMEOUT: Arg = option!(
    "busy-timeout",
    "ms",
    Kind::Integer,
    Some("250"),
    "How long a locked database is retried (0-5000 ms)"
);
pub static STATEMENT_TIMEOUT: Arg = option!(
    "statement-timeout",
    "ms",
    Kind::Integer,
    Some("30000"),
    "Stop a statement after this long (0 disables; at most 3600000). A write is limited only when this is given. In a running app it can only shorten --timeout"
);
pub static STANDALONE: Arg = flag!(
    "standalone",
    "Never hand the command to a running TursoBench; open the file directly (busy while the app has it open)"
);
pub static HELP: Arg = flag!("help", "Show this command's help");
pub static GLOBALS: &[&Arg] = &[
    &FORMAT,
    &TIMEOUT,
    &BUSY_TIMEOUT,
    &STATEMENT_TIMEOUT,
    &STANDALONE,
    &HELP,
];

static DATABASE: Arg = positional!(
    "database",
    "database",
    Kind::Path,
    "Path to the Turso database file"
);
static NAME: Arg = positional!(
    "name",
    "table",
    Kind::Text,
    "Table or view name, exactly as stored"
);
static SQL: Arg = positional!(
    "sql",
    "sql",
    Kind::Sql,
    "One SQL statement; `-` reads standard input, `@file` reads a file"
);
static PARAMS: Arg = option!(
    "params",
    "json",
    Kind::Json,
    None,
    "Parameter values: a JSON array for ?/?NNN, or an object keyed by name with its prefix (\":id\"). Blobs as {\"type\":\"Blob\",\"value\":[bytes]}"
);
static PARAM: Arg = Arg {
    name: "param",
    positional: false,
    kind: Kind::Text,
    required: false,
    repeat: true,
    default: None,
    placeholder: "value",
    help: "One positional parameter, in order; JSON if it parses as JSON, otherwise text. Repeatable; not with --params",
};
pub static ROWS: Arg = option!(
    "rows",
    "n",
    Kind::Integer,
    Some("1000"),
    "Most rows kept (1-10000); the result says when it was cut"
);
pub static BYTES: Arg = option!(
    "bytes",
    "n",
    Kind::Integer,
    Some("8388608"),
    "Most value bytes kept across the result (at most 8 MiB)"
);
pub static CELL_BYTES: Arg = option!(
    "cell-bytes",
    "n",
    Kind::Integer,
    Some("65536"),
    "A longer value is kept as a size and its first 64 bytes; read it whole with `value`"
);
static KIND: Arg = option!(
    "kind",
    "kind",
    Kind::Choice(&["table", "view", "index", "trigger", "all"]),
    Some("all"),
    "Only objects of this kind"
);
static TOPIC: Arg = Arg {
    name: "topic",
    positional: true,
    kind: Kind::Text,
    required: false,
    repeat: false,
    default: None,
    placeholder: "command",
    help: "A command to describe",
};
static JSON: Arg = flag!(
    "json",
    "Describe every command, argument and exit code as JSON"
);
static MARKDOWN: Arg = flag!("markdown", "The command reference as Markdown");
static SHELL: Arg = positional!(
    "shell",
    "shell",
    Kind::Choice(&["bash", "zsh", "fish"]),
    "Shell to complete for"
);

macro_rules! repeated {
    ($name:literal, $placeholder:literal, $required:expr, $help:literal) => {
        Arg {
            name: $name,
            positional: false,
            kind: Kind::Text,
            required: $required,
            repeat: true,
            default: None,
            placeholder: $placeholder,
            help: $help,
        }
    };
}
static TABLE: Arg = positional!(
    "table",
    "table",
    Kind::Text,
    "Table or view name, exactly as stored"
);
static WHERE: Arg = repeated!(
    "where",
    "filter",
    false,
    "Keep rows where `column=value`; also !=, <, >, <=, >=, ~ (contains), `column:null` and `column:notnull`. The value is JSON if it parses, otherwise text. Repeatable; all must hold"
);
static IN: Arg = repeated!(
    "in",
    "column=[values]",
    false,
    "Keep rows whose column is one of a JSON array of values. Repeatable"
);
static SORT: Arg = repeated!(
    "sort",
    "column",
    false,
    "Order by a column; `-column` for descending. Repeatable, most significant first; the primary key breaks ties"
);
static PAGE_ROWS: Arg = option!(
    "rows",
    "n",
    Kind::Integer,
    Some("100"),
    "Rows per page (1-1000)"
);
static OFFSET: Arg = option!(
    "offset",
    "n",
    Kind::Integer,
    Some("0"),
    "Skip this many rows first"
);
static AFTER: Arg = option!(
    "after",
    "page",
    Kind::Text,
    None,
    "Continue from the `next_page` token a previous page printed, with the same filters and order"
);
static COLUMNS: Arg = option!(
    "columns",
    "a,b",
    Kind::Text,
    None,
    "Print only these columns, in this order"
);
static KEY: Arg = repeated!(
    "key",
    "column=value",
    true,
    "Identify the row by a column and its value (all primary-key columns, or any unique set). Repeatable"
);
static REF_ROWS: Arg = option!(
    "rows",
    "n",
    Kind::Integer,
    Some("20"),
    "Referring rows shown per relationship (0-100)"
);
static COLUMN: Arg = option!("column", "column", Kind::Text, None, "Only this column");
static SAMPLE: Arg = option!(
    "sample",
    "n",
    Kind::Integer,
    None,
    "Profile only the first n rows (1-100000), not the whole table"
);
static OTHER: Arg = positional!(
    "other",
    "other",
    Kind::Path,
    "The database to compare with; differences say what would change this one to match it"
);
static BYTECODE: Arg = flag!(
    "bytecode",
    "The engine's bytecode instead of the query plan"
);
static VALUE_COLUMN: Arg = Arg {
    name: "column",
    positional: false,
    kind: Kind::Text,
    required: true,
    repeat: false,
    default: None,
    placeholder: "column",
    help: "The column holding the value",
};
static AS: Arg = option!(
    "as",
    "view",
    Kind::Choice(&["summary", "hex", "text", "base64", "decode"]),
    Some("summary"),
    "summary: size and kind; hex, text or base64: the bytes from --offset; decode: UUID, vector, image size, JSON, JSONB, BSON, CBOR, plist or geometry"
);
static VALUE_OFFSET: Arg = option!(
    "offset",
    "n",
    Kind::Integer,
    Some("0"),
    "First byte to show or search from"
);
static LENGTH: Arg = option!(
    "length",
    "n",
    Kind::Integer,
    Some("65536"),
    "Most bytes to show (at most 1048576)"
);
static SAVE: Arg = option!(
    "save",
    "path",
    Kind::Path,
    None,
    "Write the exact bytes to a new file (never overwrites)"
);
static FIND_HEX: Arg = option!(
    "find",
    "hex",
    Kind::Text,
    None,
    "Find these bytes (hex) and print where"
);
static FIND_TEXT: Arg = option!(
    "find-text",
    "text",
    Kind::Text,
    None,
    "Find this UTF-8 text and print where"
);
static DESTINATION: Arg = positional!(
    "destination",
    "file",
    Kind::Path,
    "A new .jsonl file (never overwrites)"
);
static FROM_TABLE: Arg = option!(
    "table",
    "table",
    Kind::Text,
    None,
    "Export every row of this table, in --sort order, kept by --where/--in"
);
static FROM_SQL: Arg = option!(
    "sql",
    "sql",
    Kind::Sql,
    None,
    "Export every row of this read (SELECT, or EXPLAIN of one); `-` or `@file` read it"
);
static SOURCE: Arg = positional!("file", "file", Kind::Path, "The file to read");
static IMPORT_FORMAT: Arg = option!(
    "format-in",
    "format",
    Kind::Choice(&["jsonl", "json", "csv", "tsv"]),
    None,
    "The file's format; by default from its extension"
);
static NULL_MARKER: Arg = option!(
    "null",
    "text",
    Kind::Text,
    Some("\\N"),
    "Unquoted text that means NULL in CSV and TSV"
);
static FOLDERS: Arg = Arg {
    name: "folder",
    positional: true,
    kind: Kind::Path,
    required: false,
    repeat: false,
    default: None,
    placeholder: "folder",
    help: "Where to look (default: the current folder)",
};
static DEPTH: Arg = option!(
    "depth",
    "n",
    Kind::Integer,
    Some("4"),
    "How many folders deep to look (0-12)"
);
static SQL_ONLY: Arg = positional!(
    "sql",
    "sql",
    Kind::Sql,
    "SQL text; `-` reads standard input, `@file` reads a file"
);

static WRITE: Arg = flag!(
    "write",
    "Allow changes: the SQL runs once a person approves it, as one transaction that commits or rolls back whole"
);
static APPROVAL: Arg = option!(
    "approval",
    "id",
    Kind::Integer,
    None,
    "Continue an approval request made earlier for this same command, instead of asking again"
);
static WAIT: Arg = option!(
    "wait",
    "seconds",
    Kind::Integer,
    Some("300"),
    "How long to wait for a decision before exiting 7 (pending); the request stays open"
);
static NO_WAIT: Arg = flag!(
    "no-wait",
    "Ask for approval and exit 7 (pending) at once with the request's id"
);
static EXPIRES: Arg = option!(
    "expires",
    "seconds",
    Kind::Integer,
    Some("900"),
    "How long a new request may wait for a decision and, once approved, for its one run"
);
static EDIT_KEY: Arg = repeated!(
    "key",
    "column=value",
    false,
    "The row to update or delete, by a column and its value. Repeatable"
);
static SET: Arg = repeated!(
    "set",
    "column=value",
    false,
    "A column's new value (JSON if it parses, otherwise text; {\"type\":\"Null\"} for NULL). Repeatable"
);
static INSERT: Arg = flag!(
    "insert",
    "Insert a row with the --set values; other columns take their defaults"
);
static DELETE: Arg = flag!("delete", "Delete the --key row");
static BATCH: Arg = option!(
    "batch",
    "json",
    Kind::Sql,
    None,
    "Several changes as a JSON array of {\"op\":\"update\",\"key\":{…},\"set\":{…}}, {\"op\":\"insert\",\"set\":{…}} or {\"op\":\"delete\",\"key\":{…}}; `@file` or `-` read it. At most 1,000"
);
static INTO: Arg = Arg {
    name: "table",
    positional: false,
    kind: Kind::Text,
    required: true,
    repeat: false,
    default: None,
    placeholder: "table",
    help: "The table the rows go into; it must exist",
};
static MAP: Arg = repeated!(
    "map",
    "source=column",
    false,
    "Put a file column into a table column; `source=` skips it. Unmapped columns go to the column of the same name, if any. Repeatable"
);
static TYPES: Arg = option!(
    "types",
    "kinds",
    Kind::Text,
    None,
    "For CSV and TSV: each file column's type, comma-separated: text, integer, real or blob (hex). Default text"
);
static BATCHES: Arg = flag!(
    "batches",
    "Commit every 1,000 rows or 8 MiB instead of all or nothing; a later failure keeps the earlier batches"
);
static MIGRATION: Arg = positional!(
    "sql",
    "sql",
    Kind::Sql,
    "Additive DDL (CREATE … / ALTER TABLE … ADD COLUMN), as `schema diff` drafts it; `-` or `@file` read it"
);
static BACKUP_TO: Arg = positional!(
    "destination",
    "file",
    Kind::Path,
    "A new file for the verified copy (never overwrites)"
);
static APPROVAL_ID: Arg = positional!("id", "id", Kind::Integer, "The request's number");
static CLEAR: Arg = flag!("clear", "Remove the PIN");
static SENSITIVITY: Arg = Arg {
    name: "setting",
    positional: true,
    kind: Kind::Choice(&["on", "off"]),
    required: false,
    repeat: false,
    default: None,
    placeholder: "on|off",
    help: "on: keep no SQL, parameters or arguments (removes those already kept, after asking); off: keep them. Without it, says which applies",
};

pub static COMMANDS: &[Command] = &[
    Command {
        name: "help",
        group: Group::Help,
        summary: "Describe the commands, their arguments, outputs and exit codes",
        database: false,
        writes: Writes::Never,
        args: &[&TOPIC, &JSON, &MARKDOWN],
        output: "Text, or with --json one object describing every command",
        example: "tursobench-cli help --json",
    },
    Command {
        name: "completions",
        group: Group::Help,
        summary: "Print a shell completion script",
        database: false,
        writes: Writes::Never,
        args: &[&SHELL],
        output: "A script for the shell to source",
        example: "tursobench-cli completions bash > ~/.local/share/bash-completion/completions/tursobench-cli",
    },
    Command {
        name: "check",
        group: Group::Locate,
        summary: "Check whether a file can be opened, without opening it or creating anything",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE],
        output: "openable, and the reason when it is not (busy files exit 3)",
        example: "tursobench-cli check app.db",
    },
    Command {
        name: "info",
        group: Group::Locate,
        summary: "File size, journal mode, pages, object counts, access and sensitivity",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE],
        output: "One object of facts about the database",
        example: "tursobench-cli info app.db",
    },
    Command {
        name: "tables",
        group: Group::Schema,
        summary: "List tables, views, indexes and triggers",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &KIND],
        output: "Rows of type, name, table and DDL (DDL over 16 KiB is left out; use `ddl`)",
        example: "tursobench-cli tables app.db --kind table",
    },
    Command {
        name: "describe",
        group: Group::Schema,
        summary: "Columns, primary key, indexes, foreign keys and DDL of one table or view",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &NAME],
        output: "One object; as rows, one per column",
        example: "tursobench-cli describe app.db items",
    },
    Command {
        name: "query",
        group: Group::Sql,
        summary: "Run one statement: a read, or with --write a change that a person approves first",
        database: true,
        writes: Writes::WithFlag,
        args: &[
            &DATABASE,
            &SQL,
            &PARAMS,
            &PARAM,
            &ROWS,
            &BYTES,
            &CELL_BYTES,
            &WRITE,
            &APPROVAL,
            &WAIT,
            &NO_WAIT,
            &EXPIRES,
        ],
        output: "Columns and rows, how many rows were seen and changed, and whether the result was cut. Without --write only SELECT, EXPLAIN of one and PRAGMAs that only read run",
        example: "tursobench-cli query app.db 'SELECT id, title FROM items WHERE status = ?' --param open",
    },
    Command {
        name: "find",
        group: Group::Locate,
        summary: "Find Turso and SQLite database files under a folder, by their header",
        database: false,
        writes: Writes::Never,
        args: &[&FOLDERS, &DEPTH],
        output: "Rows of path, size and whether each could be opened now",
        example: "tursobench-cli find ~/projects --depth 3",
    },
    Command {
        name: "doctor",
        group: Group::Locate,
        summary: "Integrity and foreign-key checks, with journal mode and free pages",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE],
        output: "healthy, and each problem found (a full scan; it may be slow)",
        example: "tursobench-cli doctor app.db",
    },
    Command {
        name: "ddl",
        group: Group::Schema,
        summary: "The CREATE statement of one table, view, index or trigger, however long",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &NAME],
        output: "The statement as stored",
        example: "tursobench-cli ddl app.db items",
    },
    Command {
        name: "relationships",
        group: Group::Schema,
        summary: "Every table with its primary key and the foreign keys it declares",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE],
        output: "Tables and their foreign keys; as rows, one per foreign key",
        example: "tursobench-cli relationships app.db --format table",
    },
    Command {
        name: "schema diff",
        group: Group::Schema,
        summary: "Compare two schemas object by object, with additive migration drafts",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &OTHER],
        output: "Each added, removed or changed object, its details and a migration draft when one is safe",
        example: "tursobench-cli schema diff app.db app-next.db",
    },
    Command {
        name: "rows",
        group: Group::Rows,
        summary: "Page through a table's rows with filters and sorting",
        database: true,
        writes: Writes::Never,
        args: &[
            &DATABASE,
            &TABLE,
            &WHERE,
            &IN,
            &SORT,
            &PAGE_ROWS,
            &OFFSET,
            &AFTER,
            &COLUMNS,
            &CELL_BYTES,
        ],
        output: "One page of rows, and next_page to pass to --after for the next",
        example: "tursobench-cli rows app.db items --where status=open --sort -priority --rows 50",
    },
    Command {
        name: "row",
        group: Group::Rows,
        summary: "One row by its key, every column",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &TABLE, &KEY, &CELL_BYTES],
        output: "The row as an object of column values",
        example: "tursobench-cli row app.db items --key id=42",
    },
    Command {
        name: "refs",
        group: Group::Rows,
        summary: "What one row refers to, and every row that refers to it",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &TABLE, &KEY, &REF_ROWS],
        output: "Parents this row's foreign keys name, then each referring table with a count and rows",
        example: "tursobench-cli refs app.db projects --key id=1",
    },
    Command {
        name: "count",
        group: Group::Rows,
        summary: "Count a table's rows, optionally filtered (a full scan)",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &TABLE, &WHERE, &IN],
        output: "The count",
        example: "tursobench-cli count app.db items --where status=open",
    },
    Command {
        name: "profile",
        group: Group::Rows,
        summary: "Per-column nulls, distinct values, ranges, lengths and averages",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &TABLE, &COLUMN, &SAMPLE],
        output: "One row per metric, one column per profiled column (up to 24; name one for wider tables)",
        example: "tursobench-cli profile app.db items --sample 10000",
    },
    Command {
        name: "explain",
        group: Group::Sql,
        summary: "The query plan (or bytecode) of a statement, without running it",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &SQL, &PARAMS, &PARAM, &BYTECODE],
        output: "The plan's rows",
        example: "tursobench-cli explain app.db 'SELECT * FROM items WHERE project_id = 3'",
    },
    Command {
        name: "script",
        group: Group::Sql,
        summary: "Run several statements in order: reads, or with --write changes in one approved transaction",
        database: true,
        writes: Writes::WithFlag,
        args: &[
            &DATABASE,
            &SQL,
            &PARAMS,
            &ROWS,
            &BYTES,
            &CELL_BYTES,
            &WRITE,
            &APPROVAL,
            &WAIT,
            &NO_WAIT,
            &EXPIRES,
        ],
        output: "One result per statement; the first failure stops the rest (and with --write rolls all back)",
        example: "tursobench-cli script app.db @report.sql --params '{\":since\": \"2026-01-01\"}'",
    },
    Command {
        name: "sql check",
        group: Group::Sql,
        summary: "Parse SQL with Turso's parser and say what each statement would do",
        database: false,
        writes: Writes::Never,
        args: &[&SQL_ONLY],
        output: "Each statement, whether `query` accepts it, and its parameters",
        example: "tursobench-cli sql check 'SELECT * FROM t WHERE id = :id'",
    },
    Command {
        name: "sql split",
        group: Group::Sql,
        summary: "Split a script into statements the way the engine reads it",
        database: false,
        writes: Writes::Never,
        args: &[&SQL_ONLY],
        output: "The statements, in order",
        example: "tursobench-cli sql split @migration.sql",
    },
    Command {
        name: "sql params",
        group: Group::Sql,
        summary: "The parameters a statement takes, and a --params template",
        database: false,
        writes: Writes::Never,
        args: &[&SQL_ONLY],
        output: "Parameter names in order and a JSON template",
        example: "tursobench-cli sql params 'SELECT * FROM t WHERE a = :a AND b = ?2'",
    },
    Command {
        name: "value",
        group: Group::Values,
        summary: "Read, decode, search or save one value whole, however large",
        database: true,
        writes: Writes::Never,
        args: &[
            &DATABASE,
            &TABLE,
            &KEY,
            &VALUE_COLUMN,
            &AS,
            &VALUE_OFFSET,
            &LENGTH,
            &SAVE,
            &FIND_HEX,
            &FIND_TEXT,
        ],
        output: "The value's size and kind, the bytes or decoding asked for, a match offset, or the saved file",
        example: "tursobench-cli value app.db pets --key id=1 --column photo --save photo.png",
    },
    Command {
        name: "export",
        group: Group::Transfer,
        summary: "Stream every row of a table or a read to a new typed JSONL file",
        database: true,
        writes: Writes::Never,
        args: &[
            &DATABASE,
            &DESTINATION,
            &FROM_TABLE,
            &FROM_SQL,
            &WHERE,
            &IN,
            &SORT,
            &PARAMS,
            &PARAM,
        ],
        output: "Rows written; the file ends with an exact row count",
        example: "tursobench-cli export app.db items.jsonl --table items --where status=open",
    },
    Command {
        name: "import preview",
        group: Group::Transfer,
        summary: "Read the first rows of a JSONL, JSON, CSV or TSV file as an import would",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &SOURCE, &IMPORT_FORMAT, &NULL_MARKER],
        output: "The file's columns and up to ten rows",
        example: "tursobench-cli import preview app.db new-items.csv",
    },
    Command {
        name: "edit",
        group: Group::Write,
        summary: "Update, insert or delete rows by key, with original-value conflict checks",
        database: true,
        writes: Writes::Always,
        args: &[
            &DATABASE, &TABLE, &EDIT_KEY, &SET, &INSERT, &DELETE, &BATCH, &APPROVAL, &WAIT,
            &NO_WAIT, &EXPIRES,
        ],
        output: "How many changes committed; a row changed since it was read rejects the whole batch",
        example: "tursobench-cli edit app.db items --key id=42 --set status=done",
    },
    Command {
        name: "import",
        group: Group::Write,
        summary: "Insert the rows of a JSONL, JSON, CSV or TSV file into a table",
        database: true,
        writes: Writes::Always,
        args: &[
            &DATABASE,
            &SOURCE,
            &INTO,
            &IMPORT_FORMAT,
            &MAP,
            &TYPES,
            &NULL_MARKER,
            &BATCHES,
            &APPROVAL,
            &WAIT,
            &NO_WAIT,
            &EXPIRES,
        ],
        output: "Rows read and inserted, and the batches committed before any failure",
        example: "tursobench-cli import app.db new-items.csv --table items --types integer,text",
    },
    Command {
        name: "migrate",
        group: Group::Write,
        summary: "Run additive DDL only while the schema is still the one it was written for",
        database: true,
        writes: Writes::Always,
        args: &[&DATABASE, &MIGRATION, &APPROVAL, &WAIT, &NO_WAIT, &EXPIRES],
        output: "Each statement's outcome; a schema that changed meanwhile runs nothing",
        example: "tursobench-cli migrate app.db @add-columns.sql",
    },
    Command {
        name: "checkpoint",
        group: Group::Write,
        summary: "Move the write-ahead log into the database file",
        database: true,
        writes: Writes::Always,
        args: &[&DATABASE, &APPROVAL, &WAIT, &NO_WAIT, &EXPIRES],
        output: "Whether the checkpoint completed",
        example: "tursobench-cli checkpoint app.db",
    },
    Command {
        name: "backup",
        group: Group::Write,
        summary: "A verified copy of a closed database in a new file",
        database: true,
        writes: Writes::Always,
        args: &[&DATABASE, &BACKUP_TO, &APPROVAL, &WAIT, &NO_WAIT, &EXPIRES],
        output: "Where the verified copy was published. Not while TursoBench has the database open",
        example: "tursobench-cli backup app.db app-backup.db",
    },
    Command {
        name: "approvals",
        group: Group::Approvals,
        summary: "List the writes waiting for approval, on every database",
        database: false,
        writes: Writes::Never,
        args: &[],
        output: "Each request: number, database, command, who asked and when it expires",
        example: "tursobench-cli approvals",
    },
    Command {
        name: "approvals show",
        group: Group::Approvals,
        summary: "Everything a request asks to run",
        database: false,
        writes: Writes::Never,
        args: &[&APPROVAL_ID],
        output: "The request: its command, SQL, parameters and arguments, and its state",
        example: "tursobench-cli approvals show 12",
    },
    Command {
        name: "approvals approve",
        group: Group::Approvals,
        summary: "Approve a write, typed at a terminal by a person (never from the session that asked)",
        database: false,
        writes: Writes::Never,
        args: &[&APPROVAL_ID],
        output: "The decision. Needs a terminal; asks for the PIN when one is set",
        example: "tursobench-cli approvals approve 12",
    },
    Command {
        name: "approvals reject",
        group: Group::Approvals,
        summary: "Reject a write; its asker may also withdraw its own request this way",
        database: false,
        writes: Writes::Never,
        args: &[&APPROVAL_ID],
        output: "The decision",
        example: "tursobench-cli approvals reject 12",
    },
    Command {
        name: "approvals pin",
        group: Group::Approvals,
        summary: "Set (or --clear) a PIN that terminal approvals must type",
        database: false,
        writes: Writes::Never,
        args: &[&CLEAR],
        output: "Whether a PIN is set. Needs a terminal",
        example: "tursobench-cli approvals pin",
    },
    Command {
        name: "sensitive",
        group: Group::Approvals,
        summary: "Whether this database's records keep SQL and parameters; change it at a terminal",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &SENSITIVITY],
        output: "Whether the database is sensitive, and what was removed",
        example: "tursobench-cli sensitive app.db off",
    },
];

pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

/// Exit codes and what each means, in order.
pub static EXITS: &[(u8, &str, &str)] = &[
    (0, "ok", "The command did what it was asked"),
    (
        1,
        "failed",
        "The command or its SQL failed; nothing more is known to have changed",
    ),
    (2, "usage", "The command line was not understood"),
    (
        3,
        "busy",
        "The database is locked by another program; retrying later may work",
    ),
    (
        4,
        "refused",
        "Not allowed as asked: a write without approval, or a read that would write",
    ),
    (5, "rejected", "A person rejected the write"),
    (6, "expired", "No one answered the approval request in time"),
    (
        7,
        "pending",
        "The approval request is waiting; run the same command with --approval <id> later",
    ),
    (
        8,
        "unknown",
        "A write's outcome is unknown; inspect the database before retrying",
    ),
];
