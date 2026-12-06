//! End-to-end coverage for the six graph-query CLI commands.
//! Fixture layout gives every test a controlled, deliberately ambiguous
//! symbol name:
//! - `src/a.ts::getEligibility` — same-file caller `callLocal` (Exact,
//!   extracted) + a cross-file ambiguous caller (Low, heuristic) via
//!   `src/c.ts::callAmbiguous`, which calls the bare (unimported)
//!   `getEligibility()` — 2 project-wide candidates (`a.ts`/`b.ts`), so
//!   `resolve()` emits one Low edge per candidate.
//! - `src/b.ts::getEligibility` — the second same-named candidate, making a
//!   bare-name `--symbol-name getEligibility` lookup ambiguous.

use assert_cmd::Command;
use predicates::prelude::*;

fn ck() -> Command {
    Command::cargo_bin("codekurve").unwrap()
}

const A_TS: &str = "export function getEligibility(): boolean {\n  return true;\n}\n\nexport function callLocal(): boolean {\n  return getEligibility();\n}\n";
const B_TS: &str = "export function getEligibility(): boolean {\n  return false;\n}\n";
const C_TS: &str = "export function callAmbiguous(): boolean {\n  return getEligibility();\n}\n";

fn seed_project(root: &std::path::Path) {
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src").join("a.ts"), A_TS).unwrap();
    std::fs::write(root.join("src").join("b.ts"), B_TS).unwrap();
    std::fs::write(root.join("src").join("c.ts"), C_TS).unwrap();
    ck().arg("init").arg(root).assert().success();
    ck().arg("index").arg("--root").arg(root).assert().success();
}

/// Callers of a symbol, with the min-confidence filter: the qualified name
/// disambiguates to exactly `src/a.ts::getEligibility` (exit 0), whose callers include one Exact and one Low edge
/// with visible confidence/provenance; `--min-confidence high` drops the Low
/// one.
#[test]
fn callers_qualified_name_returns_confidence_and_provenance() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_project(root);

    ck().arg("callers")
        .arg("--symbol-name")
        .arg("src/a.ts::getEligibility")
        .arg("--root")
        .arg(root)
        .assert()
        .success()
        .stdout(
            predicate::str::contains("exact")
                .and(predicate::str::contains("low"))
                .and(predicate::str::contains("extracted"))
                .and(predicate::str::contains("heuristic")),
        );

    ck().arg("callers")
        .arg("--symbol-name")
        .arg("src/a.ts::getEligibility")
        .arg("--min-confidence")
        .arg("high")
        .arg("--root")
        .arg(root)
        .assert()
        .success()
        .stdout(predicate::str::contains("exact").and(predicate::str::contains("low").not()));
}

/// A bare name `getEligibility` matches both
/// `a.ts` and `b.ts` -> exit 6, both candidates listed.
#[test]
fn bare_name_ambiguity_exits_6_with_both_candidates() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_project(root);

    ck().arg("callers")
        .arg("--symbol-name")
        .arg("getEligibility")
        .arg("--root")
        .arg(root)
        .assert()
        .code(6)
        .stderr(
            predicate::str::contains("src/a.ts::getEligibility")
                .and(predicate::str::contains("src/b.ts::getEligibility")),
        );
}

/// No prior `codekurve index` run -> exit
/// 4, no query attempted.
#[test]
fn query_before_index_exits_4() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    ck().arg("init").arg(root).assert().success();

    ck().arg("callers")
        .arg("--symbol-name")
        .arg("getEligibility")
        .arg("--root")
        .arg(root)
        .assert()
        .code(4);
}

