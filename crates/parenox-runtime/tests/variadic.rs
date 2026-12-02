use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, String) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, String::from_utf8(output).unwrap())
}

#[test]
fn calls_bind_nil_or_ordered_rest_and_allow_closures_to_capture_it() {
    let source = r#"
(defn collect [x & args]
  (fn [] [x args (first args) (count args) (get args 0 :missing)]))
(defn compiled []
  (let [with-rest (collect :fixed (do (prn :first) :first) (do (prn :second) :second))]
    (with-rest)))
(let [without-rest (collect :fixed)]
  [(without-rest) (compiled) ((fn* [& args] args)) ((fn ([& args] args)) :only)])"#;
    let (result, output) = evaluate(source);
    assert_eq!(
        result.unwrap(),
        "[[:fixed nil nil 0 :missing] [:fixed (:first :second) :first 2 :missing] nil (:only)]"
    );
    assert_eq!(output, ":first\n:second\n");
}

#[test]
fn required_parameter_limit_does_not_count_the_rest_slot() {
    let parameters = (0..20).map(|i| format!("p{i}")).collect::<Vec<_>>();
    let values = (0..22).map(|i| i.to_string()).collect::<Vec<_>>();
    let (result, _) = evaluate(&format!(
        "((fn [{} & extra] [p19 extra]) {})",
        parameters.join(" "),
        values.join(" "),
    ));
    assert_eq!(result.unwrap(), "[19 (20 21)]");

    let (result, _) = evaluate(&format!("(fn [{} p20 & rest] nil)", parameters.join(" ")));
    assert!(result.unwrap_err().contains("up to 20 fixed parameters"));
}

#[test]
fn rejects_too_few_arguments_after_evaluating_supplied_ones() {
    let (result, output) =
        evaluate("(defn requires-two [x y & args] args)\n(requires-two (do (prn :supplied) 1))");
    let error = result.unwrap_err();
    assert!(
        error.contains("<expr:1>:2:1")
            && error.contains("Wrong number of args (1) passed to: requires-two"),
        "{error}"
    );
    assert_eq!(output, ":supplied\n");
}

#[test]
fn rejects_malformed_parameters_and_recur_at_compile_time() {
    for (source, message) in [
        ("(fn [&] nil)", "exactly one rest parameter after &"),
        (
            "(fn [x & args more] args)",
            "exactly one rest parameter after &",
        ),
        ("(fn* [& [x]] x)", "requires simple symbol parameters"),
        (
            "(fn [x & library/rest] x)",
            "requires simple symbol parameters",
        ),
        (
            "(fn [x & xs] (recur x))",
            "Mismatched argument count to recur, expected: 2 args, got: 1",
        ),
    ] {
        let (result, _) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{source}: {error}");
    }
}

#[test]
fn nested_fixed_recur_is_separate_and_variadic_named_calls_remain_bounded() {
    let (result, _) = evaluate(
        "((fn [& xs] ((fn [n] (if (< n 1500) (recur (inc n)) [(first xs) n])) 0)) :captured)",
    );
    assert_eq!(result.unwrap(), "[:captured 1500]");

    let (result, _) = evaluate("((fn again [& xs] (again 1)))");
    assert!(result.unwrap_err().contains("Parenox call depth limit"));
}

#[test]
fn overloads_prefer_exact_arity_and_share_captures() {
    let source = r#"
(defn make-collect [empty singleton]
  (fn collect
    ([x & xs] [x xs])
    ([] empty)
    ([x] (if (= x :forward) (collect :x :y) (fn [] [singleton x])))))
(let [collect (make-collect :empty :one)]
  [(collect) ((collect :x)) (collect :forward) ((fn* ([] :zero) ([x] x)) :one)])"#;
    let (result, _) = evaluate(source);
    assert_eq!(result.unwrap(), "[:empty [:one :x] [:x (:y)] :one]");
}

#[test]
fn recur_stays_in_its_clause_and_rebinds_the_rest_slot_directly() {
    let source = r#"
(defn advance
  ([n] (if (< n 1500) (recur (inc n)) n))
  ([n x] :fixed)
  ([n x & xs]
   (if (< n 1500)
     (let [n1 (inc n)] (recur n1 x (if (= n1 1500) nil xs)))
     [n x xs])))
[(advance 0) (advance 1 :fixed) (advance 0 :head :tail)]"#;
    let (result, _) = evaluate(source);
    assert_eq!(result.unwrap(), "[1500 :fixed [1500 :head nil]]");
}

#[test]
fn invalid_overload_declarations_fail_even_when_never_called() {
    for (source, message) in [
        (
            "(fn ([] 0) ([] 1))",
            "Can't have 2 overloads with same arity",
        ),
        (
            "(fn ([& xs] xs) ([x & xs] xs))",
            "Can't have more than 1 variadic overload",
        ),
        (
            "(fn ([x & xs] xs) ([x y] y))",
            "Can't have fixed arity function with more params than variadic function",
        ),
        ("(fn ([] 0) [x] x)", "fn requires an arity clause"),
    ] {
        let (result, _) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{source}: {error}");
    }
}

#[test]
fn wrong_overload_in_compiled_code_reports_call_site_after_argument_effects() {
    let source =
        "(defn overload ([] :zero) ([x y] :two))\n(defn caller [] (overload (prn :arg)))\n(caller)";
    let (result, output) = evaluate(source);
    let error = result.unwrap_err();
    assert!(
        error.contains("<expr:1>:2:17")
            && error.contains("Wrong number of args (1) passed to: overload"),
        "{error}"
    );
    assert_eq!(output, ":arg\n");
}
