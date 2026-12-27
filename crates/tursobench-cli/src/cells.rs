//! Two encodings of a value. *Natural* JSON is what `--format json` prints:
//! numbers as numbers, text as strings, blobs described. *Typed* JSON is the
//! lossless form (the typed JSONL cell) used when a result travels between
//! the app and the CLI.
use serde_json::{Value as Json, json};
use tursobench_core::{DeferredCell, LargeKind, Value};

/// Blobs up to this size print whole as hex in natural JSON.
pub const BLOB_HEX: usize = 1024;

pub fn hex(bytes: &[u8]) -> String {
    tursobench_blob::encode::hex(bytes, "")
}
fn unhex(text: &str) -> Option<Vec<u8>> {
    tursobench_blob::encode::parse_hex(text)
}

/// What a value's bytes are, named for people: `png`, `uuid`, `text`…
pub fn kind(head: &[u8], len: u64) -> String {
    use tursobench_blob::Kind;
    match tursobench_blob::sniff(head, len) {
        Kind::Empty => "empty".into(),
        Kind::Image { format, .. } => format.extension().into(),
        Kind::Text(_) => "text".into(),
        Kind::Uuid { .. } => "uuid".into(),
        Kind::Digest => "digest".into(),
        Kind::Jsonb => "jsonb".into(),
        Kind::Structured(format) => format.name().to_ascii_lowercase(),
        Kind::Geometry { .. } => "geometry".into(),
        Kind::Vector { layout, .. } => format!("vector ({})", layout.name()),
        Kind::Compressed(c) => c.extension().into(),
        Kind::Named(named) => named.extension.into(),
        Kind::Unknown => "binary".into(),
    }
}

pub fn natural(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Integer(n) => json!(n),
        Value::Real(n) if n.is_finite() => json!(n),
        Value::Real(n) => json!(n.to_string()),
        Value::Text(s) => json!(s),
        Value::Blob(b) => {
            let mut blob =
                json!({"blob_bytes": b.len(), "kind": kind(&b[..b.len().min(64)], b.len() as u64)});
            if b.len() <= BLOB_HEX {
                blob["hex"] = json!(hex(b));
            } else {
                blob["head_hex"] = json!(hex(&b[..64]));
            }
            blob
        }
        Value::Deferred(cell) => json!({
            "deferred_bytes": cell.bytes,
            "storage": match cell.kind { LargeKind::Text => "text", LargeKind::Blob => "blob" },
            "kind": kind(&cell.head, cell.bytes),
            "head_hex": hex(&cell.head),
        }),
    }
}

/// One-line text for a table cell.
pub fn display(value: &Value, width: usize) -> String {
    let text = match value {
        Value::Null => "NULL".into(),
        Value::Integer(n) => n.to_string(),
        Value::Real(n) => format!("{n:?}"),
        Value::Text(s) => s.replace('\n', "⏎").replace('\t', " "),
        Value::Blob(b) => format!(
            "[{} · {} B]",
            kind(&b[..b.len().min(64)], b.len() as u64),
            b.len()
        ),
        Value::Deferred(c) => format!(
            "[{} · {} B · read with `value`]",
            kind(&c.head, c.bytes),
            c.bytes
        ),
    };
    if text.chars().count() > width {
        let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
        cut.push('…');
        cut
    } else {
        text
    }
}

pub fn typed(value: &Value) -> Json {
    match value {
        Value::Null => json!({"type": "null"}),
        Value::Integer(n) => json!({"type": "integer", "value": n.to_string()}),
        Value::Real(n) => json!({"type": "real", "value": format!("{n:?}")}),
        Value::Text(s) => json!({"type": "text", "value": s}),
        Value::Blob(b) => json!({"type": "blob", "hex": hex(b)}),
        Value::Deferred(c) => json!({
            "type": "deferred",
            "storage": match c.kind { LargeKind::Text => "text", LargeKind::Blob => "blob" },
            "bytes": c.bytes,
            "head": hex(&c.head),
        }),
    }
}
pub fn from_typed(cell: &Json) -> Result<Value, String> {
    let text = |key: &str| {
        cell[key]
            .as_str()
            .ok_or_else(|| format!("Typed cell lacks {key}"))
    };
    Ok(match cell["type"].as_str() {
        Some("null") => Value::Null,
        Some("integer") => Value::Integer(text("value")?.parse().map_err(|_| "Bad integer cell")?),
        Some("real") => Value::Real(match text("value")? {
            "inf" => f64::INFINITY,
            "-inf" => f64::NEG_INFINITY,
            "NaN" => f64::NAN,
            v => v.parse().map_err(|_| "Bad real cell")?,
        }),
        Some("text") => Value::Text(text("value")?.into()),
        Some("blob") => Value::Blob(unhex(text("hex")?).ok_or("Bad blob cell")?),
        Some("deferred") => Value::Deferred(Box::new(DeferredCell {
            // A handle belongs to the session that made it and never travels.
            handle: None,
            kind: if text("storage")? == "text" {
                LargeKind::Text
            } else {
                LargeKind::Blob
            },
            bytes: cell["bytes"].as_u64().ok_or("Bad deferred cell")?,
            head: unhex(text("head")?).ok_or("Bad deferred cell")?,
        })),
        _ => return Err("Unknown typed cell".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::{Value, from_typed, json, natural, typed};
    #[test]
    fn typed_cells_round_trip_every_kind() {
        for value in [
            Value::Null,
            Value::Integer(i64::MIN),
            Value::Real(-0.0),
            Value::Real(f64::INFINITY),
            Value::Real(0.1),
            Value::Text("a\nb".into()),
            Value::Blob(vec![0, 255]),
        ] {
            let back = from_typed(&typed(&value)).unwrap();
            match (&value, &back) {
                (Value::Real(a), Value::Real(b)) => assert_eq!(a.to_bits(), b.to_bits()),
                _ => assert_eq!(value, back),
            }
        }
        assert!(from_typed(&typed(&Value::Real(f64::NAN))).is_ok());
    }
    #[test]
    fn natural_cells_describe_blobs() {
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let cell = natural(&Value::Blob(png.to_vec()));
        assert_eq!(cell["blob_bytes"], 8);
        assert_eq!(cell["hex"], "89504e470d0a1a0a");
        assert_eq!(natural(&Value::Real(f64::NAN)), json!("NaN"));
    }
}
