//! Single-statement execution with retention and delivery budgets.
use super::Output;
use crate::{
    Stop,
    connection::{columns, failure, from_engine, limit, params, state},
    sql,
    values::Depot,
};
use std::time::Instant;
use turso::Connection;
use tursobench_core::{
    Access, Bindings, Budget, Completion, ConnectionSettings, Delivery, ErrorKind, EventKind,
    Failure, Ticket, TransactionState, Value,
};

/// Rows, bytes and cell bytes one result may retain regardless of budget.
pub(super) const MAX_ROWS: usize = 10_000;
pub(super) const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_CELL: usize = 1024 * 1024;

pub(super) struct Query<'a> {
    pub(super) connection: &'a Connection,
    pub(super) sql: String,
    pub(super) parameters: Bindings,
    pub(super) budget: Budget,
    /// It checks the whole database, for as long as that takes.
    pub(super) check: bool,
}
impl<'a> Query<'a> {
    pub(super) fn new(
        connection: &'a Connection,
        sql: String,
        parameters: Bindings,
        budget: Budget,
    ) -> Self {
        Self {
            connection,
            sql,
            parameters,
            budget,
            check: false,
        }
    }
    /// A query under the default result budget.
    pub(super) fn read(connection: &'a Connection, sql: String, parameters: Bindings) -> Self {
        Self::new(connection, sql, parameters, Budget::default())
    }
}
pub(super) struct ExecutionContext<'a> {
    pub(super) out: &'a Output,
    pub(super) access: Access,
    pub(super) settings: ConnectionSettings,
    pub(super) depot: &'a mut Depot,
    pub(super) tail: bool,
}
pub(super) fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u64::MAX as u128) as u64
}
/// Retention and delivery budgets are independent of engine execution. Writes
/// drain their rows even when this buffer refuses further output.
struct ResultDelivery<'a> {
    out: &'a Output,
    ticket: Ticket,
    budget: Budget,
    tail: bool,
    stoppable: bool,
    chunk: Vec<Vec<Value>>,
    suffix: std::collections::VecDeque<(Vec<Value>, usize)>,
    kept: usize,
    bytes: usize,
    chunk_bytes: usize,
}
impl<'a> ResultDelivery<'a> {
    fn new(out: &'a Output, ticket: Ticket, budget: Budget, tail: bool, stoppable: bool) -> Self {
        Self {
            out,
            ticket,
            budget,
            tail,
            stoppable,
            chunk: Vec::new(),
            suffix: Default::default(),
            kept: 0,
            bytes: 0,
            chunk_bytes: 0,
        }
    }
    /// Reads every row; stoppable reads end at the first refused or discarded row.
    async fn drain(
        &mut self,
        rows: &mut turso::Rows,
        depot: &mut Depot,
        completion: &mut Completion,
    ) -> Result<(), Failure> {
        while let Some(row) = rows.next().await.map_err(failure)? {
            completion.rows_seen += 1;
            if self.out.discarded(self.ticket) {
                completion.delivery = Delivery::Discarded;
                self.chunk.clear();
                if self.stoppable {
                    break;
                }
                continue;
            }
            if completion.delivery == Delivery::Limited {
                continue;
            }
            let values = (0..rows.column_count())
                .map(|i| row.get_value(i).map(from_engine).map_err(failure))
                .collect::<Result<_, _>>()?;
            if !self.push(values, depot, completion) && self.stoppable {
                break;
            }
        }
        Ok(())
    }
    fn push(
        &mut self,
        mut values: Vec<Value>,
        depot: &mut Depot,
        completion: &mut Completion,
    ) -> bool {
        self.defer_cells(&mut values, depot);
        let size = values.iter().map(Value::bytes).sum::<usize>();
        if self.tail {
            self.retain_tail(values, size, completion);
            return true;
        }
        if self.kept >= self.budget.rows.min(MAX_ROWS)
            || self.bytes + size > self.budget.bytes.min(MAX_BYTES)
            || values
                .iter()
                .any(|v| v.bytes() > self.budget.cell_bytes.min(MAX_CELL))
        {
            if self.budget.page && self.kept > 0 {
                completion.page_has_more = Some(true);
            } else {
                completion.delivery = Delivery::Limited;
            }
            return false;
        }
        self.bytes += size;
        self.kept += 1;
        if !self.chunk(values, size) {
            completion.delivery = Delivery::Discarded;
        }
        true
    }
    fn defer_cells(&self, values: &mut [Value], depot: &mut Depot) {
        if self.budget.cell_bytes == 0 {
            return;
        }
        for value in values.iter_mut() {
            if value.bytes() > self.budget.cell_bytes.min(MAX_CELL) {
                *value = depot.defer(std::mem::replace(value, Value::Null));
            }
        }
        if self.budget.page && values.iter().map(Value::bytes).sum::<usize>() > self.budget.bytes {
            for value in values {
                if matches!(value, Value::Text(_) | Value::Blob(_)) {
                    *value = depot.defer(std::mem::replace(value, Value::Null));
                }
            }
        }
    }
    fn retain_tail(&mut self, values: Vec<Value>, size: usize, completion: &mut Completion) {
        while self.bytes + size > self.budget.bytes
            || self.suffix.len() >= self.budget.rows.min(100)
        {
            let Some((_, evicted_bytes)) = self.suffix.pop_front() else {
                break;
            };
            self.bytes -= evicted_bytes;
            completion.page_has_more = Some(true);
        }
        if size > self.budget.bytes {
            completion.delivery = Delivery::Limited;
            return;
        }
        self.bytes += size;
        self.suffix.push_back((values, size));
    }
    fn chunk(&mut self, values: Vec<Value>, size: usize) -> bool {
        self.chunk_bytes += size;
        self.chunk.push(values);
        if self.chunk.len() < 64 && self.chunk_bytes < 64 * 1024 {
            return true;
        }
        self.chunk_bytes = 0;
        self.out.send(
            self.ticket,
            EventKind::Rows(std::mem::take(&mut self.chunk)),
        )
    }
    fn finish(mut self) {
        while let Some((values, size)) = self.suffix.pop_front() {
            self.chunk(values, size);
        }
        if !self.chunk.is_empty() {
            self.out.send(self.ticket, EventKind::Rows(self.chunk));
        }
    }
}

