//! Streaming interchange; destinations publish only after complete success.
use crate::{
    connection::{failure, from_engine, params, state},
    sql,
};
use serde_json::{Value as Json, json};
use std::{
    fs::File,
    io::{BufRead, BufWriter, Read, Write},
    path::Path,
};
use turso::Connection;
use tursobench_core::{Bindings, Failure, TransactionState, TransferOutcome, Value};

fn io(e: impl std::fmt::Display) -> Failure {
    Failure {
        kind: tursobench_core::ErrorKind::Io,
        message: e.to_string(),
    }
}
pub(crate) fn line(w: &mut impl Write, value: &Json) -> Result<(), Failure> {
    serde_json::to_writer(&mut *w, value).map_err(io)?;
    w.write_all(b"\n").map_err(io)
}
fn cell(w: &mut impl Write, value: Value) -> Result<(), Failure> {
    let data = match value {
        Value::Null => json!({"type":"null"}),
        Value::Integer(n) => json!({"type":"integer","value":n.to_string()}),
        Value::Real(n) => json!({"type":"real","value":n.to_string()}),
        Value::Text(s) => {
            w.write_all(b"{\"type\":\"text\",\"value\":").map_err(io)?;
            serde_json::to_writer(&mut *w, &s).map_err(io)?;
            return w.write_all(b"}").map_err(io);
        }
        Value::Blob(bytes) => {
            w.write_all(b"{\"type\":\"blob\",\"hex\":\"").map_err(io)?;
            let digits = b"0123456789abcdef";
            let mut out = [0u8; 8192];
            for chunk in bytes.chunks(4096) {
                for (i, b) in chunk.iter().enumerate() {
                    out[i * 2] = digits[(b >> 4) as usize];
                    out[i * 2 + 1] = digits[(b & 15) as usize];
                }
                w.write_all(&out[..chunk.len() * 2]).map_err(io)?;
            }
            return w.write_all(b"\"}").map_err(io);
        }
        Value::Deferred(_) => {
            return Err(Failure::input(
                "Source exports require original engine values",
            ));
        }
    };
    serde_json::to_writer(w, &data).map_err(io)
}
/// A temporary file beside `path`, published later without clobbering.
pub(crate) fn sibling_temp(path: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    tempfile::NamedTempFile::new_in(parent)
}
pub(crate) async fn export(
    c: &Connection,
    path: &Path,
    text: &str,
    parameters: Bindings,
    scope: &str,
    cancel: impl Fn() -> bool,
) -> Result<TransferOutcome, Failure> {
    sql::validate_single(text)?;
    sql::validate_parameters(text, &parameters)?;
    if path.extension().is_none_or(|e| e != "jsonl") {
        return Err(Failure::input(
            "Choose a new .jsonl destination; SQL has not executed",
        ));
    }
    if std::fs::symlink_metadata(path).is_ok() {
        return Err(Failure::input("Destination exists; SQL has not executed"));
    }
    let mut temp = sibling_temp(path).map_err(io)?;
    let mut writer = BufWriter::new(&mut temp);
    let mut outcome = stream(c, text, parameters, scope, &mut writer, cancel).await?;
    drop(writer);
    if outcome.error.is_none() {
        let result = (|| {
            temp.as_file().sync_all().map_err(io)?;
            temp.persist_noclobber(path).map_err(io)?;
            Ok::<_, Failure>(())
        })();
        if let Err(e) = result {
            outcome.error = Some(e);
        }
    }
    outcome.message = if let Some(e) = &outcome.error {
        format!(
            "Export not published. Statement finished: {}; transaction {:?}. {e}",
            outcome.executed, outcome.transaction
        )
    } else {
        format!(
            "Exported {} complete rows to {}",
            outcome.rows,
            path.display()
        )
    };
    Ok(outcome)
}

