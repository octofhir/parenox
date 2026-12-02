use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn nil_and_eager_tails_make_printable_ordered_lists() {
    let (result, output) = evaluate(
        r#"(let [m {:a nil :b false}
                 xs (cons :header m)
                 e (first (rest xs))]
             [(cons nil nil) (cons 1 [2 3]) (= (cons nil '(1)) '(nil 1))
              (first xs) (instance? clojure.lang.MapEntry e) (key e) (val e)
              (key (first (nnext xs))) (count xs) (seq (lazy-seq m))])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[(nil) (1 2 3) true :header true :a nil :b 3 ([:a nil] [:b false])]"
    );
    assert!(output.is_empty());
}

#[test]
fn cons_first_and_rest_preserve_deferred_thunk_until_next_demands_it() {
    let (result, output) = evaluate(
        r#"(defn make [] (cons nil (lazy-seq (prn :tail) [2 3])))
           (def xs (make))
           (prn :created)
           (prn [:head (first xs) (empty? xs)])
           (def tail (rest xs))
           (prn :rest)
           (prn [:next (first (next xs)) (first tail)])
           [(second xs) (first (nnext xs)) (count xs)]"#,
    );
    assert_eq!(result.unwrap(), "[2 3 3]");
    assert_eq!(
        output,
        b":created\n[:head nil false]\n:rest\n:tail\n[:next 2 2]\n"
    );
}

#[test]
fn lazy_map_tail_shares_chunked_realization_without_forcing_on_rest() {
    let (result, output) = evaluate(
        r#"(def data
              (loop [n 0 xs []] (if (< n 40) (recur (inc n) (conj xs n)) xs)))
           (defn echo [x] (prn x) x)
           (def xs (cons :header (map echo data)))
           (def tail (rest xs))
           (prn [:before (first xs)])
           [(first (next xs)) (second xs) (first tail)]"#,
    );
    assert_eq!(result.unwrap(), "[0 0 0]");
    let expected = format!(
        "[:before :header]\n{}",
        (0..32)
            .map(|value| format!("{value}\n"))
            .collect::<String>()
    );
    assert_eq!(output, expected.as_bytes());
}

#[test]
fn rejects_eager_bad_tails_now_but_deferred_bad_tails_only_on_demand() {
    let (result, output) = evaluate("((fn [f] (f (prn :head) (do (prn :tail) 42))) cons)");
    assert!(result.unwrap_err().contains("Parenox cons tail supports"));
    assert_eq!(output, b":head\n:tail\n");

    let (result, output) = evaluate(
        r#"(def xs (cons 1 (lazy-seq (prn :force) 42)))
           (prn (first xs)) (rest xs) (prn :before-next) (next xs)"#,
    );
    assert!(
        result
            .unwrap_err()
            .contains("Parenox lazy sequence supports")
    );
    assert_eq!(output, b"1\n:before-next\n:force\n");
}
