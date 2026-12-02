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
fn stops_at_the_next_retained_list_item_and_keeps_false() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(defn select [x] (prn x) (if (= x 1) false (if (= x 3) :three nil)))
           (def kept (keep select '(0 1 2 3 4)))
           (prn :created)
           (prn [:first (first kept)])
           (prn [:next (first (next kept))])
           [(first kept) (last kept) (count kept)]"#,
    );
    assert_eq!(result.unwrap(), "[false :three 2]");
    assert_eq!(
        output,
        b":created\n0\n1\n[:first false]\n2\n3\n[:next :three]\n4\n"
    );
}

#[test]
fn keeps_original_vector_chunk_boundaries_in_a_tail_view() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(def input (loop [n 0 xs []] (if (< n 40) (recur (inc n) (conj xs n)) xs)))
           (def view (loop [n 0 s (seq input)] (if (< n 30) (recur (inc n) (next s)) s)))
           (def kept (keep (fn [x] (prn x)
                            (if (= x 31) :first (if (= x 32) false (if (= x 35) :again nil)))) view))
           (prn :created)
           (prn (first kept))
           (let [tail (rest kept)]
             (prn :rest)
             (prn (first tail))
             [(second tail) (first (nnext kept)) (count kept)])"#,
    );
    assert_eq!(result.unwrap(), "[:again :again 3]");
    assert_eq!(
        output,
        b":created\n30\n31\n:first\n:rest\n32\n33\n34\n35\n36\n37\n38\n39\nfalse\n"
    );
}

#[test]
fn skips_a_whole_discarded_chunk_and_handles_empty_sources_without_callbacks() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(def input (loop [n 0 xs []] (if (< n 40) (recur (inc n) (conj xs n)) xs)))
           (def kept (keep (fn [x] (prn x) (if (= x 32) x nil)) input))
           (prn :created)
           [(first kept) (count kept) (seq (keep nil nil)) (rest (keep nil []))
            (if (keep nil {}) :truthy :falsey)]"#,
    );
    assert_eq!(result.unwrap(), "[32 1 nil () :truthy]");
    let expected = format!(
        ":created\n{}",
        (0..40)
            .map(|value| format!("{value}\n"))
            .collect::<String>()
    );
    assert_eq!(output, expected.as_bytes());
}

#[test]
fn failed_demand_leaves_no_partial_chunk_but_does_not_replay_completed_skips() {
    for (source, retry) in [("'(0 1)", &b"1\n"[..]), ("[0 1]", &b"0\n1\n"[..])] {
        let mut engine = Engine::default();
        let (result, output) = evaluate(
            &mut engine,
            &format!(
                "(def kept (keep (fn [x] (prn x) (if (= x 1) (first false) nil)) {source}))
                 (first kept)"
            ),
        );
        assert!(result.is_err());
        assert_eq!(output, b"0\n1\n");
        let (result, output) = evaluate(&mut engine, "(first kept)");
        assert!(result.is_err());
        assert_eq!(output, retry);
    }
}

#[test]
fn keep_defers_source_validation_and_refuses_recursive_demand() {
    for source in ["42", "(lazy-seq (prn :never) [1])", "(map identity [1])"] {
        let (result, output) = evaluate(
            &mut Engine::default(),
            &format!("(def kept (keep identity {source})) (prn :created) (first kept)"),
        );
        assert!(result.unwrap_err().contains("Parenox keep source supports"));
        assert_eq!(output, b":created\n");
    }
    let (result, _) = evaluate(
        &mut Engine::default(),
        "(def kept nil) (def kept (keep (fn [x] (first kept)) '(1))) (first kept)",
    );
    assert!(
        result
            .unwrap_err()
            .contains("recursive lazy sequence realization")
    );
}

#[test]
fn keep_callback_observes_deadline_in_the_same_vm() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["(first (keep (fn [x] (loop [] (recur))) [1]))".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        finished.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must stop a tight loop in a keep callback"),
        Some(124)
    );
}
