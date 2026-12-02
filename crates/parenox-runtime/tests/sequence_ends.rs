use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn empty_and_singleton_inputs_have_no_prefix() {
    let (result, _) = evaluate(
        r#"(defn ends [x] [(butlast x) (last x)])
           [(ends nil) (ends []) (ends '()) (ends {}) (ends clojure.lang.PersistentQueue/EMPTY)
            (ends [nil]) (ends '(7)) (ends [:a nil]) (ends (find {:k nil} :k))
            (ends (into clojure.lang.PersistentQueue/EMPTY [1 2 3]))]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[nil nil] [nil nil] [nil nil] [nil nil] [nil nil] [nil nil] [nil 7] [(:a) nil] [(:k) nil] [(1 2) 3]]"
    );
}

#[test]
fn map_endpoints_are_real_entries_in_storage_order() {
    let (result, _) = evaluate(
        r#"(let [m {:z 4 :a nil :m false}
                 prefix (butlast m)
                 final (last m)]
             [prefix final (instance? clojure.lang.MapEntry (second prefix))
              (instance? clojure.lang.MapEntry final) (key final)
              (val (last {:only nil})) (meta prefix)])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[([:z 4] [:a nil]) [:m false] true true :m nil nil]"
    );
}

#[test]
fn butlast_returns_a_chunked_sequence_even_for_list_input() {
    let (result, output) = evaluate(
        r#"(let [prefix (butlast '(1 2 3 4))]
             [(first (map (fn [x] (prn x) x) prefix)) prefix])"#,
    );
    assert_eq!(result.unwrap(), "[1 (1 2 3)]");
    assert_eq!(output, b"1\n2\n3\n");
}
