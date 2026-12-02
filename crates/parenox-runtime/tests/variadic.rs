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
fn rejects_malformed_parameters_multiple_clauses_and_variadic_recur_at_compile_time() {
    for (source, message) in [
        ("(fn [&] nil)", "exactly one rest parameter after &"),
        (
            "(fn [x & args more] args)",
            "exactly one rest parameter after &",
        ),
        ("(fn [& [x]] x)", "requires simple symbol parameters"),
        (
            "(fn [x & library/rest] x)",
            "requires simple symbol parameters",
        ),
        (
            "(fn ([x] x) ([x & args] args))",
            "does not support multiple arities",
        ),
        (
            "(fn [& xs] (if false (recur xs) xs))",
            "does not support recur in variadic functions",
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
