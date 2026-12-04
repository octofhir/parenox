use parenox_linter::{Code, Config, Language, lint, lint_with_config};

fn unused(source: &str, language: Language) -> Vec<(usize, &str)> {
    let config = Config::from_edn("{:rules {:unused-binding :warning}}").unwrap();
    lint_with_config(source, language, &config)
        .into_iter()
        .filter(|finding| finding.code == Code::UnusedBinding)
        .map(|finding| {
            let start = finding.span.start;
            (start.line(), &source[start.offset..finding.span.end.offset])
        })
        .collect()
}

#[test]
fn tracks_lexical_references_in_initializers_and_bodies() {
    let source = "(def result\n  (let* [used 1\n         key :key\n         data {key used}\n         unused 9\n         _placeholder nil\n         _ nil]\n    (if true (:key data) used)))";
    assert!(lint(source, Language::Clojure).is_empty());
    assert_eq!(unused(source, Language::Clojure), [(5, "unused")]);
}

#[test]
fn distinguishes_shadowed_bindings_and_sees_outer_let_in_an_initializer() {
    let source =
        "(let* [shadow 0]\n  (let* [shadow 1] shadow))\n(let* [used 0]\n  (let* [used used] used))";
    assert_eq!(unused(source, Language::Clojure), [(1, "shadow")]);
}

#[test]
fn does_not_count_quoted_or_discarded_references_as_uses() {
    let source = "(let* [quoted 1 discarded 2]\n  (quote quoted)\n  #_discarded\n  'quoted)";
    assert_eq!(
        unused(source, Language::Clojure),
        [(1, "quoted"), (1, "discarded")],
    );
}

#[test]
fn skips_opaque_calls_syntax_quote_and_non_expression_contexts() {
    let source = "
  (let* [x 1] (unknown-call))
  (let* [x (unknown-call)] true)
  (let* [x 1] `(~x))
  (let* [x #user/tag 0] true)
  (let* [x :key] #::{_/x 0})
  (let* [x 1] ^{:extra x} [])
  (let [x 1] (let* [y 2] x))
  (comment (let* [x 1] false))
  '(let* [x 1] false)
  (let* [[x] [1]] false)
";
    assert!(unused(source, Language::Clojure).is_empty());
}

#[test]
fn opaque_sibling_does_not_hide_an_independent_inner_scope() {
    let source = "(let* [outer 1]\n  (unknown-call)\n  (let* [inner 2] nil))";
    assert_eq!(unused(source, Language::Clojure), [(3, "inner")]);
}

#[test]
fn reports_only_in_the_selected_jvm_dialect() {
    assert!(unused("(let* [x 1] nil)", Language::ClojureScript).is_empty());
    assert_eq!(
        unused(
            "#?(:cljs (let* [x 1] nil) :clj (let* [y 1] nil))",
            Language::Cljc
        ),
        [(1, "y")],
    );
}