/// The longest typed JSONL record an import reads, and the most value bytes
/// it accepts in one decoded row. Exports refuse rows past either, so every
/// published export imports back.
pub(crate) const RECORD_LIMIT: usize = 16 * 1024 * 1024;
pub(crate) const ROW_LIMIT: usize = 8 * 1024 * 1024;
/// A writer that counts the bytes passed through it.
struct Counted<W> {
    inner: W,
    bytes: usize,
}
impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.bytes += n;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
fn mib(bytes: usize) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}
/// Writes row `number` as one record, unless an import could not read it back.
fn write_row(
    writer: &mut impl Write,
    row: &turso::Row,
    count: usize,
    number: u64,
) -> Result<(), Failure> {
    let values = (0..count)
        .map(|i| row.get_value(i).map(from_engine).map_err(failure))
        .collect::<Result<Vec<_>, _>>()?;
    let bytes = values.iter().map(Value::bytes).sum::<usize>();
    if bytes > ROW_LIMIT {
        return Err(Failure::input(format!(
            "Row {number} holds {} of values; imports accept rows up to {}, so this export would not import back",
            mib(bytes),
            mib(ROW_LIMIT)
        )));
    }
    let mut w = Counted {
        inner: writer,
        bytes: 0,
    };
    w.write_all(b"{\"record\":\"row\",\"values\":[")
        .map_err(io)?;
    for (i, value) in values.into_iter().enumerate() {
        if i > 0 {
            w.write_all(b",").map_err(io)?;
        }
        cell(&mut w, value)?;
    }
    w.write_all(b"]}\n").map_err(io)?;
    if w.bytes > RECORD_LIMIT {
        return Err(Failure::input(format!(
            "Row {number} encodes to {}; imports read records up to {}, so this export would not import back",
            mib(w.bytes),
            mib(RECORD_LIMIT)
        )));
    }
    Ok(())
}
/// Writes every row until the first output failure or cancellation; writes
/// still drain so the reported change count and transaction stay truthful.
async fn stream(
    c: &Connection,
    text: &str,
    parameters: Bindings,
    scope: &str,
    mut writer: &mut impl Write,
    cancel: impl Fn() -> bool,
) -> Result<TransferOutcome, Failure> {
    let mut stmt = c.prepare(text).await.map_err(failure)?;
    let columns = crate::connection::columns(&stmt)
        .ok_or_else(|| Failure::input("Export metadata exceeds budget; SQL has not executed"))?;
    let params = params(parameters)?;
    let mut outcome = TransferOutcome {
        rows: 0,
        changed: 0,
        transaction: state(c),
        error: None,
        message: String::new(),
        executed: false,
    };
    line(
        &mut writer,
        &json!({"record":"header","format":"tursobench-typed-jsonl","version":2,"engine":"turso-0.8.4","scope":scope,"rows_expected":null,"columns":columns.iter().map(|c|json!({"name":c.name,"declared_type":c.declared_type})).collect::<Vec<_>>()}),
    )?;
    let stoppable = sql::stop(text) == crate::Stop::OnDiscard;
    let mut rows = stmt.query(params).await.map_err(failure)?;
    match drain(&mut rows, &mut writer, &mut outcome, stoppable, cancel).await {
        Ok(true) => {
            outcome.executed = true;
            outcome.changed = stmt.n_change();
        }
        Ok(false) => {}
        Err(e) => outcome.error = Some(failure(e)),
    }
    drop(rows);
    outcome.transaction = state(c);
    if outcome.error.is_none() {
        outcome.error = line(&mut writer, &json!({"record":"end","rows":outcome.rows}))
            .and_then(|()| writer.flush().map_err(io))
            .err();
    }
    Ok(outcome)
}