/// `--json` output is one JSON object with all five envelope fields.
#[test]
fn json_output_has_all_envelope_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_project(root);

    let output = ck()
        .arg("callers")
        .arg("--symbol-name")
        .arg("src/a.ts::getEligibility")
        .arg("--json")
        .arg("--root")
        .arg(root)
        .output()
        .unwrap();
    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    let envelope: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let obj = envelope
        .as_object()
        .expect("envelope must be a JSON object");
    for field in [
        "schema_version",
        "project",
        "result",
        "warnings",
        "truncated",
    ] {
        assert!(obj.contains_key(field), "missing envelope field {field:?}");
    }
}

/// Two calls to symbols that exist nowhere in the project — the analyzer
/// records each as an `unresolved_references` row with its reason instead of
/// inventing an edge (ADR 0007). Two rows so `--limit` can truncate.
const GHOST_TS: &str =
    "export function callGhosts(): void {\n  missingAlpha();\n  missingBeta();\n}\n";

fn seed_unresolved_project(root: &std::path::Path) {
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src").join("ghost.ts"), GHOST_TS).unwrap();
    ck().arg("init").arg(root).assert().success();
    ck().arg("index").arg("--root").arg(root).assert().success();
}

/// The gap this command closes: the row's `reason` — recorded at index time,
/// previously only ever visible as `status`'s aggregate count — reaches the
/// terminal, both unfiltered and filtered to one exact target text.
#[test]
fn unresolved_lists_rows_with_their_reason() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_unresolved_project(root);

    ck().arg("unresolved")
        .arg("--root")
        .arg(root)
        .assert()
        .success()
        .stdout(
            predicate::str::contains("missingAlpha")
                .and(predicate::str::contains("missingBeta"))
                .and(predicate::str::contains("src/ghost.ts::callGhosts"))
                .and(predicate::str::contains("reason:")),
        );

    // Exact target-text filter (the `idx_unresolved_project_target` path).
    ck().arg("unresolved")
        .arg("missingAlpha")
        .arg("--root")
        .arg(root)
        .assert()
        .success()
        .stdout(
            predicate::str::contains("missingAlpha")
                .and(predicate::str::contains("missingBeta").not()),
        );
}

/// Same pagination/truncation semantics as the relationship commands:
/// `--limit` bounds the rows, `truncated` flips, and `total` stays the
/// pre-truncation count (`--json`'s envelope omits `total` on the CLI, so
/// `truncated` is the observable half here).
#[test]
fn unresolved_paginates_like_the_relationship_queries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_unresolved_project(root);

    let output = ck()
        .arg("unresolved")
        .arg("--limit")
        .arg("1")
        .arg("--json")
        .arg("--root")
        .arg(root)
        .output()
        .unwrap();
    assert!(output.status.success());
    let envelope: serde_json::Value =
        serde_json::from_str(String::from_utf8(output.stdout).unwrap().trim()).unwrap();
    assert_eq!(envelope["result"].as_array().unwrap().len(), 1);
    assert_eq!(envelope["truncated"], true);
    let row = &envelope["result"][0];
    for field in ["path", "kind", "target_text", "reason", "confidence"] {
        assert!(row.get(field).is_some(), "row missing {field:?}: {row}");
    }

    // The second page: offset past the first row, nothing left to truncate.
    let output = ck()
        .arg("unresolved")
        .arg("--offset")
        .arg("1")
        .arg("--json")
        .arg("--root")
        .arg(root)
        .output()
        .unwrap();
    let envelope: serde_json::Value =
        serde_json::from_str(String::from_utf8(output.stdout).unwrap().trim()).unwrap();
    assert_eq!(envelope["result"].as_array().unwrap().len(), 1);
    assert_eq!(envelope["truncated"], false);
}

/// A project where the analyzer resolved everything: an empty page and exit
/// 0, never an error.
#[test]
fn unresolved_on_a_fully_resolved_project_is_empty_not_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src").join("a.ts"), A_TS).unwrap();
    ck().arg("init").arg(root).assert().success();
    ck().arg("index").arg("--root").arg(root).assert().success();

    ck().arg("unresolved")
        .arg("--root")
        .arg(root)
        .assert()
        .success()
        .stdout(predicate::str::contains("no results"));
}