fn validate(sql: &str, access: Access, parameters: &Bindings) -> Result<(), Failure> {
    if access == Access::ReadOnly {
        sql::validate_readonly(sql)?;
    }
    sql::validate_coordinated(sql)?;
    sql::validate_parameters(sql, parameters)
}

/// How long a statement may run; zero is for as long as it takes.
fn limit_ms(stop: Stop, check: bool, settings: ConnectionSettings) -> u64 {
    match stop {
        // A limit would leave the end of a transaction in doubt.
        Stop::Never => 0,
        Stop::OnDiscard if !check => settings.query_timeout_ms,
        Stop::OnDiscard | Stop::OnCancel => settings.write_timeout_ms,
    }
}
/// Whether `error` is an interrupt, which the engine reports as a locked
/// database when it lands inside a trigger; `expected` is whether one was due.
fn interrupted(error: &Failure, expected: bool) -> bool {
    match error.kind {
        ErrorKind::Interrupted => true,
        ErrorKind::Busy => expected,
        _ => false,
    }
}
/// Says what became of a statement the engine interrupted, which it always
/// undoes whole.
fn stopped(c: &Connection, cancelled: bool, limit_ms: u64) -> Failure {
    let cause = if cancelled || limit_ms == 0 {
        "Stopped".into()
    } else {
        format!("Stopped at the {} s limit", limit_ms as f64 / 1000.0)
    };
    let kept = match state(c) {
        TransactionState::Active => "; earlier work in the open transaction is kept",
        TransactionState::Autocommit | TransactionState::Unknown => "",
    };
    Failure {
        kind: ErrorKind::Interrupted,
        message: format!("{cause}. The statement changed nothing{kept}."),
    }
}
pub(super) async fn execute(
    ticket: Ticket,
    query: Query<'_>,
    context: ExecutionContext<'_>,
) -> Completion {
    let Query {
        connection: c,
        sql,
        parameters,
        budget,
        check,
    } = query;
    let ExecutionContext {
        out,
        access,
        settings,
        depot,
        tail,
    } = context;
    let started = Instant::now();
    let stop = sql::stop(&sql);
    let stoppable = stop == Stop::OnDiscard;
    let limit_ms = limit_ms(stop, check || sql::is_check(&sql), settings);
    let running = out.discard.interruptible(ticket.request, c, stop);
    let mut completion = Completion {
        page_has_more: budget.page.then_some(false),
        ..Completion::new(state(c))
    };
    let mut delivery = ResultDelivery::new(out, ticket, budget, tail, stoppable);
    let result = async {
        sql::validate_single(&sql)?;
        if stoppable && out.discarded(ticket) {
            completion.delivery = Delivery::Discarded;
            return Ok(());
        }
        validate(&sql, access, &parameters)?;
        if sql::is_check(&sql) {
            out.checkable()?;
        }
        limit(c, limit_ms)?;
        let mut stmt = c.prepare(&sql).await.map_err(failure)?;
        let columns = columns(&stmt)
            .ok_or_else(|| Failure::input("Result metadata exceeds display budget"))?;
        out.send(ticket, EventKind::Columns(columns));
        let parameters = params(parameters)?;
        if stoppable && out.discarded(ticket) {
            completion.delivery = Delivery::Discarded;
            return Ok(());
        }
        if out.cancelled(ticket) {
            return Err(stopped(c, true, limit_ms));
        }
        let mut rows = stmt.query(parameters).await.map_err(failure)?;
        delivery.drain(&mut rows, depot, &mut completion).await?;
        if budget.page && delivery.kept >= budget.rows {
            completion.page_has_more = Some(true);
        }
        completion.changed = stmt.n_change();
        Ok::<(), Failure>(())
    }
    .await;
    drop(running);
    let result = result.and(limit(c, settings.query_timeout_ms));
    delivery.finish();
    completion.elapsed_ms = elapsed_ms(started);
    let cancelled = out.cancelled(ticket);
    let expired = limit_ms > 0 && completion.elapsed_ms >= limit_ms;
    completion.error = match result {
        Err(e) if interrupted(&e, cancelled || expired) => Some(stopped(c, cancelled, limit_ms)),
        Err(e) => Some(out.explained(e)),
        // A read ends quietly when nobody wants its rows; a stop is reported.
        Ok(()) if cancelled && stoppable && completion.delivery == Delivery::Discarded => {
            Some(stopped(c, true, limit_ms))
        }
        Ok(()) => None,
    };
    completion.transaction = state(c);
    // A statement without rows that ran to its end had nothing to discard.
    if out.discarded(ticket) && (stoppable || completion.rows_seen > 0) {
        completion.delivery = Delivery::Discarded;
    }
    completion
}
