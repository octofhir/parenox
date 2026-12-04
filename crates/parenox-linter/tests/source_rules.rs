use parenox_linter::{Code, Language, Level, lint};

#[test]
fn points_at_special_forms_in_evaluated_positions() {
    let source =
        "(defn answer [x]\n  (let [y (do)]\n    {:answer (if (do x) 0 0) :same (if y :a :a)}))";
    let findings = lint(source, Language::Clojure);
    let spans: Vec<_> = findings
        .iter()
        .map(|finding| {
            let start = finding.span.start;
            let end = finding.span.end;
            assert_eq!(finding.level, Level::Warning);
            (
                finding.code,
                start.line(),
                start.column(),
                &source[start.offset..end.offset],
            )
        })
        .collect();
    assert_eq!(
        spans,
        [
            (Code::EmptyDo, 2, 12, "do"),
            (Code::IdenticalIfLiterals, 3, 15, "if"),
            (Code::IdenticalIfLiterals, 3, 37, "if"),
        ],
    );
}

#[test]
fn does_not_treat_quoted_or_macro_data_as_code() {
    let source = "
'(do)
(quote (if true false false))
`(do)
#_(if true nil nil)
(comment (do))
(ns app (:doc (do)))
^{:template (do)} (def x [])
(defn f [{:keys [x] :or {x (do)}}] x)
(case x (do) :match :no-match)
(macro-with-unknown-arguments (do))
(if x 0 0N)
(if x [] [])
";
    assert!(lint(source, Language::Clojure).is_empty());
}

#[test]
fn handles_anonymous_functions_and_the_selected_reader_branch() {
    let source = "#?(:cljs (if x nil nil) :clj #(do))";
    let findings = lint(source, Language::Cljc);
    let [finding] = &findings[..] else {
        panic!("expected one warning, got {findings:?}");
    };
    assert_eq!(finding.code, Code::EmptyDo);
    assert_eq!(finding.span.start.offset, source.rfind("do").unwrap());
}

#[test]
fn reports_invalid_source_without_linting_the_incomplete_form() {
    let findings = lint("(do)\n(if true false false", Language::Clojure);
    let [warning, error] = &findings[..] else {
        panic!("expected warning and reader error, got {findings:?}");
    };
    assert_eq!(warning.code, Code::EmptyDo);
    assert_eq!(error.code, Code::ReaderError);
    assert_eq!(error.level, Level::Error);
    assert_eq!(error.span.start.line(), 2);
}
