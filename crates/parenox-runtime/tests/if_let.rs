use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn branches_on_the_whole_initializer_before_unpacking() {
    let (result, output) = evaluate(
        r#"(let [x :outer]
             [(if-let [[x & more] (do (prn :once) [])] [x more] :no)
              (if-let [[x] [nil]] [:present x] :no)
              (if-let [[x] (seq [])] :no x)
              (if-let [[x] false] :no x)
              (if-let [[x] nil] :no)
              (if-let [[] 42] :present :no)])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[nil nil] [:present nil] :outer :outer nil :present]"
    );
    assert_eq!(output, b":once\n");
}

#[test]
fn captures_then_bindings_without_exposing_them_to_else() {
    let (result, _) = evaluate(
        r#"(defn build [x input]
               (if-let [[x y & more] input]
                 (fn [] [x y more])
                 (fn [] x)))
           [((build :outer [1 2 3 4]))
            ((build :outer '(1)))
            ((build :outer nil))
            (if-let [[x x] [1 2]] x)]"#,
    );
    assert_eq!(result.unwrap(), "[[1 2 (3 4)] [1 nil nil] :outer 2]");
}

#[test]
fn both_branches_keep_tail_recur_in_the_current_scope() {
    let source = r#"
(defn step [n]
  (if-let [[next] (if (= n 0) [1] nil)]
    (recur next)
    (if (< n 3000) (recur (inc n)) n)))
[(step 0)
 (loop [n 0]
   (if-let [[next] (if (= n 0) '(1) nil)]
     (recur next)
     (if (< n 3000) (recur (inc n)) n)))]"#;
    let (result, _) = evaluate(source);
    assert_eq!(result.unwrap(), "[3000 3000]");
}

#[test]
fn rejects_malformed_bindings_before_initializer_effects() {
    for (source, message) in [
        (
            "(if-let [[[x]] (do (prn :init) [[1]])] x)",
            "vector binding requires simple symbol names",
        ),
        (
            "((fn [] (if-let [[x & tail extra] (do (prn :init) [1])] x)))",
            "vector binding requires one final name after &",
        ),
        (
            "(if-let [x (do (prn :init) true)] x :else :extra)",
            "if-let allows only one else branch",
        ),
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{error}");
        assert!(output.is_empty(), "{output:?}");
    }
}

#[test]
fn validates_recur_in_if_let_before_running_loop_initializers() {
    for body in [
        "(if-let [x (recur 1)] x 0)",
        "(if-let [x false] :unused (+ (recur 1) 2))",
    ] {
        let (result, output) = evaluate(&format!("(loop [n (do (prn :start) 0)] {body})"));
        let error = result.unwrap_err();
        assert!(
            error.contains("Can only recur from tail position"),
            "{error}"
        );
        assert!(output.is_empty(), "{output:?}");
    }
}

#[test]
fn respects_a_macro_that_shadows_if_let_inside_a_script_loop() {
    let (result, _) = evaluate(
        "(defmacro if-let [expression] expression)\n\
         (loop [n 0] (if (< n 3) (if-let (recur (inc n))) n))",
    );
    assert_eq!(result.unwrap(), "3");
}

#[test]
fn seq_and_empty_work_through_builtins_and_indirect_calls() {
    let (result, _) = evaluate(
        "((fn [s e] [(s nil) (s []) (s '(1 2)) (s [1 2]) (e {}) (e {:a 1}) (e nil)]) seq empty?)",
    );
    assert_eq!(result.unwrap(), "[nil nil (1 2) (1 2) true false true]");
}
