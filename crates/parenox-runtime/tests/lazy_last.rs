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
fn known_map_demands_the_discarded_last_value_before_returning() {
    let (result, output) = evaluate(
        r#"(defn echo [x] (prn x) x)
           (defn drop-last [f xs] (f xs))
           (def xs (map echo '(1 2 nil)))
           (prn (drop-last butlast xs))
           [(last xs) (butlast xs) (last (map echo nil))
            (butlast (map echo '(42)))]"#,
    );
    assert_eq!(result.unwrap(), "[nil (1 2) nil nil]");
    assert_eq!(output, b"1\n2\nnil\n(1 2)\n42\n");
}

#[test]
fn prefixed_apply_rest_keeps_all_but_the_final_value_across_both_parts() {
    let (result, output) = evaluate(
        r#"(defn echo [x] (prn x) x)
           (defn finish [head & remaining]
             (prn head)
             [(last remaining) (butlast remaining)])
           (apply finish :head :a :b (map echo '(1 2 3)))"#,
    );
    assert_eq!(result.unwrap(), "[3 (:a :b 1 2)]");
    assert_eq!(output, b":head\n1\n2\n3\n");
}

#[test]
fn unknown_sequences_realize_the_empty_terminal_thunk_once() {
    let (result, output) = evaluate(
        r#"(defn sample [tag last-value]
             (cons nil (lazy-seq
               (prn tag)
               (cons last-value (lazy-seq (prn :terminal) nil)))))
           (def xs (sample :last nil))
           (def ys (sample :butlast :discarded))
           (prn :created)
           [(last xs) (last xs) (butlast ys) (butlast ys)]"#,
    );
    assert_eq!(result.unwrap(), "[nil nil (nil) (nil)]");
    assert_eq!(output, b":created\n:last\n:terminal\n:butlast\n:terminal\n");
}

#[test]
fn a_productive_cycle_does_not_allow_unbounded_butlast_allocation() {
    let (result, _) = evaluate("(def xs nil) (def xs (cons 1 (lazy-seq xs))) (butlast xs)");
    assert!(result.unwrap_err().contains("Parenox butlast item limit"));
}

#[test]
fn last_observes_deadline_even_while_traversing_realized_cells() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["(def xs nil) (def xs (cons 1 (lazy-seq xs))) (last xs)".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        finished.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must stop traversing a cyclic sequence at the deadline"),
        Some(124)
    );
}
