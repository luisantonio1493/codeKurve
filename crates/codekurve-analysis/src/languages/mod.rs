//! Language analyzers: the trait every per-language analyzer implements, the
//! static dispatch from a `LanguageId` to its analyzer, and the same-file
//! target resolution shared by all of them.

pub mod csharp;
mod parse;
pub mod typescript;

pub use parse::MAX_SYNTAX_DEPTH;
#[cfg(test)]
pub(crate) use parse::PARSE_CALLS;
pub(crate) use parse::{parse_tree, syntax_depth_exceeds, too_deep};

/// Production code of every analyzer source file under `languages/`, as
/// `(path, code)` pairs. Comments, test files and `#[cfg(test)] mod tests`
/// blocks are removed, so a check over the result covers only the logic that
/// ships.
#[cfg(test)]
pub(crate) fn production_sources() -> Vec<(String, String)> {
    fn visit(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        let entries = std::fs::read_dir(dir).expect("read the languages source directory");
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                visit(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|n| n != "tests.rs")
            {
                let source = std::fs::read_to_string(&path).expect("read an analyzer source file");
                out.push((path.display().to_string(), production_code(&source)));
            }
        }
    }
    let mut out = Vec::new();
    visit(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/languages"),
        &mut out,
    );
    out
}

#[cfg(test)]
fn production_code(source: &str) -> String {
    let mut lines = Vec::new();
    let mut iter = source.lines().peekable();
    while let Some(line) = iter.next() {
        if line.trim() == "#[cfg(test)]"
            && iter
                .peek()
                .is_some_and(|next| next.starts_with("mod tests {"))
        {
            break;
        }
        lines.push(line.split("//").next().unwrap_or("").to_string());
    }
    lines.join("\n")
}

use std::collections::HashMap;

use tree_sitter::Tree;

use codekurve_core::error::Result;
use codekurve_core::{
    Confidence, LanguageId, Provenance, RelationshipKind, SourceSpan, SymbolKind,
};

use crate::extract::NO_SAME_FILE_MATCH_REASON;
use crate::ir::{EdgeTarget, ExtractedRelationship, ExtractedSymbol, FileAnalysis, Receiver};

/// What every language analyzer must provide to plug into `extract::analyze`
/// dispatch and `resolve`'s kind-compatibility check. Three methods, fixed:
/// a fourth needs a real language need, not speculative width.
pub trait LanguageAnalyzer {
    fn language(&self) -> LanguageId;
    /// `tree` is the file's parse, produced once by `parse_tree`.
    fn analyze(&self, source: &str, tree: &Tree, relative_path: &str) -> Result<FileAnalysis>;
    fn kind_matches(&self, rel: RelationshipKind, sym: SymbolKind) -> bool;
}

/// `&'static dyn` lookup over a fixed set of static instances: no registry,
/// no allocation.
pub fn analyzer_for(language: LanguageId) -> &'static dyn LanguageAnalyzer {
    match language {
        LanguageId::TypeScript => &typescript::TS,
        LanguageId::JavaScript => &typescript::JS,
        LanguageId::CSharp => &csharp::CS,
    }
}

/// TypeScript and JavaScript resolve together. C# is its own resolution
/// domain, so a cross-language name collision never produces an edge.
pub fn same_resolution_domain(a: LanguageId, b: LanguageId) -> bool {
    use LanguageId::*;
    matches!(
        (a, b),
        (TypeScript | JavaScript, TypeScript | JavaScript) | (CSharp, CSharp)
    )
}

/// Framework-level kinds (`Injects`, `RegisteredAs`, `HandlesRoute`,
/// `Triggers`, `PersistsTo`) are answered by `frameworks::kind_matches`
/// before falling through to the analyzer's own table. A framework edge is
/// therefore never silently accepted or rejected by a per-language table that
/// has never heard of it.
pub(crate) fn kind_matches(
    analyzer: &dyn LanguageAnalyzer,
    rel: RelationshipKind,
    sym: SymbolKind,
) -> bool {
    crate::frameworks::kind_matches(rel, sym).unwrap_or_else(|| analyzer.kind_matches(rel, sym))
}

