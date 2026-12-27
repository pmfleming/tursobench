//! One value, however large: its size and kind, its bytes as hex, text or
//! base64, a decoding, a search, or an exact copy in a new file. A value
//! longer than the row's cell budget stays in the session and is read in
//! chunks; the rest is already in the row.
use crate::{
    args::{Invocation, Usage},
    cells,
    exec::{Outcome, Step, succeeded},
    report::Report,
    rows::{column, inspect},
    target::{Target, unexpected},
};
use serde_json::{Value as Json, json};
use std::sync::atomic::AtomicBool;
use tursobench_core::{EventKind, Failure, LargeKind, Value};
use tursobench_db::Operation;

/// The most bytes one view shows, and one session read returns.
const MOST: usize = 1024 * 1024;
const CHUNK: usize = 64 * 1024;
/// The most a decoding reads whole.
const WHOLE: u64 = 16 * 1024 * 1024;

enum Source {
    Inline {
        bytes: Vec<u8>,
        text: bool,
    },
    Held {
        handle: u64,
        bytes: u64,
        head: Vec<u8>,
        text: bool,
    },
}
impl Source {
    fn len(&self) -> u64 {
        match self {
            Self::Inline { bytes, .. } => bytes.len() as u64,
            Self::Held { bytes, .. } => *bytes,
        }
    }
    fn head(&self) -> &[u8] {
        match self {
            Self::Inline { bytes, .. } => &bytes[..bytes.len().min(64)],
            Self::Held { head, .. } => head,
        }
    }
    fn storage(&self) -> &'static str {
        match self {
            Self::Inline { text: true, .. } | Self::Held { text: true, .. } => "text",
            _ => "blob",
        }
    }
    /// `length` bytes from `offset`.
    fn read(&self, target: &dyn Target, offset: u64, length: usize) -> Result<Vec<u8>, Failure> {
        match self {
            Self::Inline { bytes, .. } => {
                let start = (offset as usize).min(bytes.len());
                Ok(bytes[start..(start + length).min(bytes.len())].to_vec())
            }
            Self::Held {
                handle,
                bytes: total,
                ..
            } => {
                let mut out = vec![];
                let mut at = offset;
                while out.len() < length && at < *total {
                    let want = (length - out.len()).min(CHUNK);
                    let events = target.call(Operation::ReadValue {
                        handle: *handle,
                        offset: at,
                        bytes: want,
                    })?;
                    match events.into_iter().last() {
                        Some(EventKind::ValueChunk { bytes, .. }) if !bytes.is_empty() => {
                            at += bytes.len() as u64;
                            out.extend(bytes);
                        }
                        Some(EventKind::ValueChunk { .. }) => break,
                        other => return Err(unexpected(other)),
                    }
                }
                Ok(out)
            }
        }
    }
    fn whole(&self, target: &dyn Target) -> Result<Vec<u8>, Failure> {
        match self {
            Self::Inline { bytes, .. } => Ok(bytes.clone()),
            Self::Held { handle, bytes, .. } => {
                if *bytes > WHOLE {
                    return Err(Failure::input(
                        "Values over 16 MiB are not decoded whole; use --as hex with --offset, or --save",
                    ));
                }
                match target
                    .call(Operation::LoadValue { handle: *handle })?
                    .into_iter()
                    .last()
                {
                    Some(EventKind::ValueLoaded { bytes, .. }) => Ok(bytes),
                    other => Err(unexpected(other)),
                }
            }
        }
    }
}

/// The value the line names, or a number or NULL that has no bytes.
fn locate(
    invocation: &Invocation,
    target: &dyn Target,
) -> Result<(String, Result<Source, Value>), Step> {
    let table = inspect(target, invocation.get("table").unwrap_or_default())?.table;
    let wanted = column(&table, invocation.get("column").unwrap_or_default())?;
    let name = table.columns[wanted].name.clone();
    let keys = invocation
        .all("key")
        .iter()
        .map(|text| {
            let (key, raw) = text
                .split_once('=')
                .ok_or_else(|| Usage(format!("--key `{text}`: write column=value")))?;
            let index = column(&table, key.trim())?;
            Ok((table.columns[index].name.clone(), crate::rows::value(raw)?))
        })
        .collect::<Result<Vec<_>, Usage>>()?;
    let out = succeeded(target.call(Operation::Lookup {
        table: table.name.clone(),
        keys,
    })?)?;
    let Some(row) = out.rows.into_iter().next() else {
        return Err(Failure::input(format!(
            "No row in {} with {}",
            table.name,
            invocation.all("key").join(", ")
        ))
        .into());
    };
    let index = out
        .columns
        .iter()
        .position(|c| c.name == name)
        .unwrap_or(wanted);
    let source = match row.into_iter().nth(index).unwrap_or(Value::Null) {
        Value::Text(s) => Ok(Source::Inline {
            bytes: s.into_bytes(),
            text: true,
        }),
        Value::Blob(b) => Ok(Source::Inline {
            bytes: b,
            text: false,
        }),
        Value::Deferred(cell) => match cell.handle {
            Some(handle) => Ok(Source::Held {
                handle,
                bytes: cell.bytes,
                head: cell.head,
                text: cell.kind == LargeKind::Text,
            }),
            None => {
                return Err(
                    Failure::input("The value is too large to keep in this session").into(),
                );
            }
        },
        other => Err(other),
    };
    Ok((name, source))
}

