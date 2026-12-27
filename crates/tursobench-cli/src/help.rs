//! Help, the JSON command description and shell completions, all generated
//! from [`crate::spec`].
use crate::spec::{self, Arg, Command, Group, Kind};
use serde_json::{Value as Json, json};

fn arg_json(arg: &Arg) -> Json {
    json!({
        "name": arg.name,
        "positional": arg.positional,
        "kind": arg.kind.name(),
        "choices": match arg.kind { Kind::Choice(c) => json!(c), _ => Json::Null },
        "required": arg.required,
        "repeatable": arg.repeat,
        "default": arg.default,
        "help": arg.help,
    })
}
fn command_json(command: &Command) -> Json {
    json!({
        "name": command.name,
        "group": command.group.name(),
        "summary": command.summary,
        "usage": command.usage(),
        "takes_database": command.database,
        "writes": command.writes.name(),
        "arguments": command.args.iter().map(|a| arg_json(a)).collect::<Vec<_>>(),
        "output": command.output,
        "example": command.example,
    })
}

/// Everything an agent needs to drive the CLI, in one document.
pub fn json() -> Json {
    json!({
        "program": "tursobench-cli",
        "version": env!("CARGO_PKG_VERSION"),
        "output": {
            "default": "table on a terminal, json otherwise",
            "envelope": "json prints {command, database, ok, exit, status, error: {kind, message} | null, result, notes}",
            "cells": "json cells are null, numbers, strings, or objects describing blobs ({blob_bytes, kind, hex | head_hex}) and values too long to keep ({deferred_bytes, storage, kind, head_hex}); --format typed is lossless",
        },
        "recording": "Every command that names a database is recorded before it runs, and TursoBench shows the record in that database's chat history. A sensitive database (the default) keeps no SQL, parameters or arguments.",
        "global_options": spec::GLOBALS.iter().map(|a| arg_json(a)).collect::<Vec<_>>(),
        "commands": spec::COMMANDS.iter().map(command_json).collect::<Vec<_>>(),
        "operations": crate::coverage::every().into_iter().map(|(name, coverage)| match coverage {
            crate::coverage::Coverage::Commands(commands) => json!({"operation": name, "commands": commands}),
            crate::coverage::Coverage::Withheld(reason) => json!({"operation": name, "withheld": reason}),
        }).collect::<Vec<_>>(),
        "exit_codes": spec::EXITS.iter().map(|(code, name, meaning)| json!({"code": code, "name": name, "meaning": meaning})).collect::<Vec<_>>(),
    })
}

pub fn overview() -> String {
    let mut text = String::from(
        "tursobench-cli: inspect and query Turso databases; writes wait for a person's approval.\n\
         Every command that names a database is recorded and shown in TursoBench.\n\n",
    );
    for group in Group::ALL {
        let commands: Vec<_> = spec::COMMANDS.iter().filter(|c| c.group == group).collect();
        if commands.is_empty() {
            continue;
        }
        text.push_str(group.name());
        text.push('\n');
        for c in commands {
            text.push_str(&format!("  {:<18} {}\n", c.name, c.summary));
        }
        text.push('\n');
    }
    text.push_str("Global options\n");
    for arg in spec::GLOBALS {
        text.push_str(&format!(
            "  {:<28} {}\n",
            arg.usage().trim_matches(['[', ']']),
            arg.help
        ));
    }
    text.push_str("\nRun `tursobench-cli help <command>` for one command, or `help --json` for all of them.\n");
    text
}

pub fn command(c: &Command) -> String {
    let mut text = format!("{}\n\nUsage: {}\n", c.summary, c.usage());
    if !c.args.is_empty() {
        text.push_str("\nArguments\n");
        for arg in c.args {
            let default = arg
                .default
                .map(|d| format!(" (default {d})"))
                .unwrap_or_default();
            text.push_str(&format!(
                "  {:<28} {}{default}\n",
                arg.usage().trim_matches(['[', ']']),
                arg.help
            ));
        }
    }
    text.push_str(&format!(
        "\nWrites: {}\nOutput: {}\nExample: {}\n",
        c.writes.name(),
        c.output,
        c.example
    ));
    text
}

/// The command reference in `contracts/cli.md`; a test keeps them equal.
pub fn markdown() -> String {
    let mut text = String::from("| Command | Writes | Summary |\n| --- | --- | --- |\n");
    for c in spec::COMMANDS {
        text.push_str(&format!(
            "| `{}` | {} | {} |\n",
            c.name,
            c.writes.name(),
            c.summary
        ));
    }
    for c in spec::COMMANDS {
        text.push_str(&format!(
            "\n### `{}`\n\n{}\n\n```sh\n{}\n```\n\n",
            c.name,
            c.summary,
            c.usage()
        ));
        if !c.args.is_empty() {
            text.push_str("| Argument | Kind | Default | Meaning |\n| --- | --- | --- | --- |\n");
            for a in c.args {
                let kind = match a.kind {
                    Kind::Choice(choices) => choices.join(" \\| "),
                    other => other.name().into(),
                };
                text.push_str(&format!(
                    "| `{}` | {} | {} | {} |\n",
                    a.usage().trim_matches(['[', ']']).replace('|', "\\|"),
                    kind,
                    a.default.unwrap_or(""),
                    a.help.replace('|', "\\|")
                ));
            }
            text.push('\n');
        }
        text.push_str(&format!(
            "Output: {}\n\nExample: `{}`\n",
            c.output, c.example
        ));
    }
    text.push_str("\n### Global options\n\n| Option | Default | Meaning |\n| --- | --- | --- |\n");
    for a in spec::GLOBALS {
        text.push_str(&format!(
            "| `{}` | {} | {} |\n",
            a.usage().trim_matches(['[', ']']),
            a.default.unwrap_or(""),
            a.help.replace('|', "\\|")
        ));
    }
    text.push_str("\n### Exit codes\n\n| Code | Name | Meaning |\n| --- | --- | --- |\n");
    for (code, name, meaning) in spec::EXITS {
        text.push_str(&format!("| {code} | `{name}` | {meaning} |\n"));
    }
    text
}

