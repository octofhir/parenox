use std::path::Path;

use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, String) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, String::from_utf8(output).unwrap())
}

#[test]
fn exclusions_preserve_qualified_core_locals_namespace_vars_and_special_forms() {
    let (result, output) = evaluate(
        r#"
(ns probe.clean (:refer-clojure :exclude [inc -> ns if]))
(defn local-call [inc] (inc 40))
(defn inc [x] (+ x 2))
(defmacro -> [x] (clojure.core/list 'inc x))
(defn compiled [x] [(-> x) (clojure.core/-> x clojure.core/inc)])
(defn result [] (if true [(local-call inc) (compiled 40) (clojure.core/inc 41)] :never))
(ns probe.other)
[(probe.clean/result) (inc 41)]"#,
    );
    assert_eq!(result.unwrap(), "[[42 [42 41] 42] 42]");
    assert!(output.is_empty(), "{output}");
}

#[test]
fn excluded_functions_and_macros_do_not_execute_in_any_call_path() {
    for (symbol, line) in [
        ("inc", "(inc (prn :unexpected))"),
        ("inc", "inc"),
        ("inc", "(defn missing [] (inc (prn :unexpected)))"),
        ("inc", "(defn missing [] inc)"),
        ("->", "(-> (prn :unexpected))"),
        ("->", "(defn missing [] (-> (prn :unexpected)))"),
        ("<", "(loop [n 0] (if (< n 2) (recur (inc n)) n))"),
        ("when", "(loop [] (when (prn :unexpected) (recur)))"),
    ] {
        let source = format!("(ns probe.missing (:refer-clojure :exclude [{symbol}]))\n{line}");
        let (result, output) = evaluate(&source);
        let error = result.unwrap_err();
        assert!(
            error.contains("<expr:1>:2:")
                && error.contains(&format!("Unable to resolve symbol: {symbol}")),
            "{line}: {error}"
        );
        assert!(output.is_empty(), "{line}: {output}");
    }
}

#[test]
fn revisiting_a_namespace_only_adds_core_references() {
    let (result, _) = evaluate(
        r#"
(ns probe.seen (:refer-clojure :exclude [inc +]))
(ns probe.seen (:refer-clojure :exclude [+]))
(defn added [] (inc 41))
(ns probe.seen)
(ns probe.seen (:refer-clojure :exclude [inc +]))
[(added) (+ 40 2) (inc 41)]"#,
    );
    assert_eq!(result.unwrap(), "[42 42 42]");
}

#[test]
fn excludes_unqualified_script_bindings_but_not_qualified_ones() {
    let source = b"(ns probe.main (:refer-clojure :exclude [*command-line-args*]))\n\
        (defn compiled [] clojure.core/*command-line-args*)\n\
        (prn (compiled))\n\
        (defn broken [] *command-line-args*)";
    let mut input = source.as_slice();
    let mut output = Vec::new();
    let error = Engine::default()
        .run_stdin_with_source_paths(
            Path::new("."),
            &[],
            &mut input,
            &["one arg".into()],
            &mut output,
            None,
        )
        .unwrap_err();
    assert_eq!(output, b"(\"one arg\")\n");
    let error = error.to_string();
    assert!(
        error.contains("<stdin>:4:")
            && error.contains("Unable to resolve symbol: *command-line-args*"),
        "{error}"
    );
}

#[test]
fn rejects_unsupported_options_and_malformed_exclusions() {
    for (clause, message) in [
        (
            "(:refer-clojure :only [inc])",
            "requires (:refer-clojure :exclude [symbols])",
        ),
        (
            "(:refer-clojure :rename {inc advance})",
            "requires (:refer-clojure :exclude [symbols])",
        ),
        (
            "(:refer-clojure :exclude (inc))",
            "requires (:refer-clojure :exclude [symbols])",
        ),
        (
            "(:refer-clojure :exclude [clojure.core/inc])",
            "requires unqualified symbols",
        ),
        (
            "(:refer-clojure :exclude [:inc])",
            "requires unqualified symbols",
        ),
        (
            "(:refer-clojure :exclude []) (:refer-clojure :exclude [])",
            "supports one :refer-clojure clause",
        ),
    ] {
        let (result, output) = evaluate(&format!("(ns probe.invalid {clause}) (prn :unexpected)"));
        let error = result.unwrap_err();
        assert!(error.contains(message), "{clause}: {error}");
        assert!(output.is_empty(), "{clause}: {output}");
    }
}
