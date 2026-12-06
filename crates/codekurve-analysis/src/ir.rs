//! Per-file intermediate representation produced by `extract::analyze`,
//! consumed by whole-project resolution before it is persisted.

use codekurve_core::{
    Confidence, FrameworkRole, LanguageId, Provenance, RelationshipKind, SourceSpan, SymbolKind,
    Visibility,
};

/// One file's extracted symbols/relationships, pre-resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct FileAnalysis {
    pub file: String,
    /// The language this file was parsed as —
    /// feeds `resolve.rs`'s per-language `kind_matches` dispatch).
    pub language: LanguageId,
    pub symbols: Vec<ExtractedSymbol>,
    pub relationships: Vec<ExtractedRelationship>,
    pub unresolved: Vec<UnresolvedReference>,
    pub diagnostics: Vec<String>,
}

/// Leading text of the diagnostic an analyzer leaves on a file whose syntax
/// tree was too deep to walk (see `languages::MAX_SYNTAX_DEPTH`).
pub const TOO_DEEP_DIAGNOSTIC: &str = "skipped: syntax nesting deeper than";

impl FileAnalysis {
    /// Whether extraction skipped this file for nesting depth. Its analysis
    /// is empty; the file is still recorded (with its hash), so it is not
    /// retried until it changes.
    pub fn skipped_too_deep(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.starts_with(TOO_DEEP_DIAGNOSTIC))
    }
}

/// A symbol extracted from one file, keyed locally until pass 2 assigns it a
/// stable storage identity.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedSymbol {
    pub local_key: String,
    pub name: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub language: LanguageId,
    pub span: SourceSpan,
    pub parent: Option<String>,
    pub is_exported: bool,
    /// Whitespace-normalized `type_parameters`/`parameters`/`return_type`
    /// declaration text, `\x1f`-joined; empty for kinds with no call
    /// signature (class/interface). Feeds `symbol_key`'s 5th tuple element
    ///.
    pub signature_fingerprint: String,
    /// Language-neutral access modifier. Every
    /// existing TypeScript construction site sets `Visibility::Default`.
    pub visibility: Visibility,
    /// C# `partial` declaration. `false` for every TypeScript symbol.
    pub is_partial: bool,
    /// C# `record`/`record struct`. `false` for every TypeScript symbol.
    pub is_record: bool,
    /// Disambiguates multiple `partial` fragments of the same type in one
    /// file for `symbol_key`. `None` for every TypeScript symbol.
    pub partial_ordinal: Option<u32>,
    /// Framework-level role tags, set by `frameworks::recognize`
    /// after `analyzer.analyze()` returns. Every
    /// per-language analyzer construction site sets this to `vec![]`.
    pub roles: Vec<FrameworkRole>,
}

/// A relationship edge extracted from one file, before its target is
/// resolved against the whole-project symbol table.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedRelationship {
    pub source_local_key: String,
    pub target: EdgeTarget,
    pub kind: RelationshipKind,
    pub span: SourceSpan,
    pub provenance: Provenance,
    pub confidence: Confidence,
    pub reason: Option<String>,
    /// For a call `x.Method()`, what the file says about `x`. Resolution
    /// prefers candidates declared on that type over every same-named method
    /// in the project.
    pub receiver: Option<Receiver>,
}

/// What a call's receiver says about the type its method is looked up on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receiver {
    /// `x` has this declared type in the file (a field, property, parameter
    /// or local). A method found only on another type is a guess.
    Declared(String),
    /// `X` is a capitalized name the file does not declare: most likely a
    /// type, for a static call (`Logger.Log()`), but possibly an inherited
    /// member. It narrows candidates and never lowers a match.
    Named(String),
}

impl Receiver {
    /// The type name the receiver points at.
    pub fn type_name(&self) -> &str {
        match self {
            Self::Declared(name) | Self::Named(name) => name,
        }
    }
}

/// Where a relationship edge points, before/after resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdgeTarget {
    /// Another symbol in the same file, by its local key.
    Local(String),
    /// A symbol in another file, resolved by relative path + qualified name.
    Global {
        file: String,
        qualified_name: String,
    },
    /// A package outside the project (e.g. `node_modules`), never indexed.
    External(String),
    /// Could not be resolved to any of the above; carries the raw text.
    Unresolved(String),
}

/// A reference/import with zero resolution candidates or insufficient
/// context. Never dropped
/// silently.
#[derive(Debug, Clone, PartialEq)]
pub struct UnresolvedReference {
    pub source_local_key: String,
    pub relationship_kind: RelationshipKind,
    pub target_text: String,
    pub context: Option<String>,
    pub candidate_count: usize,
    pub reason: String,
    pub confidence: Confidence,
}
