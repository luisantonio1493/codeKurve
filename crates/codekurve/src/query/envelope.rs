//! JSON envelopes for CLI and MCP output, and the JSON row helpers.

/// JSON envelope. `total` is only emitted when `Some` — every CLI call
/// site passes `None`, so the `--json` output stays
/// byte-identical; MCP passes `Some(page.total)`.
pub fn envelope(
    project: &str,
    result: serde_json::Value,
    warnings: Vec<String>,
    truncated: bool,
    total: Option<usize>,
) -> serde_json::Value {
    let mut envelope = serde_json::json!({
        "schema_version": 1,
        "project": project,
        "result": result,
        "warnings": warnings,
        "truncated": truncated,
    });
    if let Some(total) = total {
        envelope["total"] = serde_json::json!(total);
    }
    envelope
}

/// Remove `null` fields from a JSON object row (absent = none): every null is
/// tokens an agent pays for and learns nothing from.
pub fn prune_nulls(mut row: serde_json::Value) -> serde_json::Value {
    if let Some(object) = row.as_object_mut() {
        object.retain(|_, value| !value.is_null());
    }
    row
}

/// Remove `keys` from a JSON object row. Used for MCP fields that are
/// derivable from `qualified_name` (`path` is everything before the first
/// `::`, or all of it for a file-level symbol).
pub fn drop_keys(mut row: serde_json::Value, keys: &[&str]) -> serde_json::Value {
    if let Some(object) = row.as_object_mut() {
        for key in keys {
            object.remove(*key);
        }
    }
    row
}

/// [`prune_nulls`] all the way down: object fields that are `null` are
/// dropped at every depth (array elements are kept as they are).
pub fn prune_nulls_deep(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, prune_nulls_deep(v)))
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(prune_nulls_deep).collect())
        }
        other => other,
    }
}

/// The MCP response envelope (`schema_version` 3): like [`envelope`] but
/// `warnings` is omitted when empty, `total` when `None`, and every list of
/// rows is sent as a table (see [`tabulate`]). `whole` says the response
/// holds the entire result rather than one page of several; only then are
/// shared fields hoisted to `common`, so every page of a paged result has the
/// same columns. The CLI's `--json` keeps the version-1 [`envelope`].
pub fn mcp_envelope(
    project: &str,
    result: serde_json::Value,
    warnings: Vec<String>,
    truncated: bool,
    total: Option<usize>,
    whole: bool,
) -> serde_json::Value {
    let mut envelope = serde_json::json!({
        "schema_version": 3,
        "project": project,
        "result": tabulate(prune_nulls_deep(result), whole),
        "truncated": truncated,
    });
    if !warnings.is_empty() {
        envelope["warnings"] = serde_json::json!(warnings);
    }
    if let Some(total) = total {
        envelope["total"] = serde_json::json!(total);
    }
    envelope
}

/// Fewest rows worth turning into a table: below this the column header
/// costs more than the repeated keys it saves.
const MIN_TABLE_ROWS: usize = 2;

