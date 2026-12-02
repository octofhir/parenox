use parenox_frontend::reader::MAX_NESTING_DEPTH;
use parenox_runtime::Engine;

fn evaluate(engine: &mut Engine, source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = engine
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn distinguishes_empty_tails_from_tails_containing_nil() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"[(next nil) (next '()) (next [1]) (next [1 nil])
            (second []) (second '(a false)) (second [1 nil 2])
            (nnext [1 2]) (nnext [1 2 nil]) (nnext '(1 2 3 4))]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[nil nil nil (nil) nil false nil nil (nil) (3 4)]"
    );
    assert!(output.is_empty());
}

#[test]
fn consumers_only_see_the_visible_suffix() {
    let (result, _) = evaluate(
        &mut Engine::default(),
        r#"(defn check [advance read-second advance-twice]
              (let [xs (advance [99 1 nil 3 4])]
                [(seq xs) (count xs) (first xs) (read-second xs)
                 (reduce + (advance-twice xs))
                 (= xs '(1 nil 3 4)) (= xs (next [0 1 nil 3 4]))
                 (if-let [[head & rest] xs] [head rest])
                 (get-in {:target [10 20]} (next [:skip :target 1]))]))
            (check next second nnext)"#,
    );
    assert_eq!(
        result.unwrap(),
        "[(1 nil 3 4) 4 1 nil 7 true true [1 (nil 3 4)] 20]"
    );
}

#[test]
fn rejects_inputs_outside_the_native_sequence_subset_and_wrong_arity() {
    for (source, message) in [
        ("(next false)", "next supports nil, lists and vectors"),
        ("(second \"abc\")", "second supports nil, vectors and lists"),
        (
            "((fn [] (nnext 42)))",
            "nnext supports nil, lists and vectors",
        ),
        ("(next)", "Wrong number of args (0) passed to: next"),
        ("(nnext [] [])", "Wrong number of args (2) passed to: nnext"),
    ] {
        let (result, output) = evaluate(&mut Engine::default(), source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{error}");
        assert!(output.is_empty(), "{output:?}");
    }
}

#[test]
fn map_sequences_keep_entry_type_order_and_values() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(defn tail [m] (rest m))
           (let [m (with-meta {:z nil nil false :a 2} {:source :test})]
             [(map? m) (instance? clojure.lang.MapEntry (first m))
              (key (first m)) (val (first m))
              (second m) (seq m) (tail m) (next m) (nnext m)
              (meta (seq m)) (seq {}) (tail {}) (tail {:only nil})])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[true true :z nil [nil false] ([:z nil] [nil false] [:a 2]) ([nil false] [:a 2]) ([nil false] [:a 2]) ([:a 2]) nil nil () ()]"
    );
    assert!(output.is_empty());
}

#[test]
fn nesting_a_suffix_is_still_bounded_when_it_owns_a_deep_prefix() {
    let mut engine = Engine::default();
    let prefix_depth = MAX_NESTING_DEPTH - 1;
    let (result, _) = evaluate(
        &mut engine,
        &format!(
            "(def deep (loop [n 0 x nil] (if (< n {prefix_depth}) (recur (inc n) [x]) x)))
             (def tail (next [deep 42]))
             (first tail)"
        ),
    );
    assert_eq!(result.unwrap(), "42");

    let (result, _) = evaluate(&mut engine, "[tail]");
    assert!(
        result
            .unwrap_err()
            .contains("Parenox value nesting limit exceeded")
    );
}
