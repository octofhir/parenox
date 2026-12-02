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
fn sequence_probes_one_value_then_publishes_chunk_with_lookahead_and_memo() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(defn trace [rf]
             (prn :setup)
             (fn ([acc] (prn :complete acc) (rf acc))
                 ([acc x] (prn x) (rf acc x))))
           (def data (loop [n 0 xs []] (if (< n 35) (recur (inc n) (conj xs n)) xs)))
           (def xs (sequence trace data))
           (prn :constructed)
           (prn :first (first xs))
           [(last xs) (first xs) (count xs)]"#,
    );
    assert_eq!(result.unwrap(), "[34 0 35]");
    let expected = format!(
        ":setup\n0\n:constructed\n{}:first 0\n33\n34\n:complete nil\n",
        (1..=32)
            .map(|value| format!("{value}\n"))
            .collect::<String>()
    );
    assert_eq!(output, expected.as_bytes());
}

#[test]
fn setup_and_completion_can_emit_and_reduced_finishes_immediately() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(defn xf [rf]
             (prn [(rf) (rf :seed)])
             (rf :discard :setup)
             (fn ([acc] (prn :complete acc) (rf acc :completed))
                 ([acc x]
                  (prn :step acc x)
                  (if (= x 0) :ignored
                    (do (prn [(rf :a nil) (rf :b false)]) (reduced :ignored))))))
           (def xs (sequence xf [0 1 :unreached]))
           (prn :constructed)
           [(first xs) (second xs) (first (nnext xs)) (last xs) (count xs)]"#,
    );
    assert_eq!(result.unwrap(), "[:setup nil false :completed 4]");
    assert_eq!(
        output,
        b"[nil :seed]\n:constructed\n:step nil 0\n:step nil 1\n[:a :b]\n:complete nil\n"
    );

    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(defn xf [rf] (fn ([a] (prn :complete) (rf a :only))
                                ([a x] (prn :unreached) (rf a x))))
           (def xs (sequence xf nil)) (prn :constructed)
           [(first xs) (count xs) (last xs)]"#,
    );
    assert_eq!(result.unwrap(), "[:only 1 :only]");
    assert_eq!(output, b":complete\n:constructed\n");
}

#[test]
fn nested_producers_keep_emitted_values_separate_and_escaped_sink_errors() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(def escaped (volatile! nil))
           (defn outer [rf]
             (vreset! escaped rf)
             (fn ([acc] (rf acc))
                 ([acc x] (rf acc (first (sequence identity [x]))))))
           (def xs (sequence outer [8 9]))
           (prn [(first xs) (last xs)])
           (@escaped nil :unreached)"#,
    );
    assert!(result.unwrap_err().contains("outside its active producer"));
    assert_eq!(output, b"[8 9]\n");

    let (result, _) = evaluate(
        &mut Engine::default(),
        r#"(defn transform [outer]
             (fn ([acc] (outer acc))
                 ([acc x]
                  (let [inner (sequence (fn [rf] (outer acc :outer-only) rf) [x])]
                    (outer acc [:outer (first inner)])))))
           (let [xs (sequence transform [7])] [(first xs) (second xs) (count xs)])"#,
    );
    assert_eq!(result.unwrap(), "[:outer-only [:outer 7] 2]");
}

#[test]
fn failed_producer_does_not_repeat_effects_or_invalidate_other_sequences() {
    let mut engine = Engine::default();
    let (result, output) = evaluate(
        &mut engine,
        r#"(defn broken [rf]
              (fn ([a] (rf a)) ([a x] (prn x) (if (= x 1) (first false) (rf a x)))))
           (def bad (sequence broken [0 1 2]))
           (def good (sequence identity [6 7]))
           nil"#,
    );
    assert_eq!(result.unwrap(), "nil");
    assert_eq!(output, b"0\n");
    let (result, output) = evaluate(&mut engine, "(first bad)");
    assert!(result.is_err());
    assert_eq!(output, b"1\n");
    let (result, output) = evaluate(&mut engine, "(first bad)");
    assert!(
        result
            .unwrap_err()
            .contains("cannot resume a failed sequence")
    );
    assert!(output.is_empty());
    assert_eq!(evaluate(&mut engine, "(last good)").0.unwrap(), "7");
}

#[test]
fn unary_keeps_lazy_handles_unforced_and_binary_limits_are_explicit() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(let [s (lazy-seq (prn :forced) [1]) t (sequence s)]
             (prn :before) [(sequence nil) (sequence []) (first t) (first s)])"#,
    );
    assert_eq!(result.unwrap(), "[() () 1 1]");
    assert_eq!(output, b":before\n:forced\n");
    for (source, message) in [
        (
            "(sequence identity [] [])",
            "only supports one input collection",
        ),
        (
            "(sequence identity (lazy-seq (prn :unreached) [1]))",
            "sequence source supports",
        ),
        (
            "(sequence (fn [rf] (rf nil :buffered) 1) [2])",
            "transducer must return a supported function",
        ),
    ] {
        let (result, output) = evaluate(&mut Engine::default(), source);
        assert!(result.unwrap_err().contains(message));
        assert!(output.is_empty());
    }
}

#[test]
fn transducer_callback_observes_deadline_without_host_recursion() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let source = "(sequence (fn [rf] (fn [a x] (loop [] (recur)))) [1])";
        let error = Engine::default()
            .eval(
                &[source.to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        finished.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must stop a tight loop in a transducer callback"),
        Some(124)
    );
}

#[test]
fn sequence_limits_count_cached_and_buffered_values_across_producers() {
    let (result, _) = evaluate(
        &mut Engine::default(),
        r#"(defn emit-many [rf]
             (loop [n 0]
               (if (< n 262144) (do (rf nil n) (recur (inc n))) rf)))
           (def kept (sequence emit-many nil))
           (first kept)
           (sequence identity [1])"#,
    );
    assert!(
        result
            .unwrap_err()
            .contains("sequence emission limit (262144)")
    );

    let (result, _) = evaluate(
        &mut Engine::default(),
        "(loop [n 0] (if (< n 1024) (do (sequence identity nil) (recur (inc n))) n))
         (sequence identity nil)",
    );
    assert!(
        result
            .unwrap_err()
            .contains("sequence producer limit (1024)")
    );
}
