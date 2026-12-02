use parenox_frontend::reader::MAX_NESTING_DEPTH;
use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, String) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, String::from_utf8(output).unwrap())
}

#[test]
fn queue_mutations_are_fifo_and_leave_existing_values_unchanged() {
    let (result, output) = evaluate(
        r#"(defn edit [root push take drop]
             (let [q (push root 1 nil 3)
                   tail (drop q)
                   last (drop tail)
                   drained (drop last)]
               [(instance? clojure.lang.PersistentQueue q)
                (empty? root) (count q)
                (take q) (first q) (second q) (next q) (nnext q)
                (take tail) (seq tail) (seq last) (empty? drained)
                (instance? clojure.lang.PersistentQueue (drop drained))
                (seq q) (seq (push tail :end))
                (peek nil) (pop nil)]))
           (edit clojure.lang.PersistentQueue/EMPTY conj peek pop)"#,
    );
    assert_eq!(
        result.unwrap(),
        "[true true 3 1 1 nil (nil 3) (3) nil (nil 3) (3) true true (1 nil 3) (nil 3 :end) nil nil]"
    );
    assert!(output.is_empty());
}

#[test]
fn queue_equality_uses_items_and_queue_updates_preserve_target_metadata() {
    let (result, _) = evaluate(
        r#"(let [root clojure.lang.PersistentQueue/EMPTY
                 q (with-meta (into root [4 5]) {:tag :kept})
                 tagged-empty (empty q)
                 copy (into (with-meta root {:tag :new}) q)
                 after (conj (pop q) 6)]
             [(= q [4 5]) (= '(4 5) q) (= q copy) (= root [])
              (meta q) (meta tagged-empty) (meta (pop tagged-empty))
              (meta copy) (meta after) (meta (seq q))
              (meta (with-meta q nil))
              (seq copy) (seq after) (into [] q)])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[true true true true {:tag :kept} {:tag :kept} {:tag :kept} {:tag :new} {:tag :kept} nil nil (4 5) (5 6) [4 5]]"
    );
}

#[test]
fn into_queues_retains_map_entries_and_queue_sequences_are_unchunked() {
    let (result, output) = evaluate(
        r#"(let [root clojure.lang.PersistentQueue/EMPTY
                 entries (into root {:a 1 :b 2})
                 xs (map (fn [x] (prn x) x) (seq (into root [1 2 3])))]
             (prn :first (first xs))
             (prn :second (second xs))
             (prn :again (first xs))
             [(instance? clojure.lang.MapEntry (peek entries))
              (instance? clojure.lang.PersistentQueue (seq entries))
              (into {} entries) (seq entries) (count xs)])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[true false {:a 1, :b 2} ([:a 1] [:b 2]) 3]"
    );
    assert_eq!(output, "1\n:first 1\n2\n:second 2\n:again 1\n3\n");
}

#[test]
fn raw_queue_printing_and_queue_nesting_limits_are_explicit() {
    for source in [
        "clojure.lang.PersistentQueue/EMPTY",
        "(prn [:nested clojure.lang.PersistentQueue/EMPTY])",
        "(str clojure.lang.PersistentQueue/EMPTY)",
    ] {
        let (result, output) = evaluate(source);
        assert!(result.unwrap_err().contains("printing PersistentQueue"));
        assert!(output.is_empty());
    }
    let (result, _) = evaluate(&format!(
        r#"(let [deep (loop [n 0 x nil]
                        (if (< n {MAX_NESTING_DEPTH}) (recur (inc n) [x]) x))]
             (conj clojure.lang.PersistentQueue/EMPTY deep))"#
    ));
    assert!(
        result
            .unwrap_err()
            .contains("Parenox value nesting limit exceeded")
    );
}
