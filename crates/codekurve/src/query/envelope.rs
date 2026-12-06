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

/// The MCP response envelope (`schema_version` 2): like [`envelope`] but
/// `warnings` is omitted when empty and `total` when `None`. The CLI's
/// `--json` keeps the version-1 [`envelope`].
pub fn mcp_envelope(
    project: &str,
    result: serde_json::Value,
    warnings: Vec<String>,
    truncated: bool,
    total: Option<usize>,
) -> serde_json::Value {
    let mut envelope = serde_json::json!({
        "schema_version": 2,
        "project": project,
        "result": prune_nulls_deep(result),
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
}