/// What the bytes say, for `--as decode`.
fn decode(bytes: &[u8], text: bool, length: usize) -> Result<Json, String> {
    use tursobench_blob::Kind;
    if text {
        let shown = String::from_utf8_lossy(bytes);
        return Ok(match serde_json::from_str::<Json>(&shown) {
            Ok(json) => json!({"as": "json", "value": json}),
            Err(_) => {
                json!({"as": "text", "value": shown.chars().take(length).collect::<String>()})
            }
        });
    }
    let tail = &bytes[bytes.len().saturating_sub(64)..];
    let cancel = AtomicBool::new(false);
    let tree = |format| {
        tursobench_blob::formats::decode(format, bytes, &Default::default(), &cancel)
            .map(|tree| {
                serde_json::from_str::<Json>(&tree.json()).unwrap_or(Json::String(tree.json()))
            })
            .map_err(|e| format!("{e:?}"))
    };
    match tursobench_blob::sniff::sniff_tail(
        &bytes[..bytes.len().min(64)],
        tail,
        bytes.len() as u64,
    ) {
        Kind::Uuid { version } => {
            let array: &[u8; 16] = bytes.try_into().map_err(|_| "Not 16 bytes")?;
            Ok(
                json!({"as": "uuid", "version": version, "value": tursobench_blob::uuid::format(array, tursobench_blob::uuid::Layout::Standard)}),
            )
        }
        Kind::Vector { .. } => {
            let vector = tursobench_blob::vector::read(bytes, false)?;
            let numbers: Vec<f64> = match &vector.values {
                tursobench_blob::vector::Values::F32(v) => {
                    v.iter().map(|&x| f64::from(x)).collect()
                }
                tursobench_blob::vector::Values::F64(v) => v.clone(),
                tursobench_blob::vector::Values::Bits(v) => {
                    v.iter().map(|&x| f64::from(x)).collect()
                }
            };
            let (min, max, mean) = tursobench_blob::vector::stats(&numbers);
            Ok(json!({
                "as": "vector",
                "layout": vector.layout.name(),
                "dimensions": vector.dims,
                "min": min, "max": max, "mean": mean,
                "values": numbers.iter().take(length).collect::<Vec<_>>(),
            }))
        }
        Kind::Image { format, .. } => {
            let (width, height) = tursobench_blob::image::dimensions(bytes, format)?;
            Ok(json!({"as": "image", "format": format.name(), "width": width, "height": height}))
        }
        Kind::Text(encoding) => {
            let text = tursobench_blob::text::decode(bytes, encoding);
            Ok(
                json!({"as": "text", "encoding": encoding.name(), "value": text.chars().take(length).collect::<String>()}),
            )
        }
        Kind::Jsonb => {
            Ok(json!({"as": "jsonb", "value": tree(tursobench_blob::formats::Format::Jsonb)?}))
        }
        Kind::Structured(format) => Ok(json!({"as": format.name(), "value": tree(format)?})),
        Kind::Geometry { shape, .. } => Ok(
            json!({"as": "geometry", "shape": shape, "wkt": tursobench_blob::geometry::wkt(bytes)?}),
        ),
        _ => Err(format!(
            "Nothing to decode: the bytes are {}; use --as hex or --save",
            cells::kind(&bytes[..bytes.len().min(64)], bytes.len() as u64)
        )),
    }
}

