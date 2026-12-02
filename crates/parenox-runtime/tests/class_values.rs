use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn supported_classes_are_first_class_and_ordinary_names_shadow_short_imports() {
    let source = r#"
(defn check [type]
  [(instance? type 42) (instance? type "42") (str type)])
(prn Class clojure.lang.IEditableCollection)
(let [Long :shadowed
      test-instance instance?]
  [Long (check java.lang.Long) (check String)
   (test-instance Class Boolean) (instance? Object nil) (instance? Object false)
   (nil? nil) (nil? false)])"#;
    let (result, output) = evaluate(source);
    assert_eq!(
        result.unwrap(),
        r#"[:shadowed [true false "class java.lang.Long"] [false true "class java.lang.String"] true false true true false]"#
    );
    assert_eq!(
        output,
        b"java.lang.Class clojure.lang.IEditableCollection\n"
    );
}

#[test]
fn editable_collection_predicate_distinguishes_vectors_maps_and_sequence_views() {
    let source = r#"
(defn editable? [value] (instance? clojure.lang.IEditableCollection value))
[(editable? {}) (editable? {:k 1}) (editable? []) (editable? [1])
 (editable? nil) (editable? '()) (editable? '(1)) (editable? (seq [1]))]"#;
    let (result, _) = evaluate(source);
    assert_eq!(
        result.unwrap(),
        "[true true true true false false false false]"
    );
}

#[test]
fn unsupported_class_names_and_java_calls_do_not_load_or_execute_java() {
    for (source, message) in [
        (
            "((fn [] (instance? java.lang.Thread nil)))",
            "Unable to resolve symbol: java.lang.Thread",
        ),
        (
            "(instance? 'Long 42)",
            "instance? requires a supported Java class",
        ),
        (
            "(String. \"value\")",
            "Unsupported function or macro: String.",
        ),
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{error}");
        assert!(output.is_empty(), "{output:?}");
    }
}
