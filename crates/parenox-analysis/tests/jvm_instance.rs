use parenox_analysis::{Session, Source};

#[test]
fn instance_checks_class_values_and_preserves_proven_results() {
    let source = r#"
(ns instance-check)
(defn matches-captured {:t/sig '[:-> #{true}]} [] (instance? String "example"))
(defn no-nil-instance {:t/sig '[java.lang.Class :-> #{false}]} [type] (instance? type nil))
(defn stored-predicate {:t/sig '[:-> boolean?]} []
  (let [matches? instance?] (matches? String "example")))
"#;
    let report = Session::default().check("instance.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn invalid_class_values_have_jvm_exception_effects() {
    let source = r#"
(ns instance-check)
(defn nil-class {:t/sig '[:-> #{:caught}]} []
  (try (instance? nil "example")
       (catch ClassCastException _ :wrong)
       (catch NullPointerException _ :caught)))
(defn non-class {:t/sig '[:-> #{:caught}]} []
  (try (instance? :class "example")
       (catch NullPointerException _ :wrong)
       (catch ClassCastException _ :caught)))
"#;
    let report = Session::default().check("instance.clj", source);
    assert!(report.complete, "{report:#?}");
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            let span = finding.span;
            (
                finding.code.as_str(),
                &source[span.start.offset..span.end.offset],
            )
        })
        .collect();
    assert_eq!(findings, [("PNX2322", "nil"), ("PNX2322", ":class")]);
}

#[test]
fn stock_instance_assertions_follow_written_dispatch_and_use_the_first_two_operands() {
    let source = r#"
(ns instance-test (:require [clojure.test :as t]))
(t/deftest stock-assertion
  (let [instance? (constantly false)]
    (t/is (instance? String "example" (opaque/unused))))
  (t/is (clojure.core/instance? String "example"))
  (t/is (instance? 42 "example")))
"#;
    let report = Session::default().check("instance_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "42"
    );
}

#[test]
fn a_root_write_invalidates_cached_direct_and_apply_instance_checks() {
    let caller = Source {
        path: "caller.clj",
        source: r#"(ns caller)
(defn direct {:t/sig '[:-> #{false}]} [] (instance? String nil))
(defn applied {:t/sig '[:-> #{false}]} [] (apply instance? [String nil]))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/instance? (constantly (constantly true)))",
    };
    let mut session = Session::default();
    let standard = session.check_project(&[caller], None);
    assert!(standard.ok && standard.complete, "{standard:#?}");
    let changed = session.check_project(&[caller, writer], None);
    let report = &changed.files[0];
    let finding_lines: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| {
            finding.code == "PNX9001" && finding.message.contains("clojure.core/instance?")
        })
        .map(|finding| finding.span.start.line())
        .collect();
    assert_eq!(finding_lines, [2, 3], "{report:#?}");
}

#[test]
fn stock_class_checks_refine_both_branches_and_respect_shadowing() {
    let source = r#"
(ns instance-check (:require [clojure.spec.alpha :as spec] [clojure.string :as s]))
(defn guarded-text {:t/sig '[any? :-> string?]} [candidate]
  (if (instance? String candidate) (s/trim candidate) "other"))
(defn mixed {:t/sig '[(spec/or :text string? :number int?) :-> string?]} [candidate]
  (if (instance? String candidate) (s/trim candidate) (str (inc candidate))))
(defn object-proof {:t/sig '[:-> #{true}]} [] (instance? Object :keyword))
(defn shadowed-class {:t/sig '[:-> string?]} []
  (let [String Long value 7]
    (if (instance? String value) (s/trim value) "other")))
"#;
    let report = Session::default().check("instance.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "value"
    );
}
