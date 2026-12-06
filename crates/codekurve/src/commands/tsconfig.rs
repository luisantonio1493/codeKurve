//! Reads the `compilerOptions.paths` aliases from `tsconfig.json`.

use std::fs;
use std::path::Path;

use codekurve_analysis::resolve::TsconfigAliases;

/// Minimal `tsconfig.json` `compilerOptions.paths` loader. It accepts a
/// single-`*`-prefix pattern mapped to the first array entry, with no
/// `baseUrl` chains and no full JSON parser. An absent file, a missing `paths`
/// or anything outside this narrow shape yields an empty map rather than
/// failing the index.
pub(super) fn load_tsconfig_aliases(root: &Path) -> TsconfigAliases {
    let mut aliases = TsconfigAliases::new();
    let Ok(text) = fs::read_to_string(root.join("tsconfig.json")) else {
        return aliases;
    };
    let Some(paths_idx) = text.find("\"paths\"") else {
        return aliases;
    };
    let Some(rel_start) = text[paths_idx..].find('{') else {
        return aliases;
    };
    let body_start = paths_idx + rel_start + 1;
    let Some(rel_end) = text[body_start..].find('}') else {
        return aliases;
    };
    let body = &text[body_start..body_start + rel_end];

    for entry in split_top_level_commas(body) {
        let Some((key_part, value_part)) = entry.split_once(':') else {
            continue;
        };
        let (Some(pattern), Some(replacement)) =
            (extract_string(key_part), extract_string(value_part))
        else {
            continue;
        };
        aliases.insert(pattern, replacement);
    }
    aliases
}

/// Splits `body` on commas that sit outside both string literals and `[...]`
/// arrays — good enough for a flat `"pattern": ["replacement", ...]` object,
/// which is all `compilerOptions.paths` ever contains.
fn split_top_level_commas(body: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut start = 0usize;
    let bytes = body.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'"' if i == 0 || bytes[i - 1] != b'\\' => in_str = !in_str,
            b'[' if !in_str => depth += 1,
            b']' if !in_str => depth -= 1,
            b',' if !in_str && depth == 0 => {
                parts.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = body[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

/// The first quoted substring in `s`, e.g. `extract_string(r#"["src/*"]"#)`
/// -> `Some("src/*")`.
fn extract_string(s: &str) -> Option<String> {
    let start = s.find('"')?;
    let rest = &s[start + 1..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}