/// `trace`/`impact` share the same BFS-backed envelope and command
/// preamble; a smoke test that both run end to end without requiring a
/// specific reachable path (fixture has no multi-hop chain).
#[test]
fn trace_and_impact_run_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_project(root);

    ck().arg("trace")
        .arg("src/a.ts::getEligibility")
        .arg("--symbol-name")
        .arg("src/a.ts::callLocal")
        .arg("--root")
        .arg(root)
        .assert()
        .success();

    ck().arg("impact")
        .arg("--symbol-name")
        .arg("src/a.ts::getEligibility")
        .arg("--root")
        .arg(root)
        .assert()
        .success();
}

/// Impact follows dependency edges only: a method's callers are reached, but
/// not its enclosing class, and so not every field typed as that class.
#[test]
fn impact_of_a_method_does_not_climb_to_its_class() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("Service.cs"),
        "class Service { public void Run() {} }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Holder.cs"),
        "class Holder { Service svc; void Go() { svc.Run(); } }\n",
    )
    .unwrap();
    ck().arg("init").arg(root).assert().success();
    ck().arg("index").arg("--root").arg(root).assert().success();

    ck().arg("impact")
        .arg("--symbol-name")
        .arg("Service.cs::Service.Run")
        .arg("--root")
        .arg(root)
        .assert()
        .success()
        .stdout(predicate::str::contains("Holder.Go"))
        .stdout(predicate::str::contains("Holder.svc").not());
}

/// A bare name shared by a type and only its own constructors means the type.
#[test]
fn type_name_wins_over_its_own_constructors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("Widget.cs"),
        "class Widget { public Widget() {} public Widget(int x) {} }\n\
         class User { void Go() { var w = new Widget(); } }\n",
    )
    .unwrap();
    ck().arg("init").arg(root).assert().success();
    ck().arg("index").arg("--root").arg(root).assert().success();

    ck().arg("references")
        .arg("--symbol-name")
        .arg("Widget")
        .arg("--root")
        .arg(root)
        .assert()
        .success();
}

/// Impact on a type follows its members: a caller of `Service.Run` through a
/// field is reached, and impact on a member still does not climb to its class.
#[test]
fn impact_of_a_type_reaches_callers_of_its_members() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("Service.cs"),
        "class Service { public void Run() {} }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Holder.cs"),
        "class Holder { Service svc; void Go() { svc.Run(); } }\n",
    )
    .unwrap();
    ck().arg("init").arg(root).assert().success();
    ck().arg("index").arg("--root").arg(root).assert().success();

    ck().arg("impact")
        .arg("--symbol-name")
        .arg("Service")
        .arg("--root")
        .arg(root)
        .assert()
        .success()
        .stdout(predicate::str::contains("Holder.Go"))
        .stdout(predicate::str::contains("Holder.svc"));
}

/// Impact skips `low` by-name guesses unless they are asked for.
#[test]
fn impact_skips_low_confidence_edges_by_default() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    seed_project(root);
    let impact = |extra: &[&str]| {
        ck().arg("impact")
            .arg("--symbol-name")
            .arg("src/a.ts::getEligibility")
            .args(extra)
            .arg("--root")
            .arg(root)
            .assert()
            .success()
    };
    impact(&[])
        .stdout(predicate::str::contains("callLocal"))
        .stdout(predicate::str::contains("callAmbiguous").not());
    impact(&["--min-confidence", "low"]).stdout(predicate::str::contains("callAmbiguous"));
}

