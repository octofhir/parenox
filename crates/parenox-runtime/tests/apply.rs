use std::io;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn spreads_only_the_final_value_and_dispatches_the_resulting_arity() {
    let (result, output) = evaluate(
        r#"(defn choose
              ([x y] [:fixed x y])
              ([x y & more] [:variadic x y more]))
           (defn compiled [invoke items]
             [:staged (invoke choose 5 items) :after])
           [(apply choose '(1 2)) (apply choose 1 2 nil)
            (apply choose 1 (next [0 2 3 4]))
            (compiled apply '(6 7))
            (apply vector :a :b :c :d :e (next '(skip :x :y)))
            (apply vector nil) (apply (fn [& xs] xs) [])
            (apply vector (find {:k 42} :k))]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[:fixed 1 2] [:fixed 1 2] [:variadic 1 2 (3 4)] [:staged [:variadic 5 6 (7)] :after] [:a :b :c :d :e :x :y] [] nil [:k 42]]"
    );
    assert!(output.is_empty());
}

#[test]
fn forwards_apply_reduce_and_stateful_calls_through_the_dispatcher() {
    let (result, output) = evaluate(
        r#"[(apply apply [apply [vector [1 2]]])
            (reduce apply vector [[1 2 3]])
            (apply reduce + 0 [[1 2 3]])
            (apply reduce + [(find {20 22} 20)])
            (let [t (transient {})
                  changed (apply assoc! t :x [42])]
              [(apply get t [:x]) (apply persistent! [changed])])]"#,
    );
    assert_eq!(result.unwrap(), "[[1 2] [1 2 3] 6 42 [42 {:x 42}]]");
    assert!(output.is_empty());
}

#[test]
fn evaluates_arguments_once_before_validating_apply_or_callee_arity() {
    let (result, output) = evaluate(
        r#"(defn one [x] x)
           (apply (do (prn :target) one) (do (prn :prefix) 0) (do (prn :tail) [1]))"#,
    );
    let error = result.unwrap_err();
    assert!(
        error.contains("<expr:1>:2:12: Wrong number of args (2) passed to: one"),
        "{error}"
    );
    assert_eq!(output, b":target\n:prefix\n:tail\n");

    let (result, output) = evaluate("(apply (do (prn :target) +))");
    assert!(
        result
            .unwrap_err()
            .contains("Wrong number of args (1) passed to: apply")
    );
    assert_eq!(output, b":target\n");
}

#[test]
fn rejects_unsupported_apply_targets_and_final_arguments() {
    for (source, message) in [
        ("(apply 42 nil)", "apply requires a supported function"),
        (
            "((fn [] (apply vector {:k 1})))",
            "apply supports nil, lists, vectors and map entries as its final argument",
        ),
        (
            "(apply vector false)",
            "apply supports nil, lists, vectors and map entries as its final argument",
        ),
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{error}");
        assert!(output.is_empty(), "{output:?}");
    }
}

#[test]
fn nested_apply_does_not_remove_the_limit_for_real_function_calls() {
    let (result, _) = evaluate(
        r#"(let [args (loop [n 0 args [+ [1 2]]]
                        (if (< n 100) (recur (inc n) [apply args]) args))]
             (apply apply args))"#,
    );
    assert_eq!(result.unwrap(), "3");

    let (result, _) = evaluate("(defn descend [n] (apply descend [n]))\n(descend 0)");
    assert!(result.unwrap_err().contains("Parenox call depth limit"));
}

#[test]
fn deadline_applies_to_the_function_called_through_nested_apply() {
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["(apply apply [(fn [] (recur)) nil])".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        done.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must return from a tight loop called by apply"),
        Some(124)
    );
}
