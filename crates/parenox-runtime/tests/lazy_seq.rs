use std::io;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use parenox_runtime::Engine;

fn evaluate(engine: &mut Engine, source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = engine
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn defers_compiled_bodies_then_shares_the_memo_between_demands() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(defn make [x] (lazy-seq (prn :outer) (lazy-seq (prn :inner) [x 42])))
           (def pending (make 41))
           (def absent (lazy-seq))
           (prn :created)
           [(if absent :truthy :falsey) (seq absent) (rest absent) (next absent)
            (first pending) (second pending) (count pending) (empty? pending)
            (seq pending) (rest pending)]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[:truthy nil () nil 41 42 2 false (41 42) (42)]"
    );
    assert_eq!(output, b":created\n:outer\n:inner\n");
}

#[test]
fn a_failed_nested_thunk_retries_without_replaying_the_outer_body() {
    let mut engine = Engine::default();
    let (result, output) = evaluate(
        &mut engine,
        "(def x (lazy-seq (prn :outer) (lazy-seq (prn :inner) (first false)))) (first x)",
    );
    assert!(result.is_err());
    assert_eq!(output, b":outer\n:inner\n");

    let (result, output) = evaluate(&mut engine, "(first x)");
    assert!(result.is_err());
    assert_eq!(output, b":inner\n");
    assert_eq!(
        evaluate(&mut engine, "(first (lazy-seq [7]))").0.unwrap(),
        "7"
    );
}

#[test]
fn rejects_reentry_before_a_head_but_can_read_a_productive_cycle() {
    for source in [
        "(def xs nil) (def xs (lazy-seq (first xs))) (first xs)",
        "(def xs nil) (def xs (lazy-seq xs)) (seq xs)",
    ] {
        let error = evaluate(&mut Engine::default(), source).0.unwrap_err();
        assert!(
            error.contains("Parenox recursive lazy sequence realization is unsupported"),
            "{error}"
        );
    }
    let (result, _) = evaluate(
        &mut Engine::default(),
        "(def xs nil) (def xs (concat [1] (lazy-seq xs))) [(first xs) (second xs) (first (nnext xs))]",
    );
    assert_eq!(result.unwrap(), "[1 1 1]");
}

#[test]
fn realizes_a_chain_of_wrappers_iteratively() {
    let (result, _) = evaluate(
        &mut Engine::default(),
        "(let [xs (loop [left 300 xs '(:leaf)]
                    (if (< 0 left) (recur (- left 1) (lazy-seq xs)) xs))]
           [(first xs) (count xs)])",
    );
    assert_eq!(result.unwrap(), "[:leaf 1]");
}

#[test]
fn thunk_execution_obeys_the_callers_deadline() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["(first (lazy-seq (loop [] (recur))))".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        finished.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must return from a tight loop in a lazy thunk"),
        Some(124)
    );
}

#[test]
fn rest_returns_a_printable_empty_list_at_the_end_of_a_known_map() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        "(defn echo [x] (prn x) x)
         (def xs (map echo '(1)))
         (def wrapped (lazy-seq xs))
         [(rest xs) (rest wrapped) (rest (map echo nil))]",
    );
    assert_eq!(result.unwrap(), "[() () ()]");
    assert_eq!(output, b"1\n");
}
