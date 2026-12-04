use parenox_linter::{Code, Config, Finding, Language, lint, lint_with_config};

fn find_unreachable(source: &str, language: Language) -> Vec<Finding> {
    let config = Config::from_edn("{:rules {:unreachable-do-tail :warning}}").unwrap();
    lint_with_config(source, language, &config)
        .into_iter()
        .filter(|finding| finding.code == Code::UnreachableDoTail)
        .collect()
}

#[test]
fn points_at_the_first_remaining_expression_after_a_direct_throw() {
    let source = "(def result\n  (let* [ex error]\n    (do\n      (record-attempt)\n      (throw ex)\n      #_(discarded)\n      (record-success)\n      :done)))";
    assert!(lint(source, Language::Clojure).is_empty());

    let findings = find_unreachable(source, Language::Clojure);
    let [finding] = &findings[..] else {
        panic!("expected one unreachable-tail warning, got {findings:?}");
    };
    let start = finding.span.start;
    assert_eq!((start.line(), start.column()), (7, 7));
    assert_eq!(
        &source[start.offset..finding.span.end.offset],
        "(record-success)"
    );
}

#[test]
fn does_not_guess_about_control_flow_or_treat_data_as_code() {
    let source = "
  (do (throw error))
  (do (throw) :next)
  (do (throw error extra) :next)
  (do (custom/throw error) :next)
  (do '(throw error) :next)
  (do (if condition (throw error) nil) :next)
  (do (try (throw error) (catch Exception e nil)) :next)
  '(do (throw error) :next)
  (quote (do (throw error) :next))
  `(do (throw error) :next)
  (comment (do (throw error) :next))
  (defmacro-shaped-form (do (throw error) :next))
  #_(do (throw error) :next)
";
    assert!(find_unreachable(source, Language::Clojure).is_empty());
}

#[test]
fn visits_only_the_selected_jvm_dialect() {
    assert!(find_unreachable("(do (throw error) :next)", Language::ClojureScript).is_empty());
    let source = "#?(:cljs (do (throw error) :cljs-tail) :clj (do (throw error) :jvm-tail))";
    let findings = find_unreachable(source, Language::Cljc);
    let [finding] = &findings[..] else {
        panic!("expected one JVM-branch finding, got {findings:?}");
    };
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        ":jvm-tail"
    );
}
