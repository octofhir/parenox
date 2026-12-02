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
fn nil_and_false_are_distinct_and_conj_keeps_the_original_set() {
    let (result, output) = evaluate(
        r#"(defn remember [seen x]
              (if (contains? @seen x) false (do (vswap! seen conj x) true)))
           (let [original #{nil} seen (volatile! original)]
             [(remember seen false) (remember seen nil) (remember seen false)
              (contains? @seen nil) (contains? @seen false) (contains? original false)
              (= @seen #{false nil}) (not= @seen [nil false])])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[true false false true true false true true]"
    );
    assert!(output.is_empty());
    assert_eq!(evaluate("(conj #{:b :a} :c :a)").0.unwrap(), "#{:b :a :c}");
}

#[test]
fn set_equality_follows_nested_map_sequence_and_set_equivalence() {
    let (result, _) = evaluate(
        r#"(defn singleton [x] #{x})
           (let [item {:a [1 2] :b #{:one :two}}
                 same {:b #{:two :one} :a '(1 2)}
                 different {:b #{:two :one} :a '(1 3)}
                 quoted '#{word [3] (1 2)}]
             [(= (singleton item) (singleton same))
              (not= (singleton item) (singleton different))
              (contains? (singleton item) same)
              (= (singleton item) (conj (singleton item) same))
              (contains? quoted 'word) (contains? quoted [1 2])
              (= quoted '#{[1 2] [3] word})])"#,
    );
    assert_eq!(result.unwrap(), "[true true true true true true true]");
}

#[test]
fn equality_reuses_completed_comparisons_of_shared_nested_sets() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let source = r#"(defn dag [leaf]
                           (loop [i 0 node leaf]
                             (if (< i 27) (recur (inc i) #{[:a node] [:b node]}) node)))
                        [(= (dag :same) (dag :same)) (not= (dag :a) (dag :b))]"#;
        finished.send(evaluate(source).0).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("set equality should not repeatedly traverse shared subtrees")
            .unwrap(),
        "[true true]"
    );
}

#[test]
fn reader_rejects_repeated_forms_but_runtime_duplicates_wait_for_all_effects() {
    let (result, output) = evaluate("(prn :before) '#{[1 2] (1 2)} (prn :unreached)");
    assert!(
        result
            .unwrap_err()
            .contains("Duplicate element in set literal")
    );
    assert_eq!(output, b":before\n");

    let literal = "#{(do (prn :left) [1 2]) (do (prn :right) '(1 2)) (do (prn :later) 3)}";
    for source in [literal.to_owned(), format!("((fn [] {literal}))")] {
        let (result, output) = evaluate(&source);
        assert!(result.unwrap_err().contains("Duplicate key:"));
        assert_eq!(output, b":left\n:right\n:later\n");
    }
}

#[test]
fn rejects_unsupported_members_without_forcing_and_keeps_operations_explicit() {
    let source = "(contains? #{} {:a [(lazy-seq (prn :never) '(1))]})";
    let (result, output) = evaluate(source);
    assert!(result.unwrap_err().contains("Parenox set members support"));
    assert!(output.is_empty());
    assert!(
        evaluate("(get #{1} 1)")
            .0
            .unwrap_err()
            .contains("Parenox set lookup supports contains? only")
    );
}

#[test]
fn checks_set_capacity_and_nesting_without_penalizing_idempotent_updates() {
    let init = "(def full (loop [n 0 s #{}] (if (< n 256) (recur (inc n) (conj s n)) s)))";
    let (result, _) = evaluate(&format!("{init} (= full (conj full 255))"));
    assert_eq!(result.unwrap(), "true");
    let (result, _) = evaluate(&format!("{init} (conj full 256)"));
    assert!(result.unwrap_err().contains("Parenox set item limit (256)"));
    let (result, _) = evaluate("(loop [n 0 s #{}] (if (< n 128) (recur (inc n) (conj #{} s)) s))");
    assert!(result.unwrap_err().contains("value nesting limit"));
}

#[test]
fn duplicate_error_does_not_render_a_large_shared_collection() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let source = r#"(let [node (loop [i 0 node :leaf]
                                   (if (< i 35) (recur (inc i) [node node]) node))]
                           #{(identity node) (do node)})"#;
        finished.send(evaluate(source).0).unwrap();
    });
    let error = result
        .recv_timeout(Duration::from_secs(3))
        .expect("a duplicate must not fully print its shared subtrees")
        .unwrap_err();
    assert!(error.contains("Duplicate key:"));
    assert!(error.len() < 1024);
}
