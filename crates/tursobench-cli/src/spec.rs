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
    "How long to wait for the database to answer each request"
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
    "Stop a statement after this long (0 disables; at most 3600000)"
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
        summary: "Run one read: SELECT, EXPLAIN of a SELECT, or a PRAGMA that only reads",
        database: true,
        writes: Writes::Never,
        args: &[&DATABASE, &SQL, &PARAMS, &PARAM, &ROWS, &BYTES, &CELL_BYTES],
        output: "Columns and rows, how many rows were seen and whether the result was cut",
        example: "tursobench-cli query app.db 'SELECT id, title FROM items WHERE status = ?' --param open",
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