/// Rewrites every array of two or more JSON objects, at any depth, as
/// `{"cols": [...], "rows": [[...], ...]}` so field names are sent once
/// instead of once per row. With `hoist`, a field with the same value in
/// every row moves to `"common"` and leaves the table. Absent fields become
/// `null` cells.
pub fn tabulate(value: serde_json::Value, hoist: bool) -> serde_json::Value {
    use serde_json::{Map, Value};
    match value {
        Value::Array(items)
            if items.len() >= MIN_TABLE_ROWS && items.iter().all(Value::is_object) =>
        {
            let rows: Vec<Map<String, Value>> = items
                .into_iter()
                .filter_map(|item| match tabulate(item, hoist) {
                    Value::Object(map) => Some(map),
                    _ => None,
                })
                .collect();
            let mut cols: Vec<&String> = Vec::new();
            for row in &rows {
                for key in row.keys() {
                    if !cols.contains(&key) {
                        cols.push(key);
                    }
                }
            }
            let (common, varying): (Vec<&String>, Vec<&String>) =
                cols.into_iter().partition(|key| {
                    let first = rows[0].get(*key);
                    hoist && first.is_some() && rows.iter().all(|row| row.get(*key) == first)
                });
            let table_rows: Vec<Value> = rows
                .iter()
                .map(|row| {
                    Value::Array(
                        varying
                            .iter()
                            .map(|key| row.get(*key).cloned().unwrap_or(Value::Null))
                            .collect(),
                    )
                })
                .collect();
            let mut table = Map::new();
            if !common.is_empty() {
                let shared: Map<String, Value> = common
                    .iter()
                    .map(|key| ((*key).clone(), rows[0][key.as_str()].clone()))
                    .collect();
                table.insert("common".into(), Value::Object(shared));
            }
            table.insert(
                "cols".into(),
                Value::Array(
                    varying
                        .iter()
                        .map(|k| Value::String((*k).clone()))
                        .collect(),
                ),
            );
            table.insert("rows".into(), Value::Array(table_rows));
            Value::Object(table)
        }
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|v| tabulate(v, hoist)).collect())
        }
        Value::Object(map) => {
            let mut object: Map<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, tabulate(v, hoist)))
                .collect();
            flatten_rows_table(&mut object);
            Value::Object(object)
        }
        other => other,
    }
}

/// `{"anchor": .., "rows": {"cols": .., "rows": ..}}` becomes
/// `{"anchor": .., "cols": .., "rows": ..}`: a table under `rows` merges into
/// its parent, so every tool's table sits at the same depth. Left nested when
/// a table key would overwrite one of the parent's own fields.
fn flatten_rows_table(object: &mut serde_json::Map<String, serde_json::Value>) {
    let Some(serde_json::Value::Object(table)) = object.get("rows") else {
        return;
    };
    if !table.contains_key("cols") {
        return;
    }
    let collides = table
        .keys()
        .any(|key| key != "rows" && object.contains_key(key));
    if collides {
        return;
    }
    if let Some(serde_json::Value::Object(table)) = object.remove("rows") {
        object.extend(table);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_without_total_matches_existing_shape() {
        let v = envelope(
            "demo",
            serde_json::json!([1, 2]),
            vec!["w".into()],
            true,
            None,
        );
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 5);
        assert!(!obj.contains_key("total"));
        assert_eq!(obj["schema_version"], 1);
        assert_eq!(obj["project"], "demo");
        assert_eq!(obj["truncated"], true);
    }

    /// `total` appears, and only, when `Some` — the MCP-facing shape.
    #[test]
    fn envelope_with_total_adds_one_key() {
        let v = envelope("demo", serde_json::json!([]), vec![], false, Some(3));
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 6);
        assert_eq!(obj["total"], 3);
    }

    #[test]
    fn tabulate_hoists_shared_fields_and_fills_gaps() {
        let rows = serde_json::json!([
            {"name": "a", "kind": "calls", "line": 1},
            {"name": "b", "kind": "calls"},
        ]);
        assert_eq!(
            tabulate(rows, true),
            serde_json::json!({
                "common": {"kind": "calls"},
                "cols": ["line", "name"],
                "rows": [[1, "a"], [null, "b"]],
            })
        );
    }

    #[test]
    fn tabulate_leaves_single_rows_and_scalars_alone() {
        let value = serde_json::json!({"one": [{"a": 1}], "n": 3, "tags": ["x", "y"]});
        assert_eq!(tabulate(value.clone(), true), value);
    }

    #[test]
    fn tabulate_lifts_a_rows_table_into_its_parent() {
        let value = serde_json::json!({"anchor": "x", "rows": [{"a": 1}, {"a": 2}]});
        assert_eq!(
            tabulate(value, false),
            serde_json::json!({"anchor": "x", "cols": ["a"], "rows": [[1], [2]]})
        );
    }

    #[test]
    fn tabulate_without_hoist_keeps_every_column() {
        let rows = serde_json::json!([{"a": 1, "k": "x"}, {"a": 2, "k": "x"}]);
        assert_eq!(
            tabulate(rows, false),
            serde_json::json!({"cols": ["a", "k"], "rows": [[1, "x"], [2, "x"]]})
        );
    }
}
