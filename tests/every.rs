use parenox::{DocumentHover, Session, Source};

#[test]
fn every_checks_homogeneous_elements_at_the_callback_use() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
        (defn node {:t/sig '[(s/coll-of string? :kind vector?) :-> string?]} [loc]
          (nth loc 0 ""))
        (defn all-ignorable?
          {:t/sig '[(s/coll-of (s/coll-of string? :kind vector?) :kind vector?) :-> boolean?]}
          [selected]
          (every? #(= (node %) "") selected))"#;
    let mut session = Session::default();
    let report = session.check("every.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
    let offset = source.find("%)").unwrap();
    let Some(DocumentHover::Local(hover)) = session.document_hover_at("every.clj", offset) else {
        panic!("missing hover for the selected element");
    };
    assert_eq!(hover.inferred_type, "Vector<String>");

    let changed = source.replace("(node %)", "(do (inc %) (node %))");
    let report = session.check("every.clj", &changed);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    let range = finding.span.start.offset..finding.span.end.offset;
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("Vector<String>"));
    assert_eq!(&changed[range], "%");
}

#[test]
fn every_returns_boolean_at_the_first_rejection_or_end() {
    let source = r#"(ns demo)
        (defn empty {:t/sig '[:-> #{true}]} [] (every? nil []))
        (defn nil-collection {:t/sig '[:-> #{true}]} [] (every? (fn [x] (inc "dead")) nil))
        (defn accepts-truthy {:t/sig '[:-> #{true}]} [] (every? identity ["" 0 :key]))
        (defn rejects-nil {:t/sig '[:-> #{false}]} [] (every? identity [nil "later"]))
        (defn rejects-false {:t/sig '[:-> #{false}]} []
          (every? (fn [x] (if x (inc "unreached") false)) [false 1]))
        (defn stops-on-error {:t/sig '[:-> #{:hit}]} []
          (try
            (every? (fn [x] (if x (throw (ex-info "hit" {})) false)) [true false])
            (catch clojure.lang.ExceptionInfo _ :hit)))"#;
    let report = Session::default().check("every.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn every_leaves_an_explicit_gap_for_an_opaque_collection() {
    let source = r#"(ns demo)
        (defn f {:t/sig '[t/any :-> boolean?]} [opaque]
          (every? (fn [x] x) opaque))"#;
    let report = Session::default().check("every.clj", source);
    assert!(!report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX9001");
    let range = finding.span.start.offset..finding.span.end.offset;
    assert_eq!(&source[range], "opaque");
}

#[test]
fn negated_searches_keep_truthiness_short_circuiting_and_effects() {
    let source = r#"(ns demo)
        (defn no-hit {:t/sig '[:-> #{true}]} [] (not-any? identity [false nil]))
        (defn all-hit {:t/sig '[:-> #{false}]} [] (not-every? identity ["" 0 :key]))
        (defn empty-any {:t/sig '[:-> #{true}]} [] (not-any? nil []))
        (defn empty-every {:t/sig '[:-> #{false}]} [] (not-every? nil nil))
        (defn stop-on-hit {:t/sig '[:-> #{false}]} []
          (not-any? (fn [x] (if x :found (inc "unreached"))) [0 false]))
        (defn stop-on-miss {:t/sig '[:-> #{true}]} []
          (not-every? (fn [x] (if x (inc "unreached") nil)) [false :key]))
        (defn stops-on-exception {:t/sig '[:-> #{:caught}]} []
          (try
            (not-every? (fn [x] (if x (throw (ex-info "hit" {})) false)) [true false])
            (catch clojure.lang.ExceptionInfo _ :caught)))"#;
    let report = Session::default().check("negated_search.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn direct_search_root_writes_preserve_captured_searches_and_invalidate_edited_wrappers() {
    let user = Source {
        path: "search.clj",
        source: r#"(ns search)
            (defn absent {:t/sig '[:-> #{true}]} [] (not-any? identity []))
            (defn all {:t/sig '[:-> #{false}]} [] (not-every? identity []))
            (defn found {:t/sig '[:-> nil?]} [] (some identity []))
            (defn every {:t/sig '[:-> #{true}]} [] (every? identity []))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: r#"(ns writer)
            (alter-var-root #'clojure.core/some (constantly (fn [& _] true)))
            (alter-var-root #'clojure.core/every? (constantly (fn [& _] false)))"#,
    };
    let mut session = Session::default();
    let stock = session.check_project(&[user], None);
    assert!(stock.ok && stock.complete, "{stock:#?}");

    let changed = session.check_project(&[user, writer], None);
    let report = &changed.files[0];
    assert_eq!(report.stats.checked_functions, 2);
    assert_eq!(report.stats.reused_functions, 2);
    let sites = |report: &parenox::Report| -> Vec<&str> {
        report
            .diagnostics
            .iter()
            .map(|finding| {
                assert_eq!(finding.code, "PNX9001", "{report:#?}");
                &user.source[finding.span.start.offset..finding.span.end.offset]
            })
            .collect()
    };
    assert_eq!(sites(report), ["some", "every?"]);

    let writer = Source {
        source: "(ns writer) (alter-var-root #'clojure.core/not-any? (constantly (fn [& _] false)))",
        ..writer
    };
    let changed = session.check_project(&[user, writer], None);
    assert_eq!(sites(&changed.files[0]), ["not-any?"]);
}

#[test]
fn searches_use_boxed_array_elements_and_skip_known_empty_arrays() {
    let source = r#"(ns array-search)
        (defn first-int {:t/sig '[:-> number?]} [] (some identity (int-array 2)))
        (defn every-char {:t/sig '[:-> #{true}]} [] (every? char? (char-array 2)))
        (defn no-ints {:t/sig '[:-> #{false}]} [] (not-any? identity (long-array 2)))
        (defn not-all-ints {:t/sig '[:-> #{false}]} [] (not-every? integer? (byte-array 2)))
        (defn empty-any {:t/sig '[:-> #{true}]} [] (not-any? nil (short-array 0)))
        (defn empty-every {:t/sig '[:-> #{false}]} []
          (not-every? (fn [_] (inc "unreached")) (double-array 0)))
        (defn first-empty {:t/sig '[:-> nil?]} [] (some identity (object-array 0)))"#;
    let report = Session::default().check("array_search.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn a_search_predicate_reports_an_incompatible_array_element() {
    let source = r#"(ns array-search)
        (defn bad {:t/sig '[:-> boolean?]} []
          (every? (fn [entry] (inc entry)) (char-array 2)))"#;
    let report = Session::default().check("array_search.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    let range = finding.span.start.offset..finding.span.end.offset;
    assert_eq!(&source[range], "entry");
    assert_eq!(finding.actual.as_deref(), Some("Character"));
}
