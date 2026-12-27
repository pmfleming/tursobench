use crate::{Failure, Table, Value, quote_identifier};

#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Insert {
        values: Vec<Option<Value>>,
    },
    Update {
        original: Vec<Value>,
        changes: Vec<(usize, Value)>,
    },
    Delete {
        original: Vec<Value>,
    },
}
impl Edit {
    /// Value bytes this edit retains.
    pub fn bytes(&self) -> usize {
        let values = |v: &[Value]| v.iter().map(Value::bytes).sum::<usize>();
        match self {
            Self::Insert { values: v } => v.iter().flatten().map(Value::bytes).sum(),
            Self::Update { original, changes } => {
                values(original) + changes.iter().map(|(_, v)| v.bytes()).sum::<usize>()
            }
            Self::Delete { original } => values(original),
        }
    }
}
#[derive(Debug, Clone)]
pub struct DraftBatch {
    pub table: Table,
    pub edits: Vec<Edit>,
}
#[derive(Debug, Clone)]
pub struct BoundEdit {
    pub sql: String,
    pub parameters: Vec<Value>,
}
#[derive(Debug, Clone)]
pub enum CommitOutcome {
    Committed { operations: usize },
    Rejected(Failure),
    Unknown(Failure),
}
impl DraftBatch {
    /// Table descriptor and value bytes this batch retains.
    pub fn bytes(&self) -> usize {
        self.table.name.len()
            + self
                .table
                .columns
                .iter()
                .map(crate::TableColumn::bytes)
                .sum::<usize>()
            + self.edits.iter().map(Edit::bytes).sum::<usize>()
    }
    pub fn stage_cell(&mut self, original: Vec<Value>, column: usize, value: Value) {
        self.stage_changes(original, [(column, value)]);
    }
    /// Stage changes to one row in one pass over the batch: they merge into
    /// its pending update, which replaces any pending deletion of it.
    pub fn stage_changes(
        &mut self,
        original: Vec<Value>,
        changes: impl IntoIterator<Item = (usize, Value)>,
    ) {
        self.edits
            .retain(|e| !matches!(e, Edit::Delete { original: o } if *o == original));
        let found = self
            .edits
            .iter()
            .position(|e| matches!(e, Edit::Update { original: o, .. } if *o == original));
        let index = found.unwrap_or_else(|| {
            self.edits.push(Edit::Update {
                original,
                changes: vec![],
            });
            self.edits.len() - 1
        });
        let Edit::Update {
            changes: staged, ..
        } = &mut self.edits[index]
        else {
            return;
        };
        for (column, value) in changes {
            match staged.iter_mut().find(|(i, _)| *i == column) {
                Some((_, v)) => *v = value,
                None => staged.push((column, value)),
            }
        }
    }
    /// The changes pending for this row, if it has an update staged.
    pub fn changes(&self, original: &[Value]) -> Option<&[(usize, Value)]> {
        self.edits.iter().find_map(|e| match e {
            Edit::Update {
                original: o,
                changes,
            } if o == original => Some(changes.as_slice()),
            _ => None,
        })
    }
    pub fn revert_cell(&mut self, original: &[Value], column: usize) {
        for edit in &mut self.edits {
            if let Edit::Update {
                original: o,
                changes,
            } = edit
                && o == original
            {
                changes.retain(|(i, _)| *i != column);
            }
        }
        self.edits
            .retain(|e| !matches!(e, Edit::Update { changes, .. } if changes.is_empty()));
    }
    pub fn revert_row(&mut self, original: &[Value]) {
        self.edits.retain(|e| !matches!(e, Edit::Update { original: o, .. } | Edit::Delete { original: o } if o == original));
    }
    pub fn displayed(&self, original: &[Value], column: usize) -> Option<&Value> {
        let changes = self.changes(original)?;
        changes.iter().find(|(i, _)| *i == column).map(|(_, v)| v)
    }
    pub fn deleted(&self, original: &[Value]) -> bool {
        self.edits
            .iter()
            .any(|e| matches!(e, Edit::Delete { original: o } if o == original))
    }
    pub fn stage_delete(&mut self, original: Vec<Value>) {
        self.edits.retain(|e| !matches!(e, Edit::Update { original: o, .. } | Edit::Delete { original: o } if *o == original));
        self.edits.push(Edit::Delete { original });
    }
    pub fn preview(&self) -> Result<Vec<BoundEdit>, Failure> {
        if !self.table.editable() {
            return Err(Failure::input(
                "Only base tables with a proven primary key and no hidden, generated, array, struct or union columns are editable; a key may not have a type with its own DECODE",
            ));
        }
        if self.edits.is_empty() || self.edits.len() > 1000 {
            return Err(Failure::input("Stage between 1 and 1,000 operations"));
        }
        let statements = self
            .edits
            .iter()
            .map(|e| generate(&self.table, e))
            .collect::<Result<Vec<_>, _>>()?;
        if statements
            .iter()
            .map(|s| s.sql.len() + s.parameters.iter().map(Value::bytes).sum::<usize>())
            .sum::<usize>()
            > 8 * 1024 * 1024
        {
            return Err(Failure::input("Edit batch exceeds 8 MiB"));
        }
        Ok(statements)
    }
}
fn column(table: &Table, i: usize) -> Result<String, Failure> {
    table
        .columns
        .get(i)
        .map(|c| quote_identifier(&c.name))
        .ok_or_else(|| Failure::input("Invalid edit column"))
}
fn storage_class(value: &Value) -> Result<&'static str, Failure> {
    Ok(match value {
        Value::Null => "null",
        Value::Integer(_) => "integer",
        Value::Real(_) => "real",
        Value::Text(_) => "text",
        Value::Blob(_) => "blob",
        Value::Deferred(_) => {
            return Err(Failure::input(
                "Original row contains deferred cells; full originals are required for editing",
            ));
        }
    })
}
/// The most a staged value may hold, counted as [`Value::bytes`] counts it.
pub const EDIT_BYTES: usize = 64 * 1024;
/// Parameters bound so far; each bound value becomes the next `?N`.
#[derive(Default)]
struct Binder {
    params: Vec<Value>,
}
impl Binder {
    fn bind(&mut self, value: &Value) -> Result<String, Failure> {
        if matches!(value, Value::Deferred(_))
            || value.bytes() > EDIT_BYTES
            || matches!(value, Value::Real(n) if n.is_nan())
        {
            return Err(Failure::input("Edit value is oversized or non-finite"));
        }
        self.params.push(value.clone());
        Ok(format!("?{}", self.params.len()))
    }
    /// Matches exactly the original row: per column, the same storage class
    /// and the same value under binary collation.
    fn original(&mut self, table: &Table, original: &[Value]) -> Result<String, Failure> {
        if original.len() != table.columns.len()
            || table
                .keys()
                .iter()
                .any(|i| original.get(*i) == Some(&Value::Null))
        {
            return Err(Failure::input(
                "Original row lacks a complete non-NULL primary key",
            ));
        }
        let mut predicates = Vec::new();
        for (i, v) in original.iter().enumerate() {
            let name = column(table, i)?;
            let kind = self.bind(&Value::Text(storage_class(v)?.into()))?;
            let value = self.bind(v)?;
            predicates.push(format!(
                "(typeof({name}) = {kind} AND {name} COLLATE BINARY IS {value})"
            ));
        }
        Ok(predicates.join(" AND "))
    }
    fn insert(&mut self, table: &Table, values: &[Option<Value>]) -> Result<String, Failure> {
        let name = quote_identifier(&table.name);
        if values.len() != table.columns.len() {
            return Err(Failure::input(
                "Insert must specify one optional value per column",
            ));
        }
        let mut columns = Vec::new();
        let mut slots = Vec::new();
        for (i, v) in values.iter().enumerate() {
            if let Some(v) = v {
                columns.push(column(table, i)?);
                slots.push(self.bind(v)?);
            }
        }
        Ok(if columns.is_empty() {
            format!("INSERT INTO {name} DEFAULT VALUES")
        } else {
            format!(
                "INSERT INTO {name} ({}) VALUES ({})",
                columns.join(", "),
                slots.join(", ")
            )
        })
    }
    fn update(
        &mut self,
        table: &Table,
        original: &[Value],
        changes: &[(usize, Value)],
    ) -> Result<String, Failure> {
        if changes.is_empty() {
            return Err(Failure::input("Empty update"));
        }
        let mut seen = std::collections::HashSet::new();
        let mut assignments = Vec::new();
        for (i, v) in changes {
            if !seen.insert(i) {
                return Err(Failure::input("Duplicate update column"));
            }
            assignments.push(format!("{} = {}", column(table, *i)?, self.bind(v)?));
        }
        Ok(format!(
            "UPDATE {} SET {} WHERE {}",
            quote_identifier(&table.name),
            assignments.join(", "),
            self.original(table, original)?
        ))
    }
}
fn generate(table: &Table, edit: &Edit) -> Result<BoundEdit, Failure> {
    let invalid = |v: &Value| matches!(v,Value::Real(n) if !n.is_finite());
    if match edit {
        Edit::Insert { values } => values.iter().flatten().any(invalid),
        Edit::Update { changes, .. } => changes.iter().any(|(_, v)| invalid(v)),
        Edit::Delete { .. } => false,
    } {
        return Err(Failure::input("New edit values must be finite"));
    }
    let mut binder = Binder::default();
    let sql = match edit {
        Edit::Insert { values } => binder.insert(table, values)?,
        Edit::Update { original, changes } => binder.update(table, original, changes)?,
        Edit::Delete { original } => format!(
            "DELETE FROM {} WHERE {}",
            quote_identifier(&table.name),
            binder.original(table, original)?
        ),
    };
    Ok(BoundEdit {
        sql,
        parameters: binder.params,
    })
}

