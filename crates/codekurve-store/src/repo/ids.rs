//! Deterministic ids and content hashes. Every stored id derives from its
//! inputs, so a full reindex and an incremental batch assign the same id to
//! the same row.

/// Deterministic file storage id. A caller can precompute relationship
/// source and target ids with it before `reindex` runs. `reindex` uses this
/// same function internally, so the two never drift apart.
pub fn file_id(project_id: &str, relative_path: &str) -> String {
    hash_id("fil", &format!("{project_id}/{relative_path}"))
}

/// Stable symbol key: BLAKE3 over the language, path, kind, qualified name
/// and signature fingerprint. Byte offsets are excluded, so moving a symbol
/// without changing its signature keeps its key. The components are joined
/// with `\x1f` (unit separator), so a path containing `/` cannot shift a
/// boundary and forge another symbol's key.
///
/// `partial_ordinal` disambiguates the several C# `partial` fragments of one
/// type in one file. `None` leaves the hashed input byte-for-byte identical
/// to the five-component form, so keys stored before the ordinal existed
/// still match.
pub fn symbol_key(
    language: &str,
    relative_path: &str,
    kind: &str,
    qualified_name: &str,
    signature_fingerprint: &str,
    partial_ordinal: Option<u32>,
) -> String {
    let mut input = format!(
        "{language}\u{1f}{relative_path}\u{1f}{kind}\u{1f}{qualified_name}\u{1f}{signature_fingerprint}"
    );
    if let Some(ordinal) = partial_ordinal {
        input.push('\u{1f}');
        input.push_str(&ordinal.to_string());
    }
    blake3::hash(input.as_bytes()).to_hex().to_string()
}

/// Deterministic symbol storage id from a precomputed [`file_id`] and
/// [`symbol_key`].
pub fn symbol_id(file_id: &str, symbol_key: &str) -> String {
    hash_id("sym", &format!("{file_id}/{symbol_key}"))
}

/// Stable BLAKE3 hash of the config text.
pub fn config_hash(config_text: &str) -> String {
    blake3::hash(config_text.as_bytes()).to_hex().to_string()
}

/// BLAKE3 hash of a file's bytes, stored in `files.content_hash`.
pub fn content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Content-derived row id for a `relationships` or `unresolved_references`
/// row. The ordinal only disambiguates rows whose entire content tuple is
/// identical, such as the same call twice on one line. A positional index
/// would churn under per-batch persistence: the same logical row lands at a
/// different index in each batch.
pub(super) fn stable_id(
    prefix: &str,
    seen: &mut std::collections::HashMap<String, u32>,
    parts: &[&str],
) -> String {
    let base = parts.join("\u{1f}");
    let n = seen.entry(base.clone()).or_default();
    let id = hash_id(prefix, &format!("{base}\u{1f}{n}"));
    *n += 1;
    id
}

