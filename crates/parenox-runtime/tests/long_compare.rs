use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn orders_longs_and_nil_at_both_ends_of_the_long_range() {
    let (result, _) = evaluate(
        r#"(defn bounds [cmp min max]
              [(cmp nil nil) (cmp nil min) (cmp max nil)
               (cmp min max) (cmp max min) (cmp min min)
               (clojure.core/compare -1 0)])
           (bounds compare -9223372036854775808 9223372036854775807)"#,
    );
    assert_eq!(result.unwrap(), "[0 -1 1 -1 1 0 -1]");
}

#[test]
fn rejects_types_outside_the_long_and_nil_subset() {
    for source in [
        r#"(compare 1 "1")"#,
        r#"(compare nil "unsupported")"#,
        "(compare :unsupported nil)",
        "((fn [cmp] (cmp [] [])) compare)",
    ] {
        let error = evaluate(source).0.unwrap_err();
        assert!(
            error.contains("Parenox compare supports only Long and nil"),
            "{source}: {error}"
        );
    }
}

#[test]
fn directly_called_compare_rejects_bad_arity_before_argument_effects() {
    for (source, count) in [
        ("(compare)", 0),
        ("(compare (prn :only))", 1),
        (
            "((fn [] (compare (prn :first) (prn :second) (prn :third))))",
            3,
        ),
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(
            error.contains(&format!(
                "Wrong number of args ({count}) passed to: compare"
            )),
            "{source}: {error}"
        );
        assert!(output.is_empty(), "{source}: {output:?}");
    }
}

#[test]
fn indirectly_called_compare_checks_arity_after_evaluating_arguments() {
    for source in [
        "(let [f compare] (f (prn :first) (prn :second) (prn :third)))",
        "((fn [f] (f (prn :first) (prn :second) (prn :third))) compare)",
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(
            error.contains("Wrong number of args (3) passed to: compare"),
            "{source}: {error}"
        );
        assert_eq!(output, b":first\n:second\n:third\n");
    }
}
