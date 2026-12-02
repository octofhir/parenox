use parenox_analysis::{Session, Source};

#[test]
fn last_preserves_the_final_item_but_can_return_nil_for_an_empty_sequence() {
    let source = r#"(ns caller (:require [clojure.string :as string]))
(defn last-vector {:t/sig '[:-> #{:last}]} [] (last [1 :last]))
(defn last-list {:t/sig '[:-> string?]} [] (last '(1 "last")))
(defn empty-vector {:t/sig '[:-> nil?]} [] (last []))
(defn nil-input {:t/sig '[:-> nil?]} [] (last nil))
(defn empty-text {:t/sig '[:-> nil?]} [] (last ""))
(defn utf16-tail {:t/sig '[:-> char?]} [] (last "🧪"))
(defn class-name {:t/sig '[string? :-> symbol?]} [import-name]
  (let [split (string/split import-name #"\.")] (symbol (last split))))
(defn checked-with-fallback {:t/sig '[string? :-> symbol?]} [import-name]
  (let [split (string/split import-name #"\.")]
    (symbol (or (last split) "fallback"))))
(defn shadowed {:t/sig '[:-> number?]} []
  (let [last (fn [_] 8)] (last [])))
(defn not-seqable {:t/sig '[:-> any?]} [] (last 7))
(defn bad-arity {:t/sig '[:-> any?]} [] (last))"#;
    let report = Session::default().check("caller.cljc", source);
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            (
                finding.code.as_str(),
                &source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX2322", "(last split)"),
            ("PNX2322", "7"),
            ("PNX2554", "(last)"),
        ],
        "{report:#?}"
    );
}

#[test]
fn does_not_use_the_stock_last_rule_after_a_project_var_write() {
    let caller = Source {
        path: "caller.clj",
        source: "(ns caller) (defn out [] (symbol (last [])))",
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/last (constantly (constantly \"replacement\")))",
    };
    let mut session = Session::default().with_unannotated_bodies(true);
    let stock = session.check_project(&[caller], None);
    assert!(
        stock.files[0]
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX2322"),
        "{stock:#?}"
    );
    let changed = session.check_project(&[caller, writer], None);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.severity != "error"),
        "{changed:#?}"
    );
    assert_eq!(changed.files[0].stats.reused_functions, 0);
}