/// Reason text for a C# base-list entry. Base-list edges are always emitted
/// `Unresolved` with this reason, never routed through `resolve_pending`.
/// Resolution reclassifies them to `Inherits`/`Implements` from the resolved
/// candidate's own `SymbolKind`.
pub(crate) const BASE_LIST_REASON: &str = "c# base list entry";

/// Reason text for a C# property or field declared type. Same
/// `Unresolved` plus reason shape as [`BASE_LIST_REASON`], resolved through the
/// same base-entry path, since both name a type the declaring type references.
pub(crate) const PROPERTY_TYPE_REASON: &str = "c# property/field declared type";

/// A heritage, call or construct target discovered while walking, deferred
/// until the whole file's symbols are known, since both may be forward
/// references.
pub(crate) struct PendingRel {
    pub(crate) source_key: String,
    pub(crate) kind: RelationshipKind,
    pub(crate) target_name: String,
    pub(crate) span: SourceSpan,
    /// See [`ExtractedRelationship::receiver`].
    pub(crate) receiver: Option<Receiver>,
}

#[cfg(test)]
thread_local! {
    /// Test-only: symbol candidates `resolve_pending` examined on this thread.
    pub(crate) static RESOLVE_CANDIDATE_CHECKS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// Resolves every deferred target against the file's full symbol list. A
/// same-file name and kind match becomes `EdgeTarget::Local`. Zero matches
/// become `EdgeTarget::Unresolved(text)`, never dropped. Multiple matches emit
/// one Low-confidence edge per candidate rather than silently picking one.
/// `kind_matches` dispatches through `analyzer`, so a language never inherits
/// another language's rules.
pub(crate) fn resolve_pending(
    symbols: &[ExtractedSymbol],
    pending: Vec<PendingRel>,
    out: &mut Vec<ExtractedRelationship>,
    analyzer: &dyn LanguageAnalyzer,
) {
    // One name to symbols map per file, built in symbol order so each bucket
    // keeps the candidate order a full scan would produce.
    let mut by_name: HashMap<&str, Vec<&ExtractedSymbol>> = HashMap::new();
    for symbol in symbols {
        by_name
            .entry(symbol.name.as_str())
            .or_default()
            .push(symbol);
    }
    for rel in pending {
        let candidates: &[&ExtractedSymbol] = by_name
            .get(rel.target_name.as_str())
            .map_or(&[], Vec::as_slice);
        let matches: Vec<&ExtractedSymbol> = candidates
            .iter()
            .copied()
            .filter(|s| {
                #[cfg(test)]
                RESOLVE_CANDIDATE_CHECKS.with(|c| c.set(c.get() + 1));
                kind_matches(analyzer, rel.kind, s.kind)
            })
            .collect();
        // A same-file candidate on another type than a declared receiver is
        // not this call's target: `systemConfig.Get()` inside a class that has
        // its own `Get` goes to project resolution instead. A merely named
        // receiver only narrows.
        let matches = match &rel.receiver {
            Some(Receiver::Declared(ty)) => on_type(matches, ty, |s| s.qualified_name.as_str()),
            Some(Receiver::Named(ty)) => {
                let on_named = on_type(matches.clone(), ty, |s| s.qualified_name.as_str());
                if on_named.is_empty() {
                    matches
                } else {
                    on_named
                }
            }
            None => matches,
        };
        match matches.as_slice() {
            [] => out.push(ExtractedRelationship {
                receiver: rel.receiver,
                source_local_key: rel.source_key,
                target: EdgeTarget::Unresolved(rel.target_name),
                kind: rel.kind,
                span: rel.span,
                provenance: Provenance::Extracted,
                confidence: Confidence::Unresolved,
                reason: Some(NO_SAME_FILE_MATCH_REASON.to_string()),
            }),
            [only] => out.push(ExtractedRelationship {
                receiver: None,
                source_local_key: rel.source_key,
                target: EdgeTarget::Local(only.local_key.clone()),
                kind: rel.kind,
                span: rel.span,
                provenance: Provenance::Extracted,
                confidence: Confidence::Exact,
                reason: None,
            }),
            many => {
                for candidate in many {
                    out.push(ExtractedRelationship {
                        receiver: None,
                        source_local_key: rel.source_key.clone(),
                        target: EdgeTarget::Local(candidate.local_key.clone()),
                        kind: rel.kind,
                        span: rel.span,
                        provenance: Provenance::Extracted,
                        confidence: Confidence::Low,
                        reason: Some("ambiguous: multiple same-file candidates".to_string()),
                    });
                }
            }
        }
    }
}

/// How a call's candidates relate to its receiver type.
pub(crate) enum ReceiverMatch<'a, T> {
    /// No receiver type known: every candidate, as before.
    Unknown(Vec<&'a T>),
    /// The candidates declared on the receiver type.
    OnReceiver(Vec<&'a T>),
    /// The receiver type is declared but declares none of them (an
    /// inherited method, a type outside the project): the by-name
    /// candidates, which are guesses whatever their number.
    Elsewhere(Vec<&'a T>),
}

/// Splits `candidates` by `receiver`. A known receiver type picks `B.Run` out
/// of every `Run` in the project. A named receiver that matches no candidate
/// leaves them as if no receiver were known.
pub(crate) fn match_receiver<'a, T>(
    candidates: Vec<&'a T>,
    receiver: Option<&Receiver>,
    qualified_name: impl Fn(&T) -> &str,
) -> ReceiverMatch<'a, T> {
    let Some(receiver) = receiver else {
        return ReceiverMatch::Unknown(candidates);
    };
    let on_receiver = on_type(candidates.clone(), receiver.type_name(), &qualified_name);
    match receiver {
        _ if !on_receiver.is_empty() => ReceiverMatch::OnReceiver(on_receiver),
        Receiver::Declared(_) => ReceiverMatch::Elsewhere(candidates),
        Receiver::Named(_) => ReceiverMatch::Unknown(candidates),
    }
}

/// The namespace a type member's `qualified_name` (`path::Ns.Type.member`)
/// sits in: `Ns`. Empty for a type in the global namespace.
pub(crate) fn member_namespace(qualified_name: &str) -> &str {
    let local = qualified_name.rsplit("::").next().unwrap_or(qualified_name);
    let mut cut = local;
    for _ in 0..2 {
        cut = cut.rsplit_once('.').map_or("", |(head, _)| head);
    }
    cut
}

/// The candidates declared on a type named `type_name`.
fn on_type<'a, T>(
    candidates: Vec<&'a T>,
    type_name: &str,
    qualified_name: impl Fn(&T) -> &str,
) -> Vec<&'a T> {
    candidates
        .into_iter()
        .filter(|c| declared_on(qualified_name(c), type_name))
        .collect()
}

