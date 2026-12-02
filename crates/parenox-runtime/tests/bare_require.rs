use std::path::{Path, PathBuf};

use parenox_runtime::Engine;

fn run(source: &str) -> (Result<(), String>, String) {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bare_require");
    let mut output = Vec::new();
    let result = Engine::default()
        .run_stdin_with_source_paths(
            &project,
            &[PathBuf::from(".")],
            &mut source.as_bytes(),
            &[],
            &mut output,
            None,
        )
        .map_err(|error| error.to_string());
    (result, String::from_utf8(output).unwrap())
}

#[test]
fn bare_and_singleton_libspecs_load_once_and_allow_qualified_functions_and_macros() {
    let (result, output) = run(include_str!("fixtures/bare_require/run.clj"));
    result.unwrap();
    assert_eq!(output, ":source-loaded\n[42 42 42]\n");
}

#[test]
fn allows_an_inert_namespace_docstring_before_other_clauses() {
    let (result, output) = run(r#"(ns sample.bare
  "(prn :unexpected)"
  (:refer-clojure :exclude [get])
  (:require [sample.wrapper :as wrap]))
(defn get [x] (wrap/transform x))
(prn (get 40))"#);
    result.unwrap();
    assert_eq!(output, ":source-loaded\n42\n");
}

#[test]
fn rejects_malformed_documentation_before_loading_any_dependency() {
    for (tail, column, expected) in [
        (
            "\"duplicate\"",
            3,
            "one docstring immediately after its namespace name",
        ),
        (
            "{:doc \"attribute map\"}",
            3,
            "does not support namespace attribute maps",
        ),
        (
            "(str \"computed\")",
            4,
            "supports only :require and :refer-clojure",
        ),
    ] {
        let source = format!(
            "(ns sample.bare\n  \"documentation\"\n  (:require sample.source-lib)\n  {tail})"
        );
        let (result, output) = run(&source);
        let error = result.unwrap_err();
        assert!(
            error.contains(&format!("<stdin>:4:{column}:")) && error.contains(expected),
            "{error}"
        );
        assert!(output.is_empty(), "{output}");
    }
    let (result, output) = run("(ns sample.bare (:require sample.source-lib) \"misplaced\")");
    assert!(
        result
            .unwrap_err()
            .contains("one docstring immediately after its namespace name")
    );
    assert!(output.is_empty(), "{output}");
}

#[test]
fn unaliased_libspecs_do_not_make_short_symbols_available() {
    for (spec, expression) in [
        ("sample.source-lib", "(source-lib/step 41)"),
        (
            "[sample.source-lib]",
            "(defn wrong [] (source-lib/another 41))",
        ),
    ] {
        let (result, output) = run(&format!("(ns sample.bare (:require {spec}))\n{expression}"));
        let error = result.unwrap_err();
        assert!(
            error.contains("<stdin>:2:") && error.contains("source-lib/"),
            "{error}"
        );
        assert_eq!(output, ":source-loaded\n");
    }
}

#[test]
fn rejects_unsupported_options_and_reports_missing_namespaces_at_the_spec() {
    for spec in [
        "[sample.source-lib :refer [step]]",
        "[sample.source-lib :as-alias lib]",
        "[]",
    ] {
        let (result, output) = run(&format!(
            "(ns sample.bare (:require sample.source-lib {spec}))"
        ));
        let error = result.unwrap_err();
        assert!(error.contains("or [namespace :as alias]"), "{error}");
        assert!(output.is_empty(), "{output}");
    }
    for spec in ["sample.missing", "[sample.missing]"] {
        let (result, output) = run(&format!("(ns sample.bare\n  (:require {spec}))"));
        let error = result.unwrap_err();
        assert!(
            error.contains("<stdin>:2:13") && error.contains("sample.missing"),
            "{error}"
        );
        assert!(output.is_empty(), "{output}");
    }
}
