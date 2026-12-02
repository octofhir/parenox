use parenox_runtime::Engine;

fn evaluate(source: &str) -> Result<String, String> {
    let mut output = Vec::new();
    Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string())
}

#[test]
fn empty_keeps_collection_kind_and_map_metadata() {
    let result = evaluate(
        r#"(let [m (with-meta {:a 1} {:tag :kept})
                 entry (find m :a)]
             [(empty nil) (empty [1]) (empty '(1)) (empty (next [0 1]))
              (empty entry) (empty m) (meta (empty m)) m])"#,
    );
    assert_eq!(result.unwrap(), "[nil [] () () nil {} {:tag :kept} {:a 1}]");
}

#[test]
fn into_uses_sequence_order_and_keeps_real_map_entries() {
    let result = evaluate(
        r#"(let [entry (find {:k 1} :k)]
             [((fn [ins] (ins [0] (next [0 1 2]))) into)
              (into '(0) [1 2])
              (into nil [1 2])
              (into nil [])
              (key (into entry []))
              (into entry '(2 3))
              (into [] entry)
              (key (first (into [] {:k 1})))])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[0 1 2] (2 1 0) (2 1) nil :k [:k 1 2 3] [:k 1] :k]"
    );
}

#[test]
fn into_map_accepts_pairs_and_maps_without_changing_original_or_metadata() {
    let result = evaluate(
        r#"(let [m (with-meta {:a 1} {:tag :kept})
                 entry (find {:b 3} :b)
                 nested (seq [(find {:d 4} :d)])
                 edited (into m [[:a 2] entry {:c nil} nil nested])]
             [edited (meta edited) m (into edited {:a 9 :e 5})])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[{:a 2, :b 3, :c nil, :d 4} {:tag :kept} {:a 1} {:a 9, :b 3, :c nil, :d 4, :e 5}]"
    );
}

#[test]
fn into_checks_pairs_keys_size_and_depth() {
    for (source, diagnostic) in [
        ("(into {} [[:a]])", "Vector arg to map conj must be a pair"),
        ("(into {} [[[1] :v]])", "supports scalar map keys"),
        (
            "(into {:a 1 :b 2 :c 3 :d 4 :e 5 :f 6 :g 7 :h 8} {:i 9})",
            "supports up to 8 entries in a map",
        ),
        (
            r#"(let [deep (loop [n 0 x nil]
                              (if (< n 127) (recur (inc n) [x]) x))]
                  (into [] {:key deep}))"#,
            "value nesting limit exceeded",
        ),
    ] {
        let error = evaluate(source).unwrap_err();
        assert!(error.contains(diagnostic), "{source}: {error}");
    }
}

#[test]
fn compiled_map_entry_constructor_is_not_a_value() {
    let error = evaluate("(fn [] clojure.lang.MapEntry.)").unwrap_err();
    assert!(
        error.contains("Unable to resolve symbol: clojure.lang.MapEntry."),
        "{error}"
    );
    assert_eq!(
        evaluate(
            "[(key ((fn [] (clojure.lang.MapEntry. :k 1)))) \
             ((fn [clojure.lang.MapEntry.] clojure.lang.MapEntry.) :local)]"
        )
        .unwrap(),
        "[:k :local]"
    );
}
