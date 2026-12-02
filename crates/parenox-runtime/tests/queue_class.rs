use parenox_runtime::Engine;

fn evaluate(source: &str) -> Result<String, String> {
    Engine::default()
        .eval(&[source.to_owned()], &mut Vec::new(), None)
        .map_err(|error| error.to_string())
}

#[test]
fn the_same_queue_literal_and_class_resolve_in_the_evaluator_and_vm() {
    assert_eq!(
        evaluate(
            r#"(defn make-empty [] clojure.lang.PersistentQueue/EMPTY)
               (defn queue? [value] (instance? clojure.lang.PersistentQueue value))
               (let [literal clojure.lang.PersistentQueue/EMPTY
                     queue-class clojure.lang.PersistentQueue]
                 [(queue? literal)
                  (instance? queue-class (make-empty))
                  (instance? Object literal)
                  (instance? Class queue-class)
                  (instance? clojure.lang.IEditableCollection literal)
                  (queue? nil)
                  (queue? [])])"#,
        )
        .unwrap(),
        "[true true true true false false false]"
    );
    assert_eq!(
        evaluate("'clojure.lang.PersistentQueue/EMPTY").unwrap(),
        "clojure.lang.PersistentQueue/EMPTY"
    );
}

#[test]
fn no_other_static_fields_are_resolved() {
    for name in [
        "java.lang.Long/MAX_VALUE",
        "clojure.lang.PersistentQueue/OTHER",
    ] {
        for source in [name.to_owned(), format!("(fn [] {name})")] {
            let error = evaluate(&source).unwrap_err();
            assert!(
                error.contains(&format!("Unable to resolve symbol: {name}")),
                "{error}"
            );
        }
    }
}
