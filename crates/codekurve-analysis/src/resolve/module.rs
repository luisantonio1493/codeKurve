//! Module-specifier resolution: which project file, if any, an import or
//! re-export specifier names.

use std::collections::{HashMap, HashSet};

/// Minimal `tsconfig.json` `compilerOptions.paths` alias map: prefix (with a
/// single trailing `*`, or an exact literal) to replacement prefix. Only
/// the narrow form is supported: no `baseUrl` chains, no mid-segment
/// wildcards.
pub type TsconfigAliases = HashMap<String, String>;

/// Where a relative or aliased import specifier resolved to.
pub(super) enum ModuleResolution {
    Project(String),
    External(String),
    Unresolved,
}

/// Relative path, then exact file, implicit `.ts/.tsx/.js/.jsx`, `index.*`,
/// tsconfig alias, and finally an external package (never indexed).
pub(super) fn resolve_module(
    importer: &str,
    specifier: &str,
    known_files: &HashSet<String>,
    aliases: &TsconfigAliases,
) -> ModuleResolution {
    let candidate = if specifier.starts_with("./") || specifier.starts_with("../") {
        Some(join_relative(importer, specifier))
    } else {
        apply_alias(specifier, aliases)
    };
    match candidate {
        Some(candidate) => find_file(&candidate, known_files)
            .map_or(ModuleResolution::Unresolved, ModuleResolution::Project),
        None => ModuleResolution::External(specifier.to_string()),
    }
}

/// Joins a relative specifier against the importer's directory, resolving
/// `.` and `..` segments. Relative paths in the IR are always `/`-separated,
/// so this is a plain string operation rather than `std::path::Path`, which
/// depends on the platform separator.
fn join_relative(importer: &str, specifier: &str) -> String {
    let mut parts: Vec<&str> = importer
        .rsplit_once('/')
        .map(|(dir, _)| dir.split('/').collect())
        .unwrap_or_default();
    for seg in specifier.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// Tries `base` as-is, then with each implicit extension, then as an
/// `index.*` directory entry.
fn find_file(base: &str, known_files: &HashSet<String>) -> Option<String> {
    if known_files.contains(base) {
        return Some(base.to_string());
    }
    for ext in [".ts", ".tsx", ".js", ".jsx"] {
        let candidate = format!("{base}{ext}");
        if known_files.contains(&candidate) {
            return Some(candidate);
        }
    }
    for index in ["index.ts", "index.tsx", "index.js", "index.jsx"] {
        let candidate = if base.is_empty() {
            index.to_string()
        } else {
            format!("{base}/{index}")
        };
        if known_files.contains(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Maps `specifier` through the tsconfig aliases. An exact match always wins;
/// among wildcard patterns the longest matching prefix wins, as in TypeScript,
/// never whichever the map happens to iterate first.
fn apply_alias(specifier: &str, aliases: &TsconfigAliases) -> Option<String> {
    if let Some(replacement) = aliases.get(specifier) {
        return Some(replacement.clone());
    }
    aliases
        .iter()
        .filter_map(|(pattern, replacement)| {
            let prefix = pattern.strip_suffix('*')?;
            let rest = specifier.strip_prefix(prefix)?;
            Some((prefix.len(), replacement, rest))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)))
        .map(|(_, replacement, rest)| {
            let repl_prefix = replacement.strip_suffix('*').unwrap_or(replacement);
            format!("{repl_prefix}{rest}")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §20.2 relative-path resolution, exercised through `resolve_module`
    /// directly: implicit extension, then `index.*` directory resolution.
    #[test]
    fn relative_import_resolves_implicit_extension_and_index() {
        let known: HashSet<String> = ["src/app.ts", "src/utils.ts", "src/ui/index.ts"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let aliases = TsconfigAliases::new();

        let utils = resolve_module("src/app.ts", "./utils", &known, &aliases);
        assert!(matches!(utils, ModuleResolution::Project(p) if p == "src/utils.ts"));

        let ui = resolve_module("src/app.ts", "./ui", &known, &aliases);
        assert!(matches!(ui, ModuleResolution::Project(p) if p == "src/ui/index.ts"));
    }

    /// A relative specifier that matches no project file (spec
    /// scenario-adjacent to "Zero-candidate import").
    #[test]
    fn relative_import_to_missing_file_is_unresolved() {
        let known: HashSet<String> = ["src/app.ts".to_string()].into_iter().collect();
        let result = resolve_module(
            "src/app.ts",
            "./nonexistent",
            &known,
            &TsconfigAliases::new(),
        );
        assert!(matches!(result, ModuleResolution::Unresolved));
    }

    /// A single-`*`-prefix tsconfig alias resolves like a relative import.
    #[test]
    fn tsconfig_alias_resolves_to_project_file() {
        let known: HashSet<String> = ["src/main.ts", "src/utils.ts"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let mut aliases = TsconfigAliases::new();
        aliases.insert("@app/*".to_string(), "src/*".to_string());

        let result = resolve_module("src/main.ts", "@app/utils", &known, &aliases);
        assert!(matches!(result, ModuleResolution::Project(p) if p == "src/utils.ts"));
    }

    /// A bare package specifier resolves to an external node (spec
    /// "External package import"), never a project/unresolved outcome.
    #[test]
    fn bare_specifier_resolves_external() {
        let known: HashSet<String> = ["src/main.ts".to_string()].into_iter().collect();
        let result = resolve_module("src/main.ts", "zod", &known, &TsconfigAliases::new());
        assert!(matches!(result, ModuleResolution::External(pkg) if pkg == "zod"));
    }

    /// IDX-2: overlapping alias patterns resolve by longest prefix, never by
    /// `HashMap` iteration order.
    #[test]
    fn overlapping_aliases_resolve_by_longest_prefix() {
        for _ in 0..64 {
            let aliases: TsconfigAliases = [
                ("@app/*".to_string(), "src/*".to_string()),
                ("@app/core/*".to_string(), "src/core/*".to_string()),
                (
                    "@app/core/special".to_string(),
                    "src/special.ts".to_string(),
                ),
            ]
            .into_iter()
            .collect();
            assert_eq!(
                apply_alias("@app/core/x", &aliases).as_deref(),
                Some("src/core/x")
            );
            assert_eq!(
                apply_alias("@app/other", &aliases).as_deref(),
                Some("src/other")
            );
            assert_eq!(
                apply_alias("@app/core/special", &aliases).as_deref(),
                Some("src/special.ts")
            );
        }
    }
}
