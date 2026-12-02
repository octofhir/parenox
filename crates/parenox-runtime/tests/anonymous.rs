use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let value = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (value, output)
}

#[test]
fn uses_twenty_fixed_parameter_slots_with_gaps() {
    let args = (1..=20)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let (result, _) = evaluate(&format!("(#(inc %20) {args})"));
    assert_eq!(result.unwrap(), "21");
    let (result, _) = evaluate("(count (second '#(inc %21)))");
    assert_eq!(result.unwrap(), "21");
}

#[test]
fn reports_invalid_and_nested_anonymous_literals() {
    for (source, message) in [
        ("#(#(inc %))", "Nested #() forms are not allowed"),
        ("#(inc %21)", "supports up to 20 fixed parameters"),
        ("#(inc %2147483647)", "#() supports at most"),
        ("#(do\n    (missing %))", "<expr:1>:2:6"),
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{error}");
        assert!(output.is_empty(), "{output:?}");
    }
}

#[test]
fn wrong_arity_is_checked_after_argument_evaluation() {
    let (result, output) = evaluate("(#(inc %2) (do (prn :argument) 1))");
    assert!(
        result.unwrap_err().contains("Wrong number of args (1)"),
        "{output:?}"
    );
    assert_eq!(output, b":argument\n");
}
