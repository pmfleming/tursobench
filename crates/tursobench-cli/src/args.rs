//! Parses a command line against [`crate::spec`]. Values are kept as text;
//! each command reads the ones it needs. Paths are made absolute here, so an
//! invocation means the same thing wherever it is carried out.
use crate::spec::{self, Arg, Command, Kind};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, io::Read, path::Path};

/// SQL, or SQL read from standard input or a file, is limited to this.
const MAX_SQL: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage(pub String);
impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone)]
pub struct Invocation {
    pub command: &'static Command,
    pub values: BTreeMap<String, Vec<String>>,
    pub globals: BTreeMap<String, Vec<String>>,
}
impl Invocation {
    pub fn new(command: &'static Command) -> Self {
        Self {
            command,
            values: BTreeMap::new(),
            globals: BTreeMap::new(),
        }
    }
    fn lookup(&self, name: &str) -> (Option<&Vec<String>>, Option<&'static Arg>) {
        match self.command.arg(name) {
            Some(arg) => (self.values.get(name), Some(arg)),
            None => (
                self.globals.get(name),
                spec::GLOBALS.iter().copied().find(|a| a.name == name),
            ),
        }
    }
    /// The argument's value, or its default.
    pub fn get(&self, name: &str) -> Option<&str> {
        let (values, arg) = self.lookup(name);
        values
            .and_then(|v| v.first())
            .map(String::as_str)
            .or_else(|| arg.and_then(|a| a.default))
    }
    /// Every value given for a repeatable argument.
    pub fn all(&self, name: &str) -> &[String] {
        self.lookup(name).0.map_or(&[], Vec::as_slice)
    }
    pub fn given(&self, name: &str) -> bool {
        self.lookup(name).0.is_some()
    }
    pub fn flag(&self, name: &str) -> bool {
        self.given(name)
    }
    pub fn integer(&self, name: &str) -> Result<Option<i64>, Usage> {
        self.get(name)
            .map(|v| {
                v.parse()
                    .map_err(|_| Usage(format!("--{name} needs a whole number, not `{v}`")))
            })
            .transpose()
    }
    /// A bounded size argument.
    pub fn size(&self, name: &str, range: std::ops::RangeInclusive<i64>) -> Result<usize, Usage> {
        let value = self.integer(name)?.unwrap_or(*range.start());
        if !range.contains(&value) {
            return Err(Usage(format!(
                "--{name} must be {}-{}",
                range.start(),
                range.end()
            )));
        }
        Ok(value as usize)
    }
    pub fn database(&self) -> Option<&str> {
        self.command
            .database
            .then(|| self.get("database"))
            .flatten()
    }
    /// The arguments as recorded and as carried to the app.
    pub fn arguments(&self) -> Json {
        json!(
            self.values
                .iter()
                .filter(|(k, _)| k.as_str() != "database")
                .map(|(k, v)| (k.clone(), json!(v)))
                .collect::<serde_json::Map<_, _>>()
        )
    }
    pub fn to_json(&self) -> Json {
        json!({"command": self.command.name, "values": self.values, "globals": self.globals})
    }
    pub fn from_json(value: &Json) -> Result<Self, String> {
        let name = value["command"].as_str().ok_or("Missing command")?;
        let command = spec::find(name).ok_or_else(|| format!("Unknown command {name}"))?;
        let map = |key: &str| -> Result<BTreeMap<String, Vec<String>>, String> {
            serde_json::from_value(value[key].clone()).map_err(|e| e.to_string())
        };
        let invocation = Self {
            command,
            values: map("values")?,
            globals: map("globals")?,
        };
        for name in invocation.values.keys() {
            if command.arg(name).is_none() {
                return Err(format!("{} takes no `{name}`", command.name));
            }
        }
        Ok(invocation)
    }
}

/// The command a line names, its longest match first (`sql check` before `sql`).
fn command(args: &[String]) -> Option<(&'static Command, usize)> {
    (1..=args.len().min(2)).rev().find_map(|words| {
        let name = args[..words].join(" ");
        spec::find(&name).map(|c| (c, words))
    })
}

pub fn parse(args: &[String]) -> Result<Invocation, Usage> {
    let Some((command, used)) = command(args) else {
        return match args.first().map(String::as_str) {
            None | Some("--help" | "-h") => {
                Ok(Invocation::new(spec::find("help").expect("help exists")))
            }
            Some(a) => Err(Usage(format!(
                "Unknown command `{a}`; run `tursobench-cli help` for the list"
            ))),
        };
    };
    let mut invocation = Invocation::new(command);
    invocation.read(args[used..].iter())?;
    if !invocation.flag("help") {
        invocation.check()?;
    }
    Ok(invocation)
}

