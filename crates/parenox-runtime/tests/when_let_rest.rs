use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn when_let_checks_truthiness_before_binding_and_runs_its_body_in_order() {
    let (result, output) = evaluate(
        r#"(let [x :outer]
             [(when-let [x (do (prn :present) 0)] (prn x) :yes)
              (when-let [x (do (prn :absent) false)] (prn :not-called))
              (when-let [[head & xs] []] [head xs])
              (when-let [x (do (prn :no-body) true)])
              x])"#,
    );
    assert_eq!(result.unwrap(), "[:yes nil [nil nil] nil :outer]");
    assert_eq!(output, b":present\n0\n:absent\n:no-body\n");
}

#[test]
fn compiled_when_let_keeps_tail_position_and_guest_locals() {
    let (result, output) = evaluate(
        r#"(defn sum [items total]
             (if (seq items)
               (clojure.core/when-let [[item & tail] items]
                 (prn item)
                 (recur tail (+ total item)))
               total))
           [(sum '(1 2 3) 0)
            (loop [n 0]
              (if (< n 3) (when-let [more (inc n)] (recur more)) n))]"#,
    );
    assert_eq!(result.unwrap(), "[6 3]");
    assert_eq!(output, b"1\n2\n3\n");
}

#[test]
fn malformed_when_let_never_runs_the_initializer() {
    let (result, output) = evaluate("(when-let [x (prn :not-called) :extra] x)");
    assert!(
        result
            .unwrap_err()
            .contains("when-let requires [binding initializer]")
    );
    assert!(output.is_empty(), "{output:?}");
}

#[test]
fn rest_never_returns_nil_for_an_empty_eager_tail() {
    let (result, output) = evaluate(
        r#"(defn tail [x] (rest x))
           [(rest nil) (rest []) (rest '(1)) (tail [1 nil 3])
            (rest (find {:key 42} :key))
            (tail (into clojure.lang.PersistentQueue/EMPTY [1 2]))
            (next '(1)) (if (rest nil) :truthy :falsey)]"#,
    );
    assert_eq!(result.unwrap(), "[() () () (nil 3) (42) (2) nil :truthy]");
    assert!(output.is_empty());
}
