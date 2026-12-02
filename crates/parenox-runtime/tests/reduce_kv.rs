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
fn folds_map_entries_and_vector_indexes_in_order() {
    let (result, output) = evaluate(
        r#"(defn collect [acc k v] (prn [k v]) [acc k v])
           (defn compiled [fold entries] (fold collect :start entries))
           [(reduce-kv collect :start {:b 2 :a nil})
            (compiled reduce-kv [10 nil])
            (reduce-kv nil :init nil)
            (reduce-kv nil :init {})
            (reduce-kv nil :init [])]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[[:start :b 2] :a nil] [[:start 0 10] 1 nil] :init :init :init]"
    );
    assert_eq!(output, b"[:b 2]\n[:a nil]\n[0 10]\n[1 nil]\n");
}

#[test]
fn stops_early_and_only_unwraps_one_layer_from_a_callback() {
    let (result, output) = evaluate(
        r#"(let [wrapped (reduced :seed)
                  stop (fn [_ k v] (prn k) (reduced (reduced [k v])))
                  result (reduce-kv stop nil [:x :y])]
             [(= wrapped (reduce-kv stop wrapped {}))
              (reduced? result)
              (unreduced result)])"#,
    );
    assert_eq!(result.unwrap(), "[true true [0 :x]]");
    assert_eq!(output, b"0\n");
}

#[test]
fn nested_reductions_compose_through_apply_and_keep_the_frame_limit() {
    let (result, _) = evaluate(
        r#"(apply reduce-kv
             (fn [acc _ entries]
               (+ acc (reduce-kv (fn [total _ x] (+ total x)) 0 entries)))
             0 [[{:x 10 :y 12} {:x 20}]])"#,
    );
    assert_eq!(result.unwrap(), "42");

    let (result, _) =
        evaluate("(defn descend [n] (reduce-kv (fn [_ _key x] (descend x)) nil [n]))\n(descend 0)");
    assert!(result.unwrap_err().contains("Parenox call depth limit"));
}

#[test]
fn invalid_arguments_and_callback_errors_keep_their_source() {
    let (result, output) = evaluate("(reduce-kv (do (prn :reducer) +) 0)");
    assert!(
        result
            .unwrap_err()
            .contains("<expr:1>:1:1: Wrong number of args (2) passed to: reduce-kv")
    );
    assert_eq!(output, b":reducer\n");

    let (result, _) = evaluate("(reduce-kv + 0 (find {:k 1} :k))");
    assert!(
        result
            .unwrap_err()
            .contains("reduce-kv supports nil, maps and vectors")
    );

    let (result, _) =
        evaluate("(defn callback [_ _key x]\n  (inc x))\n(reduce-kv callback nil [false])");
    let error = result.unwrap_err();
    assert!(error.contains("<expr:1>:2:3: Expected Long"), "{error}");
}

#[test]
fn a_tight_key_value_callback_observes_the_run_deadline() {
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["(reduce-kv (fn [a k v] (recur a k v)) nil [1])".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        done.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must return from a tight loop in a reduce-kv callback"),
        Some(124)
    );
}
