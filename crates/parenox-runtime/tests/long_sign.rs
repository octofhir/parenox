use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn the_full_long_range_has_the_expected_sign() {
    let (result, output) = evaluate(
        r#"(defn sign [x] [(clojure.core/neg? x) (pos? x)])
           [(sign -9223372036854775808) (sign -1) (sign 0) (sign 1)
            (sign 9223372036854775807) ((fn [predicate] (predicate -1)) neg?)
            (apply pos? [1])]"#,
    );
    assert_eq!(
        result.unwrap(),
        "[[true false] [true false] [false false] [false true] [false true] true true]"
    );
    assert!(output.is_empty());
}

#[test]
fn direct_calls_check_arity_before_arguments_and_indirect_calls_after() {
    for name in ["neg?", "pos?"] {
        let wrong_arity = format!("Wrong number of args (2) passed to: {name}");
        let args = "(do (prn :left) -1) (do (prn :right) 1)";
        for direct in [
            format!("({name} {args})"),
            format!("((fn [] ({name} {args})))"),
        ] {
            let (result, output) = evaluate(&direct);
            assert!(result.unwrap_err().contains(&wrong_arity));
            assert!(output.is_empty(), "{output:?}");
        }
        let (result, output) = evaluate(&format!("(let [f {name}] (f {args}))"));
        assert!(result.unwrap_err().contains(&wrong_arity));
        assert_eq!(output, b":left\n:right\n");

        let (result, output) = evaluate(&format!("({name} (do (prn :arg) nil))"));
        assert!(result.unwrap_err().contains("Expected Long, got nil"));
        assert_eq!(output, b":arg\n");
    }
}