impl Invocation {
    /// Takes the words after the command's name; `--` makes the rest positional.
    fn read<'a>(&mut self, mut words: impl Iterator<Item = &'a String>) -> Result<(), Usage> {
        let mut positionals = self.command.args.iter().filter(|a| a.positional);
        let mut literal = false;
        while let Some(word) = words.next() {
            match word.as_str() {
                "--" if !literal => literal = true,
                "-h" | "--help" if !literal => {
                    self.globals.insert("help".into(), vec![]);
                }
                option if !literal && option.starts_with("--") => {
                    self.option(&option[2..], &mut words)?;
                }
                _ => {
                    let arg = positionals.next().ok_or_else(|| {
                        Usage(format!(
                            "Unexpected argument `{word}`; usage: {}",
                            self.command.usage()
                        ))
                    })?;
                    self.values.insert(arg.name.into(), vec![word.clone()]);
                }
            }
        }
        Ok(())
    }
    /// Takes `name` or `name=value`, with its value from `words` if it needs one.
    fn option<'a>(
        &mut self,
        option: &str,
        words: &mut impl Iterator<Item = &'a String>,
    ) -> Result<(), Usage> {
        let (name, inline) = match option.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (option, None),
        };
        let own = self
            .command
            .args
            .iter()
            .find(|a| a.name == name && !a.positional);
        let (arg, target) = match own {
            Some(arg) => (arg, &mut self.values),
            None => match spec::GLOBALS.iter().find(|a| a.name == name) {
                Some(arg) => (arg, &mut self.globals),
                None => {
                    return Err(Usage(format!(
                        "`{0}` takes no --{name}; see `tursobench-cli help {0}`",
                        self.command.name
                    )));
                }
            },
        };
        let value = match (arg.kind == Kind::Flag, inline) {
            (true, Some(_)) => return Err(Usage(format!("--{name} takes no value"))),
            (true, None) => None,
            (false, Some(value)) => Some(value),
            (false, None) => Some(
                words
                    .next()
                    .cloned()
                    .ok_or_else(|| Usage(format!("--{name} needs a value")))?,
            ),
        };
        let values = target.entry(name.to_owned()).or_default();
        if !values.is_empty() && !arg.repeat {
            return Err(Usage(format!("--{name} was given twice")));
        }
        values.extend(value);
        Ok(())
    }
    /// Checks every value against its argument, and that none is missing.
    fn check(&mut self) -> Result<(), Usage> {
        for (args, given) in [
            (self.command.args, &mut self.values),
            (spec::GLOBALS, &mut self.globals),
        ] {
            for arg in args {
                match given.get_mut(arg.name) {
                    Some(values) => {
                        for value in values {
                            *value = checked(arg, std::mem::take(value))?;
                        }
                    }
                    None if arg.required => {
                        return Err(Usage(format!(
                            "Missing {}; usage: {}",
                            arg.usage(),
                            self.command.usage()
                        )));
                    }
                    None => {}
                }
            }
        }
        if self.given("params") && self.given("param") {
            return Err(Usage("Use --params or --param, not both".into()));
        }
        Ok(())
    }
}

/// A value that suits its argument's kind, with paths made absolute and
/// SQL read from where `-` or `@file` says.
fn checked(arg: &Arg, value: String) -> Result<String, Usage> {
    match arg.kind {
        Kind::Choice(choices) if !choices.contains(&value.as_str()) => Err(Usage(format!(
            "--{} must be one of {}",
            arg.name,
            choices.join(", ")
        ))),
        Kind::Integer if value.parse::<i64>().is_err() => Err(Usage(format!(
            "{} needs a whole number, not `{value}`",
            arg.usage()
        ))),
        Kind::Json if serde_json::from_str::<Json>(&value).is_err() => {
            Err(Usage(format!("{} needs valid JSON", arg.usage())))
        }
        Kind::Path => absolute(&value),
        Kind::Sql if value == "-" => {
            let mut sql = String::new();
            std::io::stdin()
                .take(MAX_SQL as u64 + 1)
                .read_to_string(&mut sql)
                .map_err(|e| Usage(format!("Could not read SQL from standard input: {e}")))?;
            bounded_sql(sql)
        }
        Kind::Sql if value.starts_with('@') => {
            let path = &value[1..];
            let mut sql = String::new();
            std::fs::File::open(path)
                .and_then(|f| f.take(MAX_SQL as u64 + 1).read_to_string(&mut sql))
                .map_err(|e| Usage(format!("Could not read SQL from {path}: {e}")))?;
            bounded_sql(sql)
        }
        _ => Ok(value),
    }
}
fn bounded_sql(sql: String) -> Result<String, Usage> {
    if sql.len() > MAX_SQL {
        return Err(Usage("SQL is larger than 1 MiB".into()));
    }
    Ok(sql)
}
fn absolute(value: &str) -> Result<String, Usage> {
    let path = Path::new(value);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| Usage(format!("No current folder for {value}: {e}")))?
            .join(path)
    };
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Usage(format!("{value} is not UTF-8")))
}

#[cfg(test)]
mod tests {
    use super::parse;
    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_line_parses_against_the_table() {
        let i = parse(&words(
            "query /tmp/a.db SELECT_1 --rows 5 --format=json --param 1 --param x",
        ))
        .unwrap();
        assert_eq!(i.command.name, "query");
        assert_eq!(i.get("sql"), Some("SELECT_1"));
        assert_eq!(i.get("rows"), Some("5"));
        assert_eq!(i.get("format"), Some("json"));
        assert_eq!(i.all("param"), ["1", "x"]);
        assert_eq!(i.get("timeout"), Some("60"));
        assert_eq!(i.database(), Some("/tmp/a.db"));
        let back = super::Invocation::from_json(&i.to_json()).unwrap();
        assert_eq!(back.values, i.values);
    }

    #[test]
    fn mistakes_are_usage_errors() {
        for bad in [
            "frobnicate",
            "query /tmp/a.db",
            "query /tmp/a.db x --rows",
            "query /tmp/a.db x --rows many",
            "query /tmp/a.db x --nope 1",
            "query /tmp/a.db x y",
            "query /tmp/a.db x --format yaml",
            "query /tmp/a.db x --params [1] --param 2",
            "tables /tmp/a.db --kind table --kind view",
        ] {
            assert!(parse(&words(bad)).is_err(), "{bad}");
        }
        assert_eq!(parse(&[]).unwrap().command.name, "help");
        assert!(parse(&words("query --help")).unwrap().flag("help"));
    }

    #[test]
    fn relative_paths_become_absolute() {
        let i = parse(&words("info relative.db")).unwrap();
        assert!(std::path::Path::new(i.database().unwrap()).is_absolute());
    }
}