pub fn completions(shell: &str) -> String {
    let names: Vec<&str> = spec::COMMANDS
        .iter()
        .map(|c| c.name.split(' ').next().unwrap_or(c.name))
        .collect();
    let mut unique = names.clone();
    unique.dedup();
    let options = |c: &Command| {
        c.args
            .iter()
            .chain(spec::GLOBALS)
            .filter(|a| !a.positional)
            .map(|a| format!("--{}", a.name))
            .collect::<Vec<_>>()
            .join(" ")
    };
    match shell {
        "bash" => {
            let mut cases = String::new();
            for c in spec::COMMANDS {
                cases.push_str(&format!("    \"{}\") opts=\"{}\" ;;\n", c.name, options(c)));
            }
            format!(
                "_tursobench_cli() {{\n  local cur=\"${{COMP_WORDS[COMP_CWORD]}}\" opts\n  if [ \"$COMP_CWORD\" -eq 1 ]; then\n    COMPREPLY=($(compgen -W \"{}\" -- \"$cur\")); return\n  fi\n  case \"${{COMP_WORDS[1]}} ${{COMP_WORDS[2]}}\" in\n{}    *) case \"${{COMP_WORDS[1]}}\" in\n{}      esac ;;\n  esac\n  if [[ \"$cur\" == -* ]]; then COMPREPLY=($(compgen -W \"$opts\" -- \"$cur\")); else COMPREPLY=($(compgen -f -- \"$cur\")); fi\n}}\ncomplete -F _tursobench_cli tursobench-cli\n",
                unique.join(" "),
                spec::COMMANDS
                    .iter()
                    .filter(|c| c.name.contains(' '))
                    .map(|c| format!("    \"{}\") opts=\"{}\" ;;\n", c.name, options(c)))
                    .collect::<String>(),
                spec::COMMANDS
                    .iter()
                    .filter(|c| !c.name.contains(' '))
                    .map(|c| format!("        \"{}\") opts=\"{}\" ;;\n", c.name, options(c)))
                    .collect::<String>(),
            )
        }
        "zsh" => {
            let mut text = String::from(
                "#compdef tursobench-cli\n_tursobench_cli() {\n  local -a commands\n  commands=(\n",
            );
            for c in spec::COMMANDS.iter().filter(|c| !c.name.contains(' ')) {
                text.push_str(&format!(
                    "    '{}:{}'\n",
                    c.name,
                    c.summary.replace('\'', "")
                ));
            }
            text.push_str("  )\n  if (( CURRENT == 2 )); then _describe command commands; else _files; fi\n}\n_tursobench_cli \"$@\"\n");
            text
        }
        _ => {
            let mut text = String::new();
            for c in spec::COMMANDS.iter().filter(|c| !c.name.contains(' ')) {
                text.push_str(&format!(
                    "complete -c tursobench-cli -n __fish_use_subcommand -a {} -d '{}'\n",
                    c.name,
                    c.summary.replace('\'', "")
                ));
                for a in c.args.iter().filter(|a| !a.positional) {
                    text.push_str(&format!(
                        "complete -c tursobench-cli -n '__fish_seen_subcommand_from {}' -l {} -d '{}'\n",
                        c.name,
                        a.name,
                        a.help.replace('\'', "").chars().take(60).collect::<String>()
                    ));
                }
            }
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{completions, overview, spec};
    #[test]
    fn the_overview_names_every_command_and_option() {
        let text = overview();
        for command in spec::COMMANDS {
            assert!(text.contains(command.summary), "{}", command.name);
        }
        for option in spec::GLOBALS {
            assert!(text.contains(option.help), "{}", option.name);
        }
    }
    #[test]
    fn completions_are_valid_and_name_every_command() {
        for shell in ["bash", "zsh", "fish"] {
            let script = completions(shell);
            for command in spec::COMMANDS {
                let word = command.name.split(' ').next().unwrap();
                let listed = shell != "zsh" || !command.name.contains(' ');
                assert!(!listed || script.contains(word), "{shell}: {word}");
            }
        }
        let checked = std::process::Command::new("bash")
            .args(["-n", "-c", &completions("bash")])
            .output();
        if let Ok(output) = checked {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
