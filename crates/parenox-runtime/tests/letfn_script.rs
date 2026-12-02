use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn an_escaping_group_member_still_calls_siblings_and_preserves_captures() {
    let (result, output) = evaluate(
        r#"(def preserved
              (let [offset 40]
                (letfn [(enter [x] (finish x))
                        [finish [x] (+ offset x)]]
                  enter)))
           (preserved 2)"#,
    );
    assert_eq!(result.unwrap(), "42");
    assert!(output.is_empty());
}

#[test]
fn the_letfn_body_preserves_the_script_loops_recur_and_scope() {
    let (result, output) = evaluate(
        r#"(let [step :outside]
             [(loop [n 0 total 0]
                (if (< n 4)
                  (letfn [(step [] (+ total n))]
                    (prn n)
                    (recur (inc n) (step)))
                  total))
              step])"#,
    );
    assert_eq!(result.unwrap(), "[6 :outside]");
    assert_eq!(output, b"0\n1\n2\n3\n");
}

#[test]
fn an_empty_group_runs_the_body_and_malformed_declarations_do_not() {
    let (result, output) = evaluate("[(letfn []) (letfn [] (prn :body) 42)]");
    assert_eq!(result.unwrap(), "[nil 42]");
    assert_eq!(output, b":body\n");

    let (result, output) = evaluate("(letfn [(other/ns [] 42)] (prn :unreachable))");
    assert!(
        result
            .unwrap_err()
            .contains("letfn requires simple symbol names")
    );
    assert!(output.is_empty());
}
