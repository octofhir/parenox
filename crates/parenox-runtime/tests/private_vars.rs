use parenox_runtime::Engine;

fn evaluate(engine: &mut Engine, source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = engine
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn private_functions_can_recur_and_be_used_locally_or_passed_as_values() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(ns demo.private)
           (clojure.core/defn- sum
             "Sums positive integers."
             ([n] (demo.private/sum n 0))
             ([n acc] (if (< 0 n) (recur (- n 1) (+ acc n)) acc)))
           (defn expose [] sum)
           (let [sum :shadowed] [sum (demo.private/sum 4)])
           (ns demo.client)
           (let [f (demo.private/expose)] [(f 4) (f 3 10)])"#,
    );
    assert_eq!(result.unwrap(), "[10 16]");
    assert!(output.is_empty());
}

#[test]
fn rejects_new_foreign_value_and_call_references_before_call_effects() {
    let mut engine = Engine::default();
    let (created, _) = evaluate(
        &mut engine,
        "(ns demo.private) (defn- hidden [x] (prn :called) x) (ns demo.client)",
    );
    assert!(created.is_ok(), "{created:?}");
    for (form, column) in [
        ("demo.private/hidden", 1),
        ("(demo.private/hidden (prn :argument))", 2),
        ("(fn [] demo.private/hidden)", 8),
        ("(fn [] (demo.private/hidden (prn :argument)))", 9),
    ] {
        let (result, output) = evaluate(&mut engine, form);
        let error = result.unwrap_err();
        assert!(
            error.contains(&format!(
                "<expr:1>:1:{column}: var: #'demo.private/hidden is not public"
            )),
            "{form}: {error}"
        );
        assert!(output.is_empty(), "{output:?}");
    }
}

#[test]
fn compiled_foreign_reads_stay_late_and_plain_definitions_republish() {
    let mut engine = Engine::default();
    let (initial, _) = evaluate(
        &mut engine,
        "(ns demo.provider) (defn value [] :first) \
         (ns demo.client) (defn read-current [] (demo.provider/value)) (read-current)",
    );
    assert_eq!(initial.unwrap(), ":first");

    let (private, _) = evaluate(
        &mut engine,
        "(ns demo.provider) (defn- value [] :private) (ns demo.client) (read-current)",
    );
    assert_eq!(private.unwrap(), ":private");
    let (fresh, _) = evaluate(&mut engine, "(demo.provider/value)");
    assert!(fresh.unwrap_err().contains("is not public"));

    let (republished, _) = evaluate(
        &mut engine,
        "(ns demo.provider) (def value (fn [] :def)) \
         (ns demo.client) [(read-current) (demo.provider/value)]",
    );
    assert_eq!(republished.unwrap(), "[:def :def]");

    let (republished, _) = evaluate(
        &mut engine,
        "(ns demo.provider) (defn- value [] :again) (defn value [] :defn) \
         (ns demo.client) [(read-current) (demo.provider/value)]",
    );
    assert_eq!(republished.unwrap(), "[:defn :defn]");
}
