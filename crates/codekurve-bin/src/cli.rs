//! Minimal hand-rolled argument parsing. No `clap` while the surface is this
//! small.

use std::path::PathBuf;

/// Parsed positional arguments and flags. Most commands only read
/// `positionals`/`root`; the graph-query commands additionally read
/// `min_confidence`/`json`/`symbol_id`/`symbol_name`/`limit`/`offset`,
/// `trace`/`impact` also read `depth`, and `watch` reads `debounce_ms`.
pub struct Args {
    pub positionals: Vec<String>,
    pub root: PathBuf,
    pub depth: Option<u32>,
    pub min_confidence: Option<String>,
    pub json: bool,
    pub symbol_id: Option<String>,
    pub symbol_name: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub debounce_ms: Option<u64>,
    pub client: Option<String>,
    pub yes: bool,
    /// `uninstall --binary`: also remove the codekurve executable. Opt-in
    /// only — plain `uninstall` still touches agent configs and nothing else.
    pub binary: bool,
}

impl Args {
    pub fn parse<I: Iterator<Item = String>>(args: I) -> Self {
        let mut positionals = Vec::new();
        let mut root = PathBuf::from(".");
        let mut depth = None;
        let mut min_confidence = None;
        let mut json = false;
        let mut symbol_id = None;
        let mut symbol_name = None;
        let mut limit = None;
        let mut offset = None;
        let mut debounce_ms = None;
        let mut client = None;
        let mut yes = false;
        let mut binary = false;
        let mut iter = args;
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--root" => root = iter.next().map_or(root, PathBuf::from),
                "--depth" => depth = iter.next().and_then(|v| v.parse().ok()),
                "--min-confidence" => min_confidence = iter.next(),
                "--json" => json = true,
                "--symbol-id" => symbol_id = iter.next(),
                "--symbol-name" => symbol_name = iter.next(),
                "--limit" => limit = iter.next().and_then(|v| v.parse().ok()),
                "--offset" => offset = iter.next().and_then(|v| v.parse().ok()),
                "--debounce-ms" => debounce_ms = iter.next().and_then(|v| v.parse().ok()),
                "--client" => client = iter.next(),
                "--yes" | "-y" => yes = true,
                "--binary" => binary = true,
                _ => positionals.push(arg),
            }
        }
        Self {
            positionals,
            root,
            depth,
            min_confidence,
            json,
            symbol_id,
            symbol_name,
            limit,
            offset,
            debounce_ms,
            client,
            yes,
            binary,
        }
    }

    pub fn positional(&self, index: usize) -> Option<&str> {
        self.positionals.get(index).map(String::as_str)
    }
}
