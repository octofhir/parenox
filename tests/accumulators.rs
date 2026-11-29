use parenox::{Report, Session, Source};

fn check(expression: &str, expected: &str) -> Report {
    let form = format!("(ns demo) (defn f {{:t/sig '[:-> {expected}]}} [] {expression})");
    Session::default().check("accum.clj", &form)
}

#[test]
fn accumulating_vectors_can_grow_without_losing_their_element_types() {
    let good = include_str!("../examples/accumulators.clj");
    let report = Session::default().check("accumulators.clj", good);
    assert!(report.ok && report.complete, "{report:#?}");

    let bad = include_str!("../examples/accumulators_bad.clj");
    let report = Session::default().check("accumulators_bad.clj", bad);
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    let diagnostic = &report.diagnostics[0];
    assert_eq!(diagnostic.actual.as_deref(), Some("Nil | String"));
    assert_eq!(
        &bad[diagnostic.span.start.offset..diagnostic.span.end.offset],
        "(first remaining)"
    );
}

#[test]
fn conj_preserves_vector_order_and_prepends_to_seqs() {
    for (expression, expected) in [
        ("(count (conj))", "number?"),
        ("(conj \"same\")", "#{\"same\"}"),
        ("(nth (conj [9] \"second\") 1)", "#{\"second\"}"),
        ("(first (conj nil 1 \"first\"))", "#{\"first\"}"),
        (
            "(nth (conj (seq [1 2]) \"third\" \"fourth\") 1)",
            "#{\"third\"}",
        ),
        ("(count (conj #{:ready} :done))", "number?"),
        ("(:status (conj {} [:status :open]))", "#{:open}"),
        (
            "(loop [output []] (case (first output) nil (recur (conj output 1)) 1 (nth output 0)))",
            "number?",
        ),
    ] {
        let report = check(expression, expected);
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }

    for (expression, code) in [
        ("(conj false 1)", "PNX2322"),
        ("(nth (conj [1] 2) 2)", "PNX2801"),
    ] {
        let report = check(expression, "number?");
        assert_eq!(report.diagnostics.len(), 1, "{expression}: {report:#?}");
        assert_eq!(
            report.diagnostics[0].code, code,
            "{expression}: {report:#?}"
        );
    }
}

#[test]
fn conj_updates_ordinary_maps_and_checks_each_entry_at_the_point_of_use() {
    let source = r#"(ns demo)
(defn copied {:t/sig '[:-> #{:ready}]} []
  (:status (conj {:status :old} (find {:seen false} :seen) nil {:status :ready})))
(defn reduced {:t/sig '[:-> #{false}]} []
  (:active (reduce conj {} [[:active true] [:active false] [:label nil]])))
(defn local {:t/sig '[:-> #{false}]} []
  (let [add conj] (:active (apply add [{} [:active false]]))))
(defn from-entries {:t/sig '[:-> #{false}]} []
  (:enabled (conj {} (list (find {:enabled false} :enabled)))))
(defn seq-not-vectors {:t/sig '[:-> #{:caught}]} []
  (try (conj {} (list [:first 1]))
       (catch ClassCastException _ :caught)))
(defn wrong-entry {:t/sig '[:-> #{:caught}]} []
  (try (conj {} [:first] [:unreached])
       (catch IllegalArgumentException _ :caught)))
(defn eager-argument {:t/sig '[:-> #{:argument}]} []
  (try (conj {} [:first] (throw (ex-info "argument" {})))
       (catch clojure.lang.ExceptionInfo _ :argument)))
(defn open {:t/sig '[map? :-> t/any]} [target] (conj target [:status :open]))"#;
    let report = Session::default().check("accum.clj", source);
    let [bad_item, bad, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(bad_item.code, "PNX2322");
    assert_eq!(
        &source[bad_item.span.start.offset..bad_item.span.end.offset],
        "[:first 1]"
    );
    assert_eq!(bad_item.expected.as_deref(), Some("java.util.Map.Entry"));
    assert_eq!(bad.code, "PNX2322");
    assert_eq!(
        &source[bad.span.start.offset..bad.span.end.offset],
        "[:first]"
    );
    assert_eq!(bad.contract.as_ref().unwrap().name, "clojure.core/conj");
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(
        &source[gap.span.start.offset..gap.span.end.offset],
        "target"
    );
    assert!(gap.message.contains("ordinary map"));
}

#[test]
fn conj_withholds_map_facts_after_an_explicit_core_root_write() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app)
(defn value {:t/sig '[:-> #{false}]} [] (:enabled (conj {} [:enabled false])))
(defn unchanged {:t/sig '[:-> #{:other}]} [] :other)"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/conj (constantly (constantly {})))",
    };
    let mut session = Session::default();
    assert!(session.check_project(&[app], None).complete);
    let report = session.check_project(&[app, writer], None);
    assert_eq!(report.files[0].stats.reused_functions, 1);
    assert!(
        report.files[0].diagnostics.iter().any(|d| {
            d.code == "PNX9001" && &app.source[d.span.start.offset..d.span.end.offset] == "conj"
        }),
        "{report:#?}"
    );
    assert!(session.check_project(&[app], None).complete);
}
