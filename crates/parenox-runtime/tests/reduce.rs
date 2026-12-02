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
fn folds_in_order_and_stops_before_touching_later_items() {
    let (result, output) = evaluate(
        r#"(defn step
              ([] :empty)
              ([acc x] (prn x) (if (= x 3) (ensure-reduced acc) (+ acc x))))
          [(reduce step nil) (reduce step '(1 2 3 4)) (reduce step 10 [1 2 3 4])
           (reduce nil [:singleton]) (reduce nil :initial [])]"#,
    );
    assert_eq!(result.unwrap(), "[:empty 3 13 :singleton :initial]");
    assert_eq!(output, b"2\n3\n1\n2\n3\n");
}

#[test]
fn leaves_seeds_and_empty_callback_results_wrapped_and_unwraps_only_one_layer() {
    let (result, output) = evaluate(
        r#"(let [wrapped (reduced 7)
                 nested (reduced wrapped)
                 step (fn [_ x] (reduced (reduced x)))]
             [(= wrapped (ensure-reduced wrapped))
              (= wrapped (reduced 7))
              (= wrapped (unreduced nested))
              (= wrapped (reduce + wrapped []))
              (= wrapped (reduce + [wrapped]))
              (= wrapped (reduce (fn [] wrapped) []))
              (reduced? (reduce step nil [9 10]))
              (unreduced (reduce step nil [9 10]))
              (reduced? (reduce (fn [_ x] (ensure-reduced (reduced x))) nil [9]))])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[true false true true true true true 9 false]"
    );
    assert!(output.is_empty());
}

#[test]
fn composes_nested_reductions_and_indirect_builtin_reducers() {
    let (result, output) = evaluate(
        r#"(defn subtotal [acc values] (+ acc (reduce + values)))
           ((fn [fold]
              [(fold subtotal 0 [[1 2] [3 4]]) (+ 100 (reduce reduce + [[20 22]]))])
            reduce)"#,
    );
    assert_eq!(result.unwrap(), "[10 142]");
    assert!(output.is_empty());
}

#[test]
fn reports_reduction_argument_and_callback_errors_at_the_original_span() {
    let (result, output) = evaluate("(reduce (do (prn :reducer) +))");
    assert!(
        result
            .unwrap_err()
            .contains("<expr:1>:1:1: Wrong number of args (1) passed to: reduce")
    );
    assert_eq!(output, b":reducer\n");

    let (result, _) = evaluate("(reduce + :unsupported)");
    let error = result.unwrap_err();
    assert!(
        error.contains("reduce supports nil, lists and vectors"),
        "{error}"
    );

    let (result, _) = evaluate("(defn callback [_ x]\n  (inc x))\n(reduce callback 0 [:bad])");
    let error = result.unwrap_err();
    assert!(error.contains("<expr:1>:2:3: Expected Long"), "{error}");
}

#[test]
fn repeated_wrapping_cannot_exceed_the_value_depth_limit() {
    let (result, _) =
        evaluate("((fn grow [x n] (if (< n 1000) (recur (reduced x) (inc n)) x)) nil 0)");
    let error = result.unwrap_err();
    assert!(
        error.contains("Parenox value nesting limit exceeded"),
        "{error}"
    );
}

#[test]
fn callbacks_share_the_vm_call_depth_limit() {
    let (result, _) =
        evaluate("(defn descend [n] (reduce (fn [_ x] (descend x)) nil [n]))\n(descend 0)");
    let error = result.unwrap_err();
    assert!(error.contains("Parenox call depth limit"), "{error}");
}

#[test]
fn tight_recur_in_a_reducer_observes_the_run_deadline() {
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["(reduce (fn [a b] (recur a b)) nil [1])".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        done.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("the VM must return from a tight loop in a reducer"),
        Some(124)
    );
}
