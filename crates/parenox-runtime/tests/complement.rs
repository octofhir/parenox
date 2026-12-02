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
fn forwards_all_arities_then_negates_clojure_truthiness() {
    let (result, output) = evaluate(
        r#"(defn predicate
              ([] nil)
              ([x] (prn x) x)
              ([x y] (prn x y) [])
              ([x y & xs] (prn x y (count xs)) false))
           (def invert (complement predicate))
           [(invert) (invert 0) (invert nil) (invert 1 2) (invert :a :b :c :d)]"#,
    );
    assert_eq!(result.unwrap(), "[true false true false true]");
    assert_eq!(output, b"0\nnil\n1 2\n:a :b 2\n");
}

#[test]
fn captures_the_predicate_value_without_freezing_its_var_reads() {
    let (result, output) = evaluate(
        r#"(def truth nil)
           (defn predicate [] truth)
           (def invert ((fn [negate] (negate predicate)) complement))
           (defn predicate [] true)
           (def first-result (invert))
           (def truth true)
           [first-result (invert)]"#,
    );
    assert_eq!(result.unwrap(), "[true false]");
    assert!(output.is_empty());
}

#[test]
fn checks_arity_and_invalid_predicates_after_argument_effects() {
    let (result, output) = evaluate("(complement (prn :first) (prn :second))");
    assert!(
        result
            .unwrap_err()
            .contains("Wrong number of args (2) passed to: complement")
    );
    assert_eq!(output, b":first\n:second\n");

    let (result, output) = evaluate("(def f (complement nil)) (prn :created) (f (prn :arg))");
    assert!(result.unwrap_err().contains("complement predicate"));
    assert_eq!(output, b":created\n:arg\n");

    let (result, output) = evaluate("((complement (fn [x] x)) (prn :a) (prn :b))");
    assert!(result.unwrap_err().contains("Wrong number of args (2)"));
    assert_eq!(output, b":a\n:b\n");
}

#[test]
fn complement_does_not_open_an_unbounded_native_call_stack() {
    let (result, _) = evaluate(
        "(defn descend [x] ((complement descend) x))
         (descend 0)",
    );
    assert!(result.unwrap_err().contains("Parenox call depth limit"));

    let (result, _) = evaluate(
        "(loop [f (fn [x] x) n 0]
           (if (< n 200) (recur (complement f) (inc n)) f))",
    );
    assert!(result.unwrap_err().contains("Parenox value nesting limit"));
}

#[test]
fn a_wrapped_predicate_observes_the_run_deadline() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["((complement (fn [] (recur))))".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        finished.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must return from a tight loop in a complement predicate"),
        Some(124)
    );
}