#[cfg(test)]
mod tests {
    use super::{DraftBatch, Edit};
    use crate::TableColumn;
    use crate::{Table, Value};
    fn table() -> Table {
        Table {
            name: "a\"b".into(),
            is_table: true,
            has_rowid: true,
            binary_collations: true,
            columns: vec![TableColumn {
                name: "id".into(),
                declared_type: "INTEGER".into(),
                not_null: false,
                primary_key: 1,
                hidden: 0,
                default_sql: None,
                kind: Default::default(),
            }],
        }
    }
    #[test]
    fn default_is_not_null_and_changed_keys_keep_original() {
        let batch = |edit| DraftBatch {
            table: table(),
            edits: vec![edit],
        };
        assert!(
            batch(Edit::Insert { values: vec![None] })
                .preview()
                .unwrap()[0]
                .sql
                .ends_with("DEFAULT VALUES")
        );
        let s = batch(Edit::Insert {
            values: vec![Some(Value::Null)],
        })
        .preview()
        .unwrap();
        assert_eq!(s[0].parameters, vec![Value::Null]);
        let s = batch(Edit::Update {
            original: vec![Value::Integer(1)],
            changes: vec![(0, Value::Integer(2))],
        })
        .preview()
        .unwrap();
        assert_eq!(
            s[0].parameters,
            vec![
                Value::Integer(2),
                Value::Text("integer".into()),
                Value::Integer(1)
            ]
        );
        assert!(s[0].sql.contains("\"a\"\"b\""));
    }
    #[test]
    fn null_key_and_keyless_rejected() {
        let mut b = DraftBatch {
            table: table(),
            edits: vec![Edit::Delete {
                original: vec![Value::Null],
            }],
        };
        assert!(b.preview().is_err());
        let insert = |value| Edit::Insert {
            values: vec![Some(value)],
        };
        let update = |changes| Edit::Update {
            original: vec![Value::Integer(1)],
            changes,
        };
        for edit in [
            Edit::Insert { values: vec![] },
            insert(Value::Real(f64::NAN)),
            insert(Value::Text("x".repeat(64 * 1024))),
            update(vec![]),
            update(vec![(1, Value::Null)]),
            update(vec![(0, Value::Null), (0, Value::Null)]),
            Edit::Delete { original: vec![] },
        ] {
            b.edits = vec![edit];
            assert!(b.preview().is_err(), "{:?}", b.edits);
        }
        for edits in [
            vec![],
            vec![Edit::Insert { values: vec![None] }; 1001],
            vec![
                Edit::Insert {
                    values: vec![Some(Value::Blob(vec![0; 60 * 1024]))]
                };
                140
            ],
        ] {
            b.edits = edits;
            assert!(b.preview().is_err());
        }
        b.table.columns[0].primary_key = 0;
        assert!(b.preview().is_err());
    }
    #[test]
    fn staging_a_row_at_once_matches_staging_each_cell() {
        let row = |n: i64| vec![Value::Integer(n), Value::Text(n.to_string())];
        let mut seeded = DraftBatch {
            table: table(),
            edits: vec![],
        };
        seeded.stage_cell(row(1), 1, Value::Text("old".into()));
        seeded.stage_delete(row(2));
        seeded.stage_cell(row(3), 0, Value::Integer(30));
        let pastes = [
            (
                row(1),
                vec![(1, Value::Text("x".into())), (0, Value::Integer(10))],
            ),
            (row(2), vec![(1, Value::Text("y".into()))]),
            (
                row(4),
                vec![(0, Value::Integer(40)), (0, Value::Integer(41))],
            ),
        ];
        let (mut by_row, mut by_cell) = (seeded.clone(), seeded);
        for (original, changes) in pastes {
            for (column, value) in changes.clone() {
                by_cell.stage_cell(original.clone(), column, value);
            }
            by_row.stage_changes(original, changes);
        }
        assert_eq!(by_row.edits, by_cell.edits);
        // Row 2's deletion became an update; row 4's later value won.
        assert!(!by_row.deleted(&row(2)));
        assert_eq!(by_row.displayed(&row(4), 0), Some(&Value::Integer(41)));
        assert_eq!(by_row.changes(&row(1)).map(<[_]>::len), Some(2));
    }
}
