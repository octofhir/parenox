use parenox_analysis::{Session, Source};

#[test]
fn a_true_stock_predicate_proves_the_namespace_of_the_same_local_keyword() {
    let source = r#"(ns caller (:require [clojure.string :as string]))
(defn matches? {:t/sig '[any? :-> any?]} [cursor]
  (and (or (keyword? cursor) (= ":" cursor))
       (qualified-keyword? cursor)
       (or (string/starts-with? (namespace cursor) ":")
           (string/ends-with? (namespace cursor) "_"))))
(defn known-true {:t/sig '[:-> #{true}]} [] (qualified-keyword? :app/button))
(defn known-false {:t/sig '[:-> #{false}]} [] (qualified-keyword? :button))
(defn new-binding {:t/sig '[any? :-> any?]} [cursor]
  (when (qualified-keyword? cursor)
    (let [cursor :button] (subs (namespace cursor) 0))))
(defn shadowed-predicate {:t/sig '[:-> any?]} []
  (let [qualified-keyword? (constantly true)
        cursor :button]
    (when (qualified-keyword? cursor) (subs (namespace cursor) 0))))"#;
    let report = Session::default().check("caller.cljc", source);
    let errors: Vec<_> = report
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
        errors,
        [
            ("PNX2322", "(namespace cursor)"),
            ("PNX2322", "(namespace cursor)")
        ],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 5);
}

#[test]
fn a_project_root_write_disables_the_stock_namespace_proof() {
    let caller = Source {
        path: "caller.clj",
        source: r#"(ns caller)
(defn label {:t/sig '[any? :-> any?]} [key]
  (when (qualified-keyword? key) (subs (namespace key) 0)))"#,
    };
    for (name, replacement) in [("qualified-keyword?", "true"), ("namespace", "nil")] {
        let source = format!(
            "(ns writer) (alter-var-root #'clojure.core/{name} (constantly (constantly {replacement})))"
        );
        let writer = Source {
            path: "writer.clj",
            source: &source,
        };
        let mut session = Session::default();
        assert!(session.check_project(&[caller], None).complete);
        let changed = session.check_project(&[caller, writer], None);
        assert!(
            changed.files[0]
                .diagnostics
                .iter()
                .any(|finding| finding.code == "PNX9001" && finding.message.contains(name)),
            "{changed:#?}"
        );
        assert_eq!(changed.files[0].stats.reused_functions, 0);
    }
}

#[test]
fn a_guard_preserves_a_generic_identity_witness() {
    let source = r#"(ns caller)
(defn same {:t/sig '(t/all [a] [a :-> a])} [value]
  (if (qualified-keyword? value) value value))"#;
    let report = Session::default().check("caller.clj", source);
    assert!(report.complete && report.ok, "{report:#?}");
    assert_eq!(report.stats.checked_functions, 1);
}
