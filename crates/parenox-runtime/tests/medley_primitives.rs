use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn find_distinguishes_absence_from_a_nil_value_and_preserves_vector_keys() {
    let (result, _) = evaluate(
        r#"(let [absent (find {:m nil} :missing)
                 present (find {:m nil} :m)
                 e (find [1 2] 4294967296)]
             [absent (key present) (val present) e (key e) (val e)
              (zero? 0) (zero? -1) (zero? 1)])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[nil :m nil [4294967296 1] 4294967296 1 true false false]"
    );
}

#[test]
fn native_map_entry_constructor_yields_a_distinct_vector_like_value() {
    let (result, _) = evaluate(
        r#"(let [e (clojure.lang.MapEntry. :a 41)]
             [(instance? clojure.lang.MapEntry e)
              (instance? clojure.lang.IEditableCollection e)
              (= e [:a 41]) (key e) (val e) (get e 1)
              (instance? clojure.lang.MapEntry (assoc e 1 42))
              (apply vector e)])"#,
    );
    assert_eq!(result.unwrap(), "[true false true :a 41 41 false [:a 41]]");
    for source in ["clojure.lang.MapEntry.", "(fn [] clojure.lang.MapEntry.)"] {
        let (result, _) = evaluate(source);
        assert!(result.unwrap_err().contains("clojure.lang.MapEntry."));
    }
}

#[test]
fn accepts_descriptions_without_evaluating_unknown_or_computed_attributes() {
    let (result, _) = evaluate(
        r#"(defn example "doc" {:added "1.0" :doc "description" :arglists '([x])} [x]
             (if (zero? x) :zero :nonzero))
           [(example 0) (example -2)]"#,
    );
    assert_eq!(result.unwrap(), "[:zero :nonzero]");

    for (source, message) in [
        (
            "(defn f {:inline (prn :unexpected)} [] :no)",
            "only supports :doc, :added and :arglists",
        ),
        (
            "(defn f {:arglists (prn :unexpected)} [] :no)",
            "requires a literal for :arglists",
        ),
    ] {
        let (result, output) = evaluate(source);
        assert!(result.unwrap_err().contains(message));
        assert!(output.is_empty(), "{output:?}");
    }
}
