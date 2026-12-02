use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn keeps_original_vector_list_nil_and_map_entry_in_the_alias() {
    let (result, output) = evaluate(
        r#"(defn inspect [[x y & tail :as xs]] [x y tail xs (conj xs :next)])
           (defn entry [[k v :as e]] [(instance? clojure.lang.MapEntry e) k v])
           [(inspect [1]) (inspect '(1 2 3)) (inspect nil) (inspect [])
            (entry (find {:k nil} :k)) ((fn [[:as x]] x) 42)]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[1 nil nil [1] [1 :next]] [1 2 (3) (1 2 3) (:next 1 2 3)] [nil nil nil nil (:next)] [nil nil nil [] [:next]] [true :k nil] 42]"
    );
    assert!(output.is_empty());
}

#[test]
fn vector_parameters_share_alias_rules_with_let_and_shadow_named_arguments() {
    let (result, _) = evaluate(
        r#"(defn choose
              ([[x :as xs]] [x xs])
              ([[x :as xs] xs] [x xs]))
           (letfn [(pick [[x :as xs] [y :as xs]] [x y xs])]
             [(choose [1]) (choose [1] :shadowed) (pick [1] '(2))
              ((fn [[x :as x]] x) [3])
              (let [[x & tail :as xs] '(4 5)] [x tail xs])
              (if-let [[x :as xs] [6]] [x xs] :no)
              (when-let [[x :as xs] false] [x xs])])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[1 [1]] [1 [1]] [1 2 (2)] [3] [4 (5) (4 5)] [6 [6]] nil]"
    );
}

#[test]
fn recur_replaces_raw_parameters_and_prior_captures_keep_the_old_alias() {
    let (result, _) = evaluate(
        r#"(defn carry [[x :as xs] saved]
              (if saved [(saved) x xs] (recur '(2 3) (fn [] xs))))
           (defn variadic [again & [x & tail :as xs]]
              (if again (recur false [7 8]) [x tail xs]))
           [(carry [1] nil) (variadic true :ignore) (variadic false :a :b)
            (variadic false)]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[[1] 2 (2 3)] [7 (8) [7 8]] [:a (:b) (:a :b)] [nil nil nil]]"
    );
}

#[test]
fn raw_fn_and_invalid_patterns_reject_before_arguments_and_count_raw_recur_slots() {
    for (source, message) in [
        (
            "((fn* [[x :as xs]] xs) (prn :unreached))",
            "requires simple symbol parameters",
        ),
        (
            "(def make (fn* [[x :as xs]] xs)) (prn :unreached)",
            "requires simple symbol parameters",
        ),
        (
            "((fn [] ((fn* [[x :as xs]] xs) (prn :unreached))))",
            "requires simple symbol parameters",
        ),
        (
            "((fn [[x :as xs & tail]] xs) (prn :unreached))",
            "vector binding requires one final name after :as",
        ),
        (
            "((fn [[x :as other/xs]] x) (prn :unreached))",
            "vector binding requires simple symbol names",
        ),
        (
            "((fn [[x :as xs]] (recur x xs)) (prn :unreached))",
            "expected: 1 args, got: 2",
        ),
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{source}: {error}");
        assert!(output.is_empty(), "{source}: {output:?}");
    }
}

#[test]
fn alias_only_can_pass_through_lazy_apply_rest_without_forcing_and_access_is_explicit() {
    let (result, output) = evaluate(
        r#"(defn echo [x] (prn :mapped x) x)
           (defn inspect [& [:as xs]]
              (prn :body (first xs)) (first (nnext (next xs))))
           (apply inspect :a :b :c (map echo '(1 2 3)))"#,
    );
    assert_eq!(result.unwrap(), "1");
    assert_eq!(output, b":body :a\n:mapped 1\n");

    let (result, output) = evaluate(
        r#"(defn echo [x] (prn :unexpected x) x)
           (apply (fn [& [x :as xs]] (prn :unreachable))
                  :a :b :c (map echo '(1 2 3)))"#,
    );
    assert!(
        result
            .unwrap_err()
            .contains("vector binding supports nil, lists, vectors and map entries")
    );
    assert!(output.is_empty());
}
