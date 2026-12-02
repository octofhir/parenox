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
fn short_circuits_left_to_right_on_nil_or_false() {
    let (result, output) = evaluate(
        r#"(defn predicate [x] (prn x) x)
           [(every? predicate (next [99 0 [] nil :skip]))
            ((fn [check] (check predicate '(1 false :skip))) every?)]"#,
    );
    assert_eq!(result.unwrap(), "[false false]");
    assert_eq!(output, b"0\n[]\nnil\n1\nfalse\n");
}

#[test]
fn empty_and_truthy_results_do_not_require_a_boolean_predicate() {
    let (result, output) = evaluate(
        r#"[(every? nil nil) (every? 42 []) (every? nil {}) (every? nil '())
            (every? (fn [_] (reduced false)) [1])
            (every? (fn [x] x) [0 []])]"#,
    );
    assert_eq!(result.unwrap(), "[true true true true true true]");
    assert!(output.is_empty());
}

#[test]
fn maps_deliver_real_entries_and_map_entries_deliver_two_values() {
    let (result, output) = evaluate(
        r#"[(every? (fn [entry]
                       (prn (key entry) (val entry))
                       (instance? clojure.lang.MapEntry entry))
                     {:b 2 :a nil})
            (every? (fn [item] (prn item) item) (find {:key 42} :key))]"#,
    );
    assert_eq!(result.unwrap(), "[true true]");
    assert_eq!(output, b":b 2\n:a nil\n:key\n42\n");
}

#[test]
fn uses_existing_dispatch_for_apply_reduce_and_recursive_callbacks() {
    let (result, _) = evaluate(
        r#"[(apply every? (fn [x] x) [[1 2]])
            (reduce every? (fn [x] (not (zero? x))) [[1 2]])]"#,
    );
    assert_eq!(result.unwrap(), "[true true]");

    let (result, _) = evaluate("(defn descend [n] (every? (fn [x] (descend x)) [n]))\n(descend 0)");
    assert!(result.unwrap_err().contains("Parenox call depth limit"));
}

#[test]
fn rejects_wrong_arity_and_invalid_input_after_evaluating_arguments() {
    let (result, output) = evaluate("(every? (do (prn :pred) nil))");
    assert!(
        result
            .unwrap_err()
            .contains("<expr:1>:1:1: Wrong number of args (1) passed to: every?")
    );
    assert_eq!(output, b":pred\n");

    let (result, _) = evaluate("(every? nil false)");
    assert!(
        result
            .unwrap_err()
            .contains("every? supports nil, lists, vectors, map entries and maps")
    );

    let (result, _) = evaluate("(every? nil [1])");
    assert!(result.unwrap_err().contains("cannot call every? predicate"));
}

#[test]
fn a_tight_predicate_observes_the_run_deadline() {
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["(every? (fn [x] (recur x)) [1])".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        done.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must return from a tight loop in an every? predicate"),
        Some(124)
    );
}
