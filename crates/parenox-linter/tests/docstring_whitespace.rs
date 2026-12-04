use parenox_linter::{Code, Config, Finding, Language, Level, lint, lint_with_config};

const RULE: Code = Code::DocstringLeadingTrailingWhitespace;

fn check(source: &str, language: Language, config: &str) -> Vec<Finding> {
    let config = Config::from_edn(config).unwrap();
    lint_with_config(source, language, &config)
        .into_iter()
        .filter(|finding| finding.code == RULE)
        .collect()
}

#[test]
fn points_at_explicit_docstrings_in_top_level_declarations() {
    let source = r#"(ns app " Namespace doc.")
(def limit "Trailing space. " 10)
(defn ^:private parse
  "Trailing escaped newline.\n"
  {:added "1.0"}
  ([x] x)
  ([x y] y))
(defn- helper "\tLeading escaped tab." [] nil)
(clojure.core/defmacro emit "Trailing em space.\u2003" [] nil)
(defn broken-surrogate " \uD800" [] nil)"#;
    assert!(lint(source, Language::Clojure).is_empty());

    let findings = check(
        source,
        Language::Clojure,
        "{:rules {:docstring-leading-trailing-whitespace :warning}}",
    );
    let docs: Vec<_> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.level, Level::Warning);
            let start = finding.span.start;
            let end = finding.span.end;
            (
                start.line(),
                start.column(),
                &source[start.offset..end.offset],
            )
        })
        .collect();
    assert_eq!(
        docs,
        [
            (1, 9, r#"" Namespace doc.""#),
            (2, 12, r#""Trailing space. ""#),
            (4, 3, r#""Trailing escaped newline.\n""#),
            (8, 15, r#""\tLeading escaped tab.""#),
            (9, 29, r#""Trailing em space.\u2003""#),
            (10, 24, r#"" \uD800""#),
        ],
    );
}

#[test]
fn ignores_body_text_and_data_and_keeps_interior_whitespace() {
    let source = r#"  (ns app "Namespace doc.")
(def greeting " This is the value, not a docstring. ")
(def ^{:doc " Outside the explicit docstring slot. "} x 1)
(defn answer "First paragraph.

  Second paragraph." [] " This is the return value. ")
(defn nonbreaking "\u00A0Keep these nonbreaking spaces.\u202f" [] 1)
(defn blank "" [] nil)
'(defn quoted " Data. " [] 1)
#_(defn discarded " Data. " [] 1)
(comment (defn commented " Data. " [] 1))
(let [defn vector] (defn callback " Argument. " []))
(other/defn custom " Unknown syntax. " [] 1)
(defn unresolved " Missing parameter vector. ")
"#;
    assert!(
        check(
            source,
            Language::Clojure,
            "{:rules {:docstring-leading-trailing-whitespace :warning}}",
        )
        .is_empty()
    );
}

#[test]
fn honors_dialect_selection_and_namespace_level_without_duplicate_findings() {
    let source = r#"(ns app)
(defn shared " Shared. " [] 1)
#?(:clj (defn jvm " JVM." [] 1)
   :cljs (defn js " JS." [] 1))
"#;
    let config = "{:cljc-branches :both
                   :rules {:docstring-leading-trailing-whitespace :off}
                   :namespace-rules {app {:docstring-leading-trailing-whitespace :error}}}";
    let findings = check(source, Language::Cljc, config);
    let lines: Vec<_> = findings
        .iter()
        .map(|finding| (finding.span.start.line(), finding.level))
        .collect();
    assert_eq!(
        lines,
        [(2, Level::Error), (3, Level::Error), (4, Level::Error)]
    );

    let config = "{:cljc-branches :cljs :rules {:docstring-leading-trailing-whitespace :warning}}";
    let findings = check(source, Language::Cljc, config);
    let lines: Vec<_> = findings
        .iter()
        .map(|finding| finding.span.start.line())
        .collect();
    assert_eq!(lines, [2, 4]);
}

#[test]
fn skips_unqualified_function_forms_when_the_namespace_excludes_core_macros() {
    for filter in [
        ":exclude [defn]",
        ":only [identity]",
        ":rename {defn define}",
    ] {
        let source = format!(
            r#"(ns app (:refer-clojure {filter}))
(defn field " A DSL argument. " [])
(clojure.core/defn user-doc " A docstring. " [] 1)
"#,
        );
        let findings = check(
            &source,
            Language::Clojure,
            "{:rules {:docstring-leading-trailing-whitespace :warning}}",
        );
        let [finding] = &findings[..] else {
            panic!("expected only the qualified declaration for {filter}: {findings:?}");
        };
        assert_eq!(finding.span.start.line(), 3);
    }
}

#[test]
fn distinguishes_qualified_macros_from_referred_and_renamed_macros() {
    for (spec, expected) in [
        ("[example.dsl :refer [defn]]", vec![3]),
        (
            "[example.dsl :refer [define] :rename {define defn}]",
            vec![3],
        ),
        (
            "[example.dsl :refer [defn] :rename {defn define}]",
            vec![2, 3],
        ),
    ] {
        let source = format!(
            r#"(ns imported-dsl (:require {spec}))
(defn setting " Literal payload. " [])
(clojure.core/defn user-doc " A docstring. " [] 1)
"#,
        );
        let findings = check(
            &source,
            Language::Clojure,
            "{:rules {:docstring-leading-trailing-whitespace :warning}}",
        );
        assert_eq!(
            findings
                .iter()
                .map(|finding| finding.span.start.line())
                .collect::<Vec<_>>(),
            expected,
            "{spec}",
        );
    }
}

#[test]
fn respects_a_preceding_top_level_defmacro_but_not_quoted_definitions() {
    let source = r#"(ns local-dsl)
'(defmacro defn [a b c] nil)
(defn before " A docstring. " [] 1)
(defmacro defn [_ _ _] nil)
(defn after " Literal payload. " [])
(clojure.core/defn qualified " A docstring. " [] 1)
"#;
    let findings = check(
        source,
        Language::Clojure,
        "{:rules {:docstring-leading-trailing-whitespace :warning}}",
    );
    assert_eq!(
        findings
            .iter()
            .map(|finding| finding.span.start.line())
            .collect::<Vec<_>>(),
        [3, 6],
    );
}
