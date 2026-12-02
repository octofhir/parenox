use parenox_runtime::Engine;

#[test]
fn only_persistent_maps_match_map_predicate() {
    let source = r#"(defn call-predicate [f value] (f value))
                    (let [m (with-meta {:key nil} {:source :test})
                          t (transient m)]
                      [(map? {}) (map? m) (clojure.core/map? nil)
                       (map? []) (map? (find m :key))
                       (map? clojure.lang.PersistentQueue/EMPTY)
                       (call-predicate map? t)
                       (call-predicate map? (persistent! t))])"#;
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(result, "[true true false false false false false true]");
    assert!(output.is_empty());
}