/// Writes `bytes` to a new file in one step, never over an existing one.
fn save_new(path: &str, bytes: &[u8]) -> Result<(), Failure> {
    use std::io::Write;
    let path = std::path::Path::new(path);
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let io = |e: std::io::Error| Failure {
        kind: tursobench_core::ErrorKind::Io,
        message: e.to_string(),
    };
    let mut file = tempfile::NamedTempFile::new_in(folder).map_err(io)?;
    file.write_all(bytes).map_err(io)?;
    file.as_file().sync_all().map_err(io)?;
    file.persist_noclobber(path).map_err(|e| io(e.error))?;
    Ok(())
}

pub(crate) fn value(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let offset = invocation.size("offset", 0..=i64::MAX)? as u64;
    let length = invocation.size("length", 1..=MOST as i64)?;
    let (name, source) = locate(invocation, target)?;
    let source = match source {
        Ok(source) => source,
        Err(scalar) => {
            report.data =
                json!({"column": name, "value": cells::natural(&scalar), "bytes": Json::Null});
            return Ok(report);
        }
    };
    let total = source.len();
    let mut data = json!({
        "column": name,
        "storage": source.storage(),
        "bytes": total,
        "kind": cells::kind(source.head(), total),
        "held_in_session": matches!(source, Source::Held { .. }),
    });
    if let Some(path) = invocation.get("save") {
        match &source {
            Source::Inline { bytes, .. } => save_new(path, bytes)?,
            Source::Held { handle, .. } => match target
                .call(Operation::SaveValue {
                    handle: *handle,
                    path: path.into(),
                })?
                .into_iter()
                .last()
            {
                Some(EventKind::ValueSaved(_)) => {}
                other => return Err(unexpected(other).into()),
            },
        }
        data["saved"] = json!(path);
    }
    let needle = match (invocation.get("find"), invocation.get("find-text")) {
        (Some(_), Some(_)) => {
            return Err(Usage("Use --find or --find-text, not both".into()).into());
        }
        (Some(hex), None) => Some(
            tursobench_blob::encode::parse_hex(hex)
                .ok_or_else(|| Usage("--find needs hex digits".into()))?,
        ),
        (None, Some(text)) => Some(text.as_bytes().to_vec()),
        (None, None) => None,
    };
    if let Some(needle) = needle {
        if needle.is_empty() || needle.len() > 1024 {
            return Err(Usage("Search for 1-1024 bytes".into()).into());
        }
        let found = match &source {
            Source::Inline { bytes, .. } => bytes
                .get(offset as usize..)
                .and_then(|rest| {
                    rest.windows(needle.len())
                        .position(|w| w == needle.as_slice())
                })
                .map(|at| at as u64 + offset),
            Source::Held { handle, .. } => {
                match target
                    .call(Operation::FindValue {
                        handle: *handle,
                        needle,
                        from: offset,
                    })?
                    .into_iter()
                    .last()
                {
                    Some(EventKind::ValueFound { offset, .. }) => offset,
                    other => return Err(unexpected(other).into()),
                }
            }
        };
        data["found_at"] = json!(found);
    }
    match invocation.get("as").unwrap_or("summary") {
        "summary" => data["head_hex"] = json!(cells::hex(source.head())),
        "decode" => {
            let bytes = source.whole(target)?;
            data["decoded"] =
                decode(&bytes, source.storage() == "text", length).map_err(Failure::input)?;
        }
        view => {
            let bytes = source.read(target, offset, length)?;
            data["offset"] = json!(offset);
            data["length"] = json!(bytes.len());
            data["more"] = json!(offset + (bytes.len() as u64) < total);
            data[view] = json!(match view {
                "hex" => cells::hex(&bytes),
                "base64" => tursobench_blob::encode::base64(&bytes),
                _ => String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
    }
    report.data = data;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::{decode, json};
    #[test]
    fn decoding_names_what_the_bytes_are() {
        let gif = b"GIF89a\x02\0\x03\0\0\0\0,\0\0\0\0\x02\0\x03\0\0\x02\0;".to_vec();
        for (bytes, text, expected) in [
            (
                b"{\"a\":1}".to_vec(),
                true,
                json!({"as": "json", "value": {"a": 1}}),
            ),
            (
                b"abcdef".to_vec(),
                true,
                json!({"as": "text", "value": "abcd"}),
            ),
            (
                gif,
                false,
                json!({"as": "image", "format": "GIF", "width": 2, "height": 3}),
            ),
        ] {
            let decoded = decode(&bytes, text, 4).unwrap();
            assert_eq!(decoded, expected);
        }
        let point = [vec![1, 1, 0, 0, 0], vec![0; 16]].concat();
        assert_eq!(decode(&point, false, 4).unwrap()["as"], "geometry");
        assert!(decode(&[], false, 4).unwrap_err().contains("empty"));
    }
}
