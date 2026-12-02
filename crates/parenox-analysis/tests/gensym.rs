use parenox_analysis::{Session, Source};

#[test]
fn checks_names_of_generated_symbols_and_both_supported_arities() {
    let source = r#"(ns caller)
(defn name-with-prefix {:t/sig '[any? :-> any?]} [prefix]
  (name (gensym prefix)))
(defn stock {:t/sig '[:-> symbol?]} [] (gensym))
(defn non-string-prefix {:t/sig '[:-> symbol?]} [] (gensym 42))
(defn shadowed {:t/sig '[:-> number?]} []
  (let [gensym (fn [] 8)] (gensym)))
(defn wrong-arity {:t/sig '[:-> any?]} [] (gensym "a" "b"))"#;
    let report = Session::default().check("caller.cljc", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2554");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        r#"(gensym "a" "b")"#
    );
    assert!(report.complete, "{report:#?}");
    assert_eq!(report.stats.checked_functions, 5);
}

#[test]
fn stops_assuming_a_symbol_after_a_project_root_write() {
    let caller = Source {
        path: "caller.clj",
        source: "(ns caller) (defn generated [] (name (gensym)))",
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/gensym (constantly (constantly nil)))",
    };
    let mut session = Session::default().with_unannotated_bodies(true);
    let stock = session.check_project(&[caller], None);
    assert!(
        stock.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code == "PNX9002"),
        "{stock:#?}"
    );
    let changed = session.check_project(&[caller, writer], None);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX9001"
                && &caller.source[finding.span.start.offset..finding.span.end.offset]
                    == "(gensym)"),
        "{changed:#?}"
    );
    assert_eq!(changed.files[0].stats.checked_functions, 1);
    assert_eq!(changed.files[0].stats.reused_functions, 0);
}