/// True when `qualified_name` (`path::Ns.Type.member`) is a member of a type
/// named `type_name`.
fn declared_on(qualified_name: &str, type_name: &str) -> bool {
    let local = qualified_name.rsplit("::").next().unwrap_or(qualified_name);
    let mut segments = local.rsplit('.');
    segments.next();
    segments.next() == Some(type_name)
}

/// Pushes an `Extracted`/`Unresolved` relationship. This is the shared shape
/// for import and export edges whose target is not a same-file symbol: a
/// module specifier, or an anonymous default export placeholder.
pub(crate) fn push_unresolved_edge(
    out: &mut Vec<ExtractedRelationship>,
    source_key: &str,
    kind: RelationshipKind,
    target_text: &str,
    span: SourceSpan,
    reason: Option<String>,
) {
    out.push(ExtractedRelationship {
        receiver: None,
        source_local_key: source_key.to_string(),
        target: EdgeTarget::Unresolved(target_text.to_string()),
        kind,
        span,
        provenance: Provenance::Extracted,
        confidence: Confidence::Unresolved,
        reason,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_RELATIONSHIP_KINDS: [RelationshipKind; 14] = [
        RelationshipKind::Defines,
        RelationshipKind::Contains,
        RelationshipKind::Imports,
        RelationshipKind::Exports,
        RelationshipKind::References,
        RelationshipKind::Calls,
        RelationshipKind::Constructs,
        RelationshipKind::Inherits,
        RelationshipKind::Implements,
        RelationshipKind::Overrides,
        RelationshipKind::UsesType,
        RelationshipKind::Reads,
        RelationshipKind::Writes,
        RelationshipKind::Decorates,
    ];

    const ALL_SYMBOL_KINDS: [SymbolKind; 16] = [
        SymbolKind::Module,
        SymbolKind::Namespace,
        SymbolKind::Class,
        SymbolKind::Interface,
        SymbolKind::Struct,
        SymbolKind::Enum,
        SymbolKind::Function,
        SymbolKind::Method,
        SymbolKind::Constructor,
        SymbolKind::Property,
        SymbolKind::Field,
        SymbolKind::Variable,
        SymbolKind::Parameter,
        SymbolKind::TypeAlias,
        SymbolKind::Import,
        SymbolKind::Export,
    ];

    /// The pre-refactor `extract::kind_matches` table, hardcoded here as the
    /// expectation matrix — `TypeScriptAnalyzer
    /// ::kind_matches` must be byte-for-byte the same answers, ).
    fn pre_refactor_kind_matches(rel_kind: RelationshipKind, sym_kind: SymbolKind) -> bool {
        match rel_kind {
            RelationshipKind::Constructs => sym_kind == SymbolKind::Class,
            RelationshipKind::Calls => matches!(
                sym_kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
            ),
            RelationshipKind::Inherits | RelationshipKind::Implements => {
                matches!(sym_kind, SymbolKind::Class | SymbolKind::Interface)
            }
            RelationshipKind::References => {
                matches!(
                    sym_kind,
                    SymbolKind::Class | SymbolKind::Interface | SymbolKind::TypeAlias
                )
            }
            RelationshipKind::Exports => {
                matches!(
                    sym_kind,
                    SymbolKind::Class | SymbolKind::Function | SymbolKind::Interface
                )
            }
            _ => true,
        }
    }

    /// exhaustive `(RelationshipKind, SymbolKind)` sweep — every
    /// combination answers identically to the pre-refactor table for both
    /// the TS and JS static instances.
    #[test]
    fn typescript_analyzer_kind_matches_matches_pre_refactor_table() {
        for analyzer in [
            analyzer_for(LanguageId::TypeScript),
            analyzer_for(LanguageId::JavaScript),
        ] {
            for &rel_kind in &ALL_RELATIONSHIP_KINDS {
                for &sym_kind in &ALL_SYMBOL_KINDS {
                    assert_eq!(
                        analyzer.kind_matches(rel_kind, sym_kind),
                        pre_refactor_kind_matches(rel_kind, sym_kind),
                        "mismatch for ({rel_kind:?}, {sym_kind:?})"
                    );
                }
            }
        }
    }

    /// `same_resolution_domain` table test.
    #[test]
    fn same_resolution_domain_table() {
        use LanguageId::*;
        assert!(same_resolution_domain(TypeScript, JavaScript));
        assert!(same_resolution_domain(JavaScript, TypeScript));
        assert!(same_resolution_domain(TypeScript, TypeScript));
        assert!(same_resolution_domain(JavaScript, JavaScript));
        assert!(same_resolution_domain(CSharp, CSharp));
        assert!(!same_resolution_domain(CSharp, TypeScript));
        assert!(!same_resolution_domain(TypeScript, CSharp));
        assert!(!same_resolution_domain(CSharp, JavaScript));
    }

    fn fixture_symbol(key: &str, name: &str, kind: SymbolKind) -> ExtractedSymbol {
        ExtractedSymbol {
            local_key: key.to_string(),
            name: name.to_string(),
            qualified_name: key.to_string(),
            kind,
            language: LanguageId::TypeScript,
            span: SourceSpan {
                start_byte: 0,
                end_byte: 0,
                start_line: 0,
                start_column: 0,
                end_line: 0,
                end_column: 0,
            },
            parent: None,
            is_exported: false,
            signature_fingerprint: String::new(),
            visibility: codekurve_core::Visibility::Default,
            is_partial: false,
            is_record: false,
            partial_ordinal: None,
            roles: Vec::new(),
        }
    }

    fn fixture_pending(source: &str, kind: RelationshipKind, target: &str) -> PendingRel {
        PendingRel {
            receiver: None,
            source_key: source.to_string(),
            kind,
            target_name: target.to_string(),
            span: SourceSpan {
                start_byte: 0,
                end_byte: 0,
                start_line: 0,
                start_column: 0,
                end_line: 0,
                end_column: 0,
            },
        }
    }

    /// Several same-named symbols (mixed kinds), an unknown name and repeated
    /// names, shared by the guard and the candidate-count test.
    fn same_name_fixture() -> (Vec<ExtractedSymbol>, Vec<PendingRel>) {
        let symbols = vec![
            fixture_symbol("k1", "Helper", SymbolKind::Class),
            fixture_symbol("k2", "Helper", SymbolKind::Function),
            fixture_symbol("k3", "Helper", SymbolKind::Class),
            fixture_symbol("k4", "Make", SymbolKind::Function),
            fixture_symbol("k5", "Make", SymbolKind::Method),
            fixture_symbol("k6", "Other", SymbolKind::Class),
        ];
        let pending = vec![
            fixture_pending("src1", RelationshipKind::Inherits, "Helper"),
            fixture_pending("src2", RelationshipKind::Calls, "Make"),
            fixture_pending("src3", RelationshipKind::Constructs, "Helper"),
            fixture_pending("src4", RelationshipKind::Calls, "Missing"),
            fixture_pending("src5", RelationshipKind::Calls, "Other"),
            fixture_pending("src6", RelationshipKind::Inherits, "Helper"),
        ];
        (symbols, pending)
    }

    /// equivalence guard: several same-named symbols (mixed kinds),
    /// unknown names and repeated names, pinned on the pre-change scan.
    #[test]
    fn resolve_pending_same_name_fixture_output_is_pinned() {
        let (symbols, pending) = same_name_fixture();
        let mut out = Vec::new();
        resolve_pending(
            &symbols,
            pending,
            &mut out,
            analyzer_for(LanguageId::TypeScript),
        );
        let lines: Vec<String> = out
            .iter()
            .map(|r| {
                format!(
                    "{} {:?} {:?} {:?} {:?}",
                    r.source_local_key, r.target, r.kind, r.confidence, r.reason
                )
            })
            .collect();
        let expected: Vec<&str> = vec![
            r#"src1 Local("k1") Inherits Low Some("ambiguous: multiple same-file candidates")"#,
            r#"src1 Local("k3") Inherits Low Some("ambiguous: multiple same-file candidates")"#,
            r#"src2 Local("k4") Calls Low Some("ambiguous: multiple same-file candidates")"#,
            r#"src2 Local("k5") Calls Low Some("ambiguous: multiple same-file candidates")"#,
            r#"src3 Local("k1") Constructs Low Some("ambiguous: multiple same-file candidates")"#,
            r#"src3 Local("k3") Constructs Low Some("ambiguous: multiple same-file candidates")"#,
            r#"src4 Unresolved("Missing") Calls Unresolved Some("no matching same-file symbol")"#,
            r#"src5 Unresolved("Other") Calls Unresolved Some("no matching same-file symbol")"#,
            r#"src6 Local("k1") Inherits Low Some("ambiguous: multiple same-file candidates")"#,
            r#"src6 Local("k3") Inherits Low Some("ambiguous: multiple same-file candidates")"#,
        ];
        assert_eq!(lines, expected);
    }

    /// work guard: each pending target is compared only with symbols
    /// of its own name (Helper 3x3, Make 2, Missing 0, Other 1 = 12 checks).
    #[test]
    fn resolve_pending_checks_only_same_name_candidates() {
        let (symbols, pending) = same_name_fixture();
        RESOLVE_CANDIDATE_CHECKS.with(|c| c.set(0));
        let mut out = Vec::new();
        resolve_pending(
            &symbols,
            pending,
            &mut out,
            analyzer_for(LanguageId::TypeScript),
        );
        assert_eq!(RESOLVE_CANDIDATE_CHECKS.with(|c| c.get()), 12);
    }
}
