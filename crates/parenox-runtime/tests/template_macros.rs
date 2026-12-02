use parenox_runtime::Engine;

fn evaluate(inputs: &[&str]) -> (Result<String, String>, String) {
    let inputs = inputs
        .iter()
        .map(|input| (*input).to_owned())
        .collect::<Vec<_>>();
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&inputs, &mut output, None)
        .map_err(|error| error.to_string());
    (result, String::from_utf8(output).unwrap())
}

#[test]
fn expands_raw_arguments_in_the_callers_scope_and_preserves_quote_and_effects() {
    let source = r#"
(ns syntax.emit)
(defmacro quote-argument [argument] (list 'quote argument))
(defmacro duplicate [argument] (list 'do argument argument))
(defmacro definition-key [] ::from-definition)

(ns syntax.use)
(defn compiled [x] (syntax.emit/duplicate (do (prn x) x)))
[(syntax.emit/quote-argument (not-a-function (prn :unexpected) 41))
 (syntax.emit/duplicate (do (prn :interpreted) 18))
 (compiled :compiled)
 (syntax.emit/definition-key)]"#;
    let (result, log) = evaluate(&[source]);
    assert_eq!(
        result.unwrap(),
        "[(not-a-function (prn :unexpected) 41) 18 :compiled :syntax.emit/from-definition]"
    );
    assert_eq!(log, ":interpreted\n:interpreted\n:compiled\n:compiled\n");
}

#[test]
fn respects_lexical_shadowing_and_replacement_by_a_function_var() {
    let (result, log) = evaluate(&[r#"
(defmacro run-it [x] x)
(defn compiled [run-it] (run-it 8))
(prn [(compiled inc) (let [run-it inc] (run-it 9))])
(def run-it inc)
(run-it 10)"#]);
    assert_eq!(result.unwrap(), "11");
    assert_eq!(log, "[9 10]\n");
}

#[test]
fn template_registration_refuses_general_evaluation_and_shadowed_list_calls() {
    for source in [
        "(defmacro unsafe [] (do (prn :unexpected) (list 'inc)))",
        "(defmacro unsafe [list argument] (list list argument))",
        "(defn list [x] x) (defmacro unsafe [x] (list x))",
        "(defmacro unsafe [] (list 'quote 1))",
        "(defmacro unsafe [& xs] (list 'quote xs))",
    ] {
        let (result, output) = evaluate(&[source]);
        assert!(result.unwrap_err().contains("macro"), "{source}");
        assert!(output.is_empty(), "{output}");
    }
    let (result, output) = evaluate(&[
        "(defn list [x] x) (defmacro safe [list x] (clojure.core/list list x)) (safe inc 41)",
    ]);
    assert_eq!(result.unwrap(), "42");
    assert!(output.is_empty(), "{output}");
}

#[test]
fn arity_and_expanded_argument_errors_keep_their_source() {
    let (result, log) = evaluate(&["(defmacro retain [x] x)\n(retain (prn :unexpected) 42)"]);
    let error = result.unwrap_err();
    assert!(
        error.contains("<expr:1>:2:2") && error.contains("macro args (2) passed to retain"),
        "{error}"
    );
    assert!(log.is_empty(), "{log}");

    let (result, _) = evaluate(&[
        "(defmacro retain [x] x)",
        "(defn broken []\n  (retain\n    (inc nil)))",
        "(broken)",
    ]);
    assert!(result.unwrap_err().contains("<expr:2>:3:5: Expected Long"));
}

#[test]
fn recursive_and_exponentially_expanding_templates_are_bounded() {
    let (result, _) = evaluate(&["(defmacro forever [x] (list 'forever x)) (forever :x)"]);
    assert!(result.unwrap_err().contains("macro expansion depth limit"));

    let body = format!("{}:x{}", "(twice ".repeat(20), ")".repeat(20));
    let source = format!("(defmacro twice [x] (list 'do x x)) (defn too-big [] {body})");
    let (result, _) = evaluate(&[&source]);
    assert!(result.unwrap_err().contains("macro expansion exceeds"));
}