/// A call through a variable of known type binds to that type's method, not
/// to every same-named method in the project.
#[test]
fn csharp_calls_resolve_through_the_receiver_type() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("A.cs"),
        "class A { public void Run() {} public void Stop() {} }\n",
    )
    .unwrap();
    std::fs::write(root.join("B.cs"), "class B { public void Run() {} }\n").unwrap();
    std::fs::write(
        root.join("C.cs"),
        "class C {\n  public void Run() {}\n  void Own() { Run(); }\n  B field;\n  void ViaField() { field.Run(); }\n  void ViaThis() { this.field.Run(); }\n  void ViaLocal() { A a = new A(); a.Run(); }\n  void ViaVar() { var a = new A(); a.Run(); }\n  void ViaParam(B b) { b.Run(); }\n  void ViaParamStop(B b) { b.Stop(); }\n}\n",
    )
    .unwrap();
    ck().arg("init").arg(root).assert().success();
    ck().arg("index").arg("--root").arg(root).assert().success();

    let callers = |target: &str| {
        let out = ck()
            .arg("callers")
            .arg("--symbol-name")
            .arg(target)
            .arg("--root")
            .arg(root)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let a = callers("A.cs::A.Run");
    assert!(a.contains("C.ViaLocal") && a.contains("C.ViaVar"), "{a}");
    assert!(
        !a.contains("C.ViaField") && !a.contains("C.ViaParam"),
        "{a}"
    );
    assert!(!a.contains("low"), "{a}");
    let b = callers("B.cs::B.Run");
    assert!(
        b.contains("C.ViaField") && b.contains("C.ViaThis") && b.contains("C.ViaParam"),
        "{b}"
    );
    assert!(!b.contains("C.ViaLocal") && !b.contains("low"), "{b}");
    // A receiver whose type declares no `Stop` still finds the only `Stop`,
    // but as a low guess, not a resolved edge.
    let stop = callers("A.cs::A.Stop");
    assert!(
        stop.contains("C.ViaParamStop") && stop.contains("low"),
        "{stop}"
    );
    // C's own `Run` is called only by the unqualified call in C.
    let own = callers("C.cs::C.Run");
    assert!(own.contains("C.Own"), "{own}");
    assert!(!own.contains("C.Via"), "{own}");
}

/// A static call `Logger.Log()` binds to the `Logger` the file can see
/// through `using` or its own namespace, not to every `Logger.Log`.
#[test]
fn csharp_static_calls_resolve_through_visible_namespaces() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("Lib.cs"),
        "namespace App.Lib { public static class Logger { public static void Log() {} } }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Other.cs"),
        "namespace App.Other { public static class Logger { public static void Log() {} } }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Run.cs"),
        "namespace App.Other { class Helper { public void Run() {} } }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Api.cs"),
        "using App.Lib;\nnamespace App.Api {\n  class Controller {\n    void ViaUsing() { Logger.Log(); }\n    void ViaInherited() { Service.Run(); }\n  }\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Nested.cs"),
        "namespace App.Other.Inner {\n  class Worker { void ViaNamespace() { Logger.Log(); } }\n}\n",
    )
    .unwrap();
    ck().arg("init").arg(root).assert().success();
    ck().arg("index").arg("--root").arg(root).assert().success();

    let callers = |target: &str| {
        let out = ck()
            .arg("callers")
            .arg("--symbol-name")
            .arg(target)
            .arg("--root")
            .arg(root)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let lib = callers("Lib.cs::App.Lib.Logger.Log");
    assert!(
        lib.contains("Controller.ViaUsing") && lib.contains("high"),
        "{lib}"
    );
    assert!(!lib.contains("Worker.ViaNamespace"), "{lib}");
    let other = callers("Other.cs::App.Other.Logger.Log");
    assert!(
        other.contains("Worker.ViaNamespace") && other.contains("high"),
        "{other}"
    );
    assert!(!other.contains("Controller.ViaUsing"), "{other}");
    // `Service` names no type (an inherited member, say), so it does not
    // narrow and does not lower: the sole `Run` keeps its by-name confidence.
    let run = callers("Run.cs::App.Other.Helper.Run");
    assert!(
        run.contains("Controller.ViaInherited") && run.contains("high"),
        "{run}"
    );
}
