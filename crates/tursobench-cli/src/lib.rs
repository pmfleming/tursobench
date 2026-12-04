//! `tursobench-cli`: inspect and query Turso databases from a terminal or an
//! agent. Every command that names a database is recorded in TursoBench's
//! activity store before it runs, so the app can show it in that database's
//! chat history. Writes wait for a person to approve them.
pub mod args;
pub mod caller;
pub mod cells;
pub mod control;
pub mod exec;
pub mod help;
pub mod report;
pub mod run;
pub mod spec;
pub mod target;
