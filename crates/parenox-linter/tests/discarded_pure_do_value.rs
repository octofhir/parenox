use parenox_linter::{Code, Config, Language, lint, lint_with_config};

const CONFIG: &str = "{:rules {:discarded-pure-do-value :warning}}";

#[test]
fn points_at_the_discarded_literal_not_the_do_or_result() {
    let source = r#"(def result "doc"
  (do "unused"
      :app/status
      -17N
      ##Inf
      "\uD800"
      (record-attempt)
      :result))"#;
    assert!(lint(source, Language::Clojure).is_empty());

    let config = Config::from_edn(CONFIG).unwrap();
    let findings = lint_with_config(source, Language::Clojure, &config);
    let spans: Vec<_> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, Code::DiscardedPureDoValue);
            let start = finding.span.start;
            (start.line(), &source[start.offset..finding.span.end.offset])
        })
        .collect();
    assert_eq!(
        spans,
        [
            (2, r#""unused""#),
            (3, ":app/status"),
            (4, "-17N"),
            (5, "##Inf"),
            (6, r#""\uD800""#),
        ]
    );
}

#[test]
fn skips_harmless_placeholders_unknown_calls_and_data() {
    let source = r#"
  (do nil false true (record :attempt) x "result")
  (do #_"discarded by reader" :result)
  (do ["not a scalar"] :result)
  (do '"quoted" :result)
  '(do :literal nil)
  (comment (do :literal nil))
  (unknown-macro (do :literal nil))
  (let [x 1] (do :literal x))
"#;
    let config = Config::from_edn(CONFIG).unwrap();
    assert!(lint_with_config(source, Language::Clojure, &config).is_empty());
}

#[test]
fn does_not_duplicate_the_unreachable_warning_after_a_throw() {
    let config = Config::from_edn(
        "{:rules {:discarded-pure-do-value :warning :unreachable-do-tail :warning}}",
    )
    .unwrap();
    let source = "(do 0 (throw err) :never \"also unreachable\" nil)";
    let findings = lint_with_config(source, Language::Clojure, &config);
    let codes: Vec<_> = findings.iter().map(|finding| finding.code).collect();
    assert_eq!(codes, [Code::DiscardedPureDoValue, Code::UnreachableDoTail]);
    assert_eq!(
        &source[findings[1].span.start.offset..findings[1].span.end.offset],
        ":never"
    );
}
