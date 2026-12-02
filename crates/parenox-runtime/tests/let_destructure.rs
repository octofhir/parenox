use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn let_binds_flat_vectors_sequentially_in_their_lexical_scope() {
    let (result, output) = evaluate(
        r#"(let [x :outside]
             [x
              (let [[x y & tail] (do (prn :once) [1 nil 3 4])
                    z (first tail)
                    [x w] [z 5]]
                [x y w tail])
              x
              (let [[a b & tail] nil] [a b tail])
              (let [[a & tail] '(1)] [a tail])
              (let [[] :ignored] :body)])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[:outside [3 nil 5 (3 4)] :outside [nil nil nil] [1 nil] :body]"
    );
    assert_eq!(output, b":once\n");
}

#[test]
fn compiled_let_restores_outer_slots_and_keeps_captured_and_staged_values() {
    let (result, output) = evaluate(
        r#"(defn call [x input]
               [:before
                (let [[x & tail] (do (prn :init) input)
                      [a b] tail
                      [] :ignored]
                  (fn [] [x a b tail]))
                x])
           (let [result (call :outside [1 2 3 4])]
             [(first result) ((second result)) (first (nnext result))])"#,
    );
    assert_eq!(result.unwrap(), "[:before [1 2 3 (2 3 4)] :outside]");
    assert_eq!(output, b":init\n");
}

#[test]
fn lexical_bindings_and_tail_recur_work_inside_let_patterns() {
    let (result, _) = evaluate(
        r#"(defn step [n]
               (let [[next] [(inc n)]]
                 (if (< n 3000) (recur next) n)))
           [(step 0)
            (loop [n 0]
              (let [[if-let] [(fn [x] (inc x))]
                    [next] [(if-let n)]]
                (if (< n 3) (recur next) n)))]"#,
    );
    assert_eq!(result.unwrap(), "[3000 3]");
}

#[test]
fn malformed_patterns_fail_before_any_initializer_effects() {
    for (source, message) in [
        (
            "(let [x (do (prn :init) 1) [[y]] [[x]]] y)",
            "let vector binding requires simple symbol names",
        ),
        (
            "(fn [] (let [[x :as xs extra] (do (prn :init) [1])] xs))",
            "let vector binding requires one final name after :as",
        ),
        (
            "(let [[x & tail extra] (do (prn :init) [1])] x)",
            "let vector binding requires one final name after &",
        ),
        (
            "(let* [[x] (do (prn :init) [1])] x)",
            "requires simple symbol bindings",
        ),
        (
            "(fn [] (let* [[x] (do (prn :init) [1])] x))",
            "requires simple symbol bindings",
        ),
        (
            "(loop [[x] (do (prn :init) [1])] x)",
            "requires simple symbol bindings",
        ),
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{source}: {error}");
        assert!(output.is_empty(), "{source}: {output:?}");
    }
}

#[test]
fn rejects_recur_in_a_let_initializer_before_running_the_enclosing_loop() {
    let (result, output) =
        evaluate("(loop [n (do (prn :start) 0)] (let [[x] (do (prn :init) (recur 1))] x))");
    assert!(
        result
            .unwrap_err()
            .contains("Can only recur from tail position"),
        "{output:?}"
    );
    assert!(output.is_empty(), "{output:?}");
}

#[test]
fn rejects_unsupported_values_after_running_the_initializer_once() {
    for source in [
        "(let [[x] (do (prn :init) true)] (prn :body x))",
        "((fn [] (let [[x] (do (prn :init) true)] (prn :body x))))",
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(
            error.contains("vector binding supports nil, lists, vectors and map entries"),
            "{source}: {error}"
        );
        assert_eq!(output, b":init\n", "{source}: {output:?}");
    }
}
