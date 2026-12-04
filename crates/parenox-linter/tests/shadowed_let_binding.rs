use parenox_linter::{Code, Config, Language, lint, lint_with_config};

const CONFIG: &str = "{:rules {:shadowed-let-binding :warning}}";

#[test]
fn points_at_each_rebinding_not_the_initial_value_or_reference() {
    let source = "(def result\n  (let* [value 1\n         saved value\n         value (normalize saved)\n         value :last]\n    [saved value]))";
    assert!(lint(source, Language::Clojure).is_empty());

    let config = Config::from_edn(CONFIG).unwrap();
    let findings = lint_with_config(source, Language::Clojure, &config);
    let names: Vec<_> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, Code::ShadowedLetBinding);
            let start = finding.span.start;
            (start.line(), &source[start.offset..finding.span.end.offset])
        })
        .collect();
    assert_eq!(names, [(4, "value"), (5, "value")]);
}

#[test]
fn ignores_other_scopes_data_and_unsupported_binding_shapes() {
    let source = "
  (let* [x 1] (let* [x 2] x))
  (let* [_ 1 _ 2 _ignored 1 _ignored 2] true)
  (let [x 1 x 2] x)
  (let* [x 1 x] nil)
  (let* [x 1 x 2 [a] [3]] nil)
  (let* [a/x 1 a/x 2] nil)
  (macro-taking-data (let* [x 1 x 2] x))
  '(let* [x 1 x 2] x)
  #_(let* [x 1 x 2] x)
";
    let config = Config::from_edn(CONFIG).unwrap();
    assert!(lint_with_config(source, Language::Clojure, &config).is_empty());
}

#[test]
fn the_later_initializer_still_uses_the_previous_binding() {
    let config =
        Config::from_edn("{:rules {:shadowed-let-binding :warning :unused-binding :warning}}")
            .unwrap();
    let source = "(let* [value 1 value value] value)";
    let findings = lint_with_config(source, Language::Clojure, &config);
    let [finding] = &findings[..] else {
        panic!("expected shadowing without unused bindings, got {findings:?}");
    };
    assert_eq!(finding.code, Code::ShadowedLetBinding);
    assert_eq!(finding.span.start.column(), 16);
}
