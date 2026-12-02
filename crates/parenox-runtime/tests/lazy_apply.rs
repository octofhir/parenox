use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, String) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, String::from_utf8(output).unwrap())
}

#[test]
fn restfn_bounded_count_and_explicit_prefix_match_jvm_effect_order() {
    let (result, output) = evaluate(
        r#"(defn show [x] (prn :mapped x) x)
           (defn zero [& xs] (prn :body) :done)
           (defn two [a b & xs] (prn :body) [a b])
           (prn :p0 (apply zero (map show '(0 1 2 3 4 5))))
           (prn :p1 (apply zero :a (map show '(0 1 2 3 4 5))))
           (prn :p2 (apply zero :a :b (map show '(0 1 2 3 4 5))))
           (prn :p3 (apply zero :a :b :c (map show '(0 1 2 3 4 5))))
           (prn :p4 (apply zero :a :b :c :d (map show '(0 1 2 3 4 5))))
           (prn :r2 (apply two (map show '(0 1 2 3 4 5))))"#,
    );
    assert_eq!(result.unwrap(), "nil");
    assert_eq!(
        output,
        concat!(
            ":mapped 0\n:mapped 1\n:body\n:p0 :done\n",
            ":mapped 0\n:body\n:p1 :done\n",
            ":body\n:p2 :done\n:body\n:p3 :done\n",
            ":mapped 0\n:body\n:p4 :done\n",
            ":mapped 0\n:mapped 1\n:mapped 2\n:mapped 3\n:body\n:r2 [0 1]\n",
        )
    );
}

#[test]
fn exact_fixed_arities_win_and_a_variadic_call_at_the_minimum_has_nil_rest() {
    let (result, output) = evaluate(
        r#"(defn show [x] (prn :mapped x) x)
           (defn choose
             ([a] [:one a])
             ([a b] [:two a b])
             ([a b & xs] [:variadic a b (first xs)]))
           (defn only [a b & xs] [a b (nil? xs)])
           [(apply choose (map show '(10)))
            (apply choose :prefix (map show '(20)))
            (apply choose (map show '(30 40 50 60 70)))
            (apply only :prefix (map show '(80)))
            (apply only :a :b (map show nil))]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[:one 10] [:two :prefix 20] [:variadic 30 40 50] [:prefix 80 true] [:a :b true]]"
    );
    assert_eq!(
        output,
        ":mapped 10\n:mapped 20\n:mapped 30\n:mapped 40\n:mapped 50\n:mapped 60\n:mapped 80\n"
    );

    let (result, output) =
        evaluate("(defn needs-two [a b & xs] :not-called)\n(apply needs-two (map prn '(1)))");
    assert!(
        result
            .unwrap_err()
            .contains("Wrong number of args (1) passed to: needs-two")
    );
    assert_eq!(output, "1\n");
}

#[test]
fn recur_and_forwarded_apply_preserve_prefix_and_share_the_original_memo() {
    let (result, output) = evaluate(
        r#"(defn show [x] (prn :mapped x) x)
           (defn receive [a & xs]
             (prn :receive a)
             [(first xs) (second xs) (first (nnext xs)) (first (next (nnext xs)))])
           (defn forward-call [n & xs]
             (if (< 0 n) (recur (- n 1) xs) (apply receive :p :q xs)))
           (let [source (map show '(0 1 2 3))]
             [(apply forward-call 3000 :a :b source)
              (first source)
              (second source)])"#,
    );
    assert_eq!(result.unwrap(), "[[:q :a :b 0] 0 1]");
    assert_eq!(output, ":receive :p\n:mapped 0\n:mapped 1\n");
}

#[test]
fn reading_a_variadic_rest_realizes_vector_chunks_but_not_its_whole_tail() {
    let entries = (0..40)
        .map(|number| number.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let (result, output) = evaluate(&format!(
        r#"(defn show [x] (prn x) x)
           (defn ignore-rest [a & xs] a)
           (apply ignore-rest (map show [{entries}]))"#
    ));
    assert_eq!(result.unwrap(), "0");
    assert_eq!(
        output,
        (0..32)
            .map(|number| format!("{number}\n"))
            .collect::<String>()
    );
}

#[test]
fn repeated_forwarding_cannot_retain_unbounded_copies_of_explicit_prefixes() {
    let (result, output) = evaluate(
        r#"(defn keep-rest [& xs] xs)
           (loop [n 0 xs (map inc '(1 2 3))]
             (if (< n 1000)
               (recur (inc n) (apply keep-rest :state xs))
               :unexpected))"#,
    );
    assert!(
        result
            .unwrap_err()
            .contains("Parenox lazy map prefix limit")
    );
    assert!(output.is_empty());
}