/// Counts every row and writes each until the first failure, where stoppable
/// reads end early; true once the statement has run to completion.
async fn drain(
    rows: &mut turso::Rows,
    writer: &mut impl Write,
    outcome: &mut TransferOutcome,
    stoppable: bool,
    cancel: impl Fn() -> bool,
) -> Result<bool, turso::Error> {
    while let Some(row) = rows.next().await? {
        outcome.rows += 1;
        if outcome.error.is_none() {
            outcome.error = if cancel() {
                Some(Failure::input(
                    "Export cancelled; preceding committed SQL is not undone",
                ))
            } else {
                write_row(writer, &row, rows.column_count(), outcome.rows).err()
            };
        }
        if outcome.error.is_some() && stoppable {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) async fn checkpoint(c: &Connection) -> Result<(), Failure> {
    if state(c) != TransactionState::Autocommit {
        return Err(Failure::input(
            "Finish the editor transaction before checkpointing",
        ));
    }
    let mut rows = c
        .query("PRAGMA wal_checkpoint(TRUNCATE)", ())
        .await
        .map_err(failure)?;
    let row = rows.next().await.map_err(failure)?.ok_or_else(|| {
        Failure::input("Checkpoint returned no status; capability is unavailable")
    })?;
    let busy = row.get_value(0).map_err(failure)?;
    if busy != turso::Value::Integer(0) {
        return Err(Failure { kind: tursobench_core::ErrorKind::Busy,
            message: "Checkpoint is busy; finish other transactions before retrying. Backup is unavailable.".into() });
    }
    while rows.next().await.map_err(failure)?.is_some() {}
    Ok(())
}
async fn verify_integrity(
    path: &Path,
    settings: tursobench_core::ConnectionSettings,
) -> Result<(), Failure> {
    let path = path
        .to_str()
        .ok_or_else(|| Failure::input("Non-UTF8 backup path"))?;
    let db = crate::connection::capable(path)
        .read_only(true)
        .build()
        .await
        .map_err(failure)?;
    let c = db.connect().map_err(failure)?;
    crate::connection::configure(&c, settings.for_writes()).await?;
    let mut rows = c
        .query("PRAGMA integrity_check", ())
        .await
        .map_err(failure)?;
    let mut count = 0;
    while let Some(row) = rows.next().await.map_err(failure)? {
        if row.get_value(0).map_err(failure)? != turso::Value::Text("ok".into()) {
            return Err(Failure::input("Backup failed integrity verification"));
        }
        count += 1;
    }
    if count != 1 {
        return Err(Failure::input(
            "Backup integrity check returned an unexpected result",
        ));
    }
    Ok(())
}
/// The write-ahead or MVCC log beside `path` that still holds data.
fn pending_log(path: &Path) -> Result<Option<std::path::PathBuf>, Failure> {
    for log in crate::access::logs(path) {
        match std::fs::metadata(&log) {
            Ok(m) if m.len() > 0 => return Ok(Some(log)),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
            _ => {}
        }
    }
    Ok(None)
}
async fn copy_closed(
    source: &Path,
    destination: &Path,
    settings: tursobench_core::ConnectionSettings,
) -> Result<(), Failure> {
    if let Some(log) = pending_log(source)? {
        return Err(Failure::input(format!(
            "Closed source still has data in {}; refusing a main-file-only backup",
            log.display()
        )));
    }
    if let Some(log) = pending_log(destination)? {
        return Err(Failure::input(format!(
            "{} belongs to another database and would be read as part of the backup; choose another name",
            log.display()
        )));
    }
    let mut main = File::open(source).map_err(io)?;
    if crate::access::selects_mvcc(&main)? {
        crate::access::sole_log(destination)?;
    }
    let mut temp = sibling_temp(destination).map_err(io)?;
    std::io::Seek::rewind(&mut main).map_err(io)?;
    std::io::copy(&mut main, &mut temp).map_err(io)?;
    temp.as_file().sync_all().map_err(io)?;
    let logs = crate::access::supply_logs(temp.path(), temp.as_file())?;
    let verified = verify_integrity(temp.path(), settings).await;
    for log in logs {
        std::fs::remove_file(log).map_err(io)?;
    }
    verified?;
    temp.persist_noclobber(destination).map_err(io)?;
    Ok(())
}
/// Publishes a verified copy once every session connection has closed;
/// `cleanup` is the outcome of rolling those connections back.
pub(crate) async fn publish_backup(
    source: &Path,
    destination: &Path,
    settings: tursobench_core::ConnectionSettings,
    cleanup: &Result<(), Failure>,
    admission: &mut crate::access::Admission,
) -> TransferOutcome {
    let result = match cleanup {
        Ok(()) => match admission.reserve(source) {
            Ok(true) => copy_closed(source, destination, settings).await,
            Ok(false) => Err(Failure { kind: tursobench_core::ErrorKind::Busy, message: "Backup not published: another shared connection is still open. Close it and retry from a new session.".into() }),
            Err(e) => Err(e),
        },
        Err(e) => Err(e.clone()),
    };
    let message = match &result {
        Err(e) => format!("Backup not published; session closed: {e}"),
        Ok(()) => format!(
            "Verified backup saved to {}; source session closed",
            destination.display()
        ),
    };
    TransferOutcome {
        rows: 0,
        changed: 0,
        transaction: if cleanup.is_err() {
            TransactionState::Unknown
        } else {
            TransactionState::Autocommit
        },
        error: result.err(),
        message,
        executed: false,
    }
}

pub(crate) fn bounded_line(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>, Failure> {
    let mut line = Vec::new();
    reader
        .take(RECORD_LIMIT as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(io)?;
    if line.len() > RECORD_LIMIT {
        return Err(Failure::input("Import record exceeds 16 MiB"));
    }
    Ok((!line.is_empty()).then_some(line))
}
pub(crate) fn decode(value: &Json) -> Result<Value, Failure> {
    let text = || {
        value
            .get("value")
            .and_then(Json::as_str)
            .ok_or_else(|| Failure::input("Typed value requires a string"))
    };
    match value.get("type").and_then(Json::as_str) {
        Some("null") => Ok(Value::Null),
        Some("integer") => text()?.parse().map(Value::Integer).map_err(io),
        Some("real") => text()?.parse::<f64>().map_err(io).and_then(|n| {
            if n.is_nan() {
                Err(Failure::input("NaN is not a storable SQL real"))
            } else {
                Ok(Value::Real(n))
            }
        }),
        Some("text") => Ok(Value::Text(text()?.into())),
        Some("blob") => {
            let h = value
                .get("hex")
                .and_then(Json::as_str)
                .ok_or_else(|| Failure::input("Blob requires hexadecimal text"))?;
            if !h.len().is_multiple_of(2) || !h.is_ascii() {
                return Err(Failure::input("Invalid blob hex"));
            }
            Ok(Value::Blob(
                (0..h.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&h[i..i + 2], 16).map_err(io))
                    .collect::<Result<_, _>>()?,
            ))
        }
        _ => Err(Failure::input(
            "Unknown typed cell; deferred values cannot be imported",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::stream;
    use std::io::Write;
    use tursobench_core::TransactionState;
    struct FullDisk(usize);
    impl Write for FullDisk {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("injected disk full"));
            }
            let count = self.0.min(bytes.len());
            self.0 -= count;
            Ok(count)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn output_failure_drains_returning_and_header_failure_does_not_execute() {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async{
            let dir=tempfile::tempdir().unwrap();let db=turso::Builder::new_local(dir.path().join("full.db").to_str().unwrap()).build().await.unwrap();let c=db.connect().unwrap();
            c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY)",()).await.unwrap();
            let sql="WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1000) INSERT INTO t SELECT x FROM n RETURNING id";
            let outcome=stream(&c,sql,vec![].into(),"complete-query-result",&mut FullDisk(512),||false).await.unwrap();
            assert!(outcome.error.is_some());assert!(outcome.executed);assert_eq!(outcome.changed,1000);assert_eq!(outcome.transaction,TransactionState::Autocommit);
            assert!(stream(&c,"INSERT INTO t VALUES(1001)",vec![].into(),"complete-query-result",&mut FullDisk(0),||false).await.is_err());
            let mut rows=c.query("SELECT count(*) FROM t",()).await.unwrap();assert_eq!(rows.next().await.unwrap().unwrap().get_value(0).unwrap(),turso::Value::Integer(1000));
        });
    }
}