pub(super) fn hash_id(prefix: &str, input: &str) -> String {
    format!(
        "{prefix}-{}",
        &blake3::hash(input.as_bytes()).to_hex()[..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use codekurve_core::SymbolKind;

    use crate::repo::test_support::*;
    use crate::repo::*;

    /// that only shifts `start_byte` must not change an unaffected symbol's
    /// `symbol_key`.
    #[test]
    fn symbol_key_excludes_start_byte() {
        let mut conn = seed();
        let pid = project_id(&conn);
        let before: String = conn
            .query_row(
                "SELECT symbol_key FROM symbols WHERE name = 'MemberService'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        let files = vec![FileInput {
            relative_path: "src/member.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![
                symbol("MemberService", SymbolKind::Class, 500),
                symbol("findMember", SymbolKind::Function, 600),
            ],
        }];
        reindex(&mut conn, &pid, &files, &[], &[]).unwrap();

        let after: String = conn
            .query_row(
                "SELECT symbol_key FROM symbols WHERE name = 'MemberService'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(before, after);
    }

    /// `signature_fingerprint` is the 5th `symbol_key` component. A
    /// position-only reindex (blank-line-only edit, same pattern as
    /// `symbol_key_excludes_start_byte`) must not change the key; a
    /// signature edit (params/return type) must.
    #[test]
    fn symbol_key_changes_on_signature_edit() {
        let mut conn = seed();
        let pid = project_id(&conn);
        let before: String = conn
            .query_row(
                "SELECT symbol_key FROM symbols WHERE name = 'findMember'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        // Same signature (empty fingerprint), only position shifted.
        let files = vec![FileInput {
            relative_path: "src/member.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![
                symbol("MemberService", SymbolKind::Class, 0),
                symbol("findMember", SymbolKind::Function, 200),
            ],
        }];
        reindex(&mut conn, &pid, &files, &[], &[]).unwrap();
        let unchanged: String = conn
            .query_row(
                "SELECT symbol_key FROM symbols WHERE name = 'findMember'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(before, unchanged, "blank-line-only edit must not re-key");

        // Signature changed (e.g. a parameter added).
        let mut resigned = symbol("findMember", SymbolKind::Function, 200);
        resigned.signature_fingerprint = "\u{1f}(id: string)\u{1f}void".to_string();
        let files = vec![FileInput {
            relative_path: "src/member.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![symbol("MemberService", SymbolKind::Class, 0), resigned],
        }];
        reindex(&mut conn, &pid, &files, &[], &[]).unwrap();
        let after: String = conn
            .query_row(
                "SELECT symbol_key FROM symbols WHERE name = 'findMember'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_ne!(before, after, "signature edit must re-key");
    }

    /// sixth parameter was added and must never change.
    #[test]
    fn symbol_key_none_matches_pre_migration_golden_hash() {
        let key = symbol_key(
            "typescript",
            "src/member.ts",
            "class",
            "src/member.ts::MemberService",
            "",
            None,
        );
        assert_eq!(
            key,
            "8be6b5b411dfdc32b2948f30e91dab5251ad60480b1cd3cddf250f5c1d4470af"
        );
    }

    /// the hash, and `None` must differ from every `Some(_)` variant.
    #[test]
    fn symbol_key_partial_ordinal_disambiguates() {
        let base = (
            "csharp",
            "src/Widget.cs",
            "class",
            "src/Widget.cs::Widget",
            "",
        );
        let none = symbol_key(base.0, base.1, base.2, base.3, base.4, None);
        let some_0 = symbol_key(base.0, base.1, base.2, base.3, base.4, Some(0));
        let some_1 = symbol_key(base.0, base.1, base.2, base.3, base.4, Some(1));
        assert_ne!(none, some_0);
        assert_ne!(none, some_1);
        assert_ne!(some_0, some_1);
    }

    /// across repeated calls) and correctly shaped (32 lowercase hex chars,
    /// prefixed) — `hash_id`/`config_hash`/`content_hash` all funnel through
    /// `blake3::hash`, so `file_id` is enough to pin the shared behavior.
    #[test]
    fn blake3_ids_are_stable() {
        let a = file_id("prj-1", "src/member.ts");
        let b = file_id("prj-1", "src/member.ts");
        assert_eq!(a, b);
        assert!(a.starts_with("fil-"));
        let hex = &a["fil-".len()..];
        assert_eq!(hex.len(), 32);
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()));

        // Different input must not collide with the fixture above.
        let c = file_id("prj-1", "src/other.ts");
        assert_ne!(a, c);
    }

    /// `config_hash`/`content_hash` are likewise stable and non-empty.
    #[test]
    fn config_and_content_hash_are_stable() {
        assert_eq!(config_hash("hello"), config_hash("hello"));
        assert_ne!(config_hash("hello"), config_hash("world"));
        assert_eq!(content_hash(b"hello"), content_hash(b"hello"));
        assert_ne!(content_hash(b"hello"), content_hash(b"world"));
        assert_eq!(content_hash(b"hello").len(), 64); // full BLAKE3 hex digest
    }
}
