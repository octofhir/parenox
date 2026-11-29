use parenox::{Report, Session};

fn check(body: &str) -> Report {
    let source = format!("(ns demo (:require [clojure.spec.alpha :as s]))\n{body}");
    Session::default().check("ordered.clj", &source)
}

#[test]
fn reads_and_updates_paths_with_known_vector_positions() {
    let mut session = Session::default();
    let report = session.check(
        "ordered_paths.clj",
        include_str!("../examples/ordered_paths.clj"),
    );
    assert!(report.ok && report.complete, "{report:#?}");

    let report = check(
        "(defn f {:t/sig '[boolean? :-> number?]} [east?]
           (let [path (if east? [:east :retail] [:west :wholesale])]
             (get-in {:east {:retail 1} :west {:wholesale 2}} path)))",
    );
    assert!(report.ok && report.complete, "{report:#?}");

    let report = check(
        r#"(defn f {:t/sig '[:-> string?]} []
             (let [path []] (get-in "catalog" path 0)))"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn tuple_contracts_do_not_prove_runtime_key_traversal() {
    for expression in [
        "(get-in {:item {:kind :counter}} route)",
        "(get-in {:item {:kind :counter}} route :missing)",
        "(assoc-in {} route :saved)",
        "(update-in {} route (fn [_] :saved))",
    ] {
        let mut session = Session::default();
        let source = format!(
            "(ns demo (:require [clojure.spec.alpha :as s]))
             (defn read-path {{:t/sig '[(s/tuple #{{:item}} #{{:kind}}) :-> any?]}}
               [route] {expression})"
        );
        let report = session.check("ordered.clj", &source);
        let [gap] = report.diagnostics.as_slice() else {
            panic!("{expression}: {report:#?}");
        };
        assert!(!report.complete);
        assert_eq!(gap.code, "PNX9001");
        assert_eq!(gap.severity, "warning");
        assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "route");
    }

    let source = r#"(defn read-path {:t/sig '[(s/tuple #{:item} #{:kind}) :-> #{:counter}]} [route]
  (get-in {:item {:kind :counter}} [(nth route 0) (nth route 1)] :missing))"#;
    let report = check(source);
    assert!(report.ok && report.complete, "{report:#?}");
    let wrong = source.replace(":-> #{:counter}", ":-> #{:note}");
    let report = check(&wrong);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some(":counter"));
}

#[test]
fn paths_preserve_traversal_for_ordinary_vectors_and_lists_in_a_union() {
    let source = r#"(defn read-path {:t/sig '[boolean? :-> #{:one :two}]} [pick]
  (let [route (if pick [:item :first] (list :item :second))]
    (get-in {:item {:first :one :second :two}} route)))"#;
    let report = check(source);
    assert!(report.ok && report.complete, "{report:#?}");

    let mixed = r#"(defn read-path {:t/sig '[boolean? (s/tuple #{:item} #{:first}) :-> any?]} [pick input]
  (let [route (if pick input (list :item :second))]
    (get-in {:item {:first :one :second :two}} route)))"#;
    let report = check(mixed);
    assert!(!report.complete, "{report:#?}");
    let [gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.severity, "warning");
}

#[test]
fn distinguishes_ordered_contracts_from_homogeneous_vectors() {
    let source = include_str!("../examples/ordered_paths_bad.clj");
    let report = Session::default().check("ordered_paths_bad.clj", source);
    assert!(!report.ok && report.complete, "{report:#?}");
    let [order, missing] = &report.diagnostics[..] else {
        panic!("{report:#?}");
    };
    assert_eq!(order.expected.as_deref(), Some("String"));
    assert_eq!(order.actual.as_deref(), Some(":retail"));
    assert_eq!(
        &source[order.span.start.offset..order.span.end.offset],
        ":retail"
    );
    assert!(order.message.contains("item 0"));
    assert_eq!(missing.actual.as_deref(), Some("Nil"));

    for (spec, expression) in [
        (
            "(s/coll-of keyword? :kind vector?)",
            "(get-in {:tier 1} x 0)",
        ),
        ("(s/tuple keyword? number?)", "(get-in {:tier 1} x 0)"),
    ] {
        let report = check(&format!(
            "(defn f {{:t/sig '[{spec} :-> number?]}} [x] {expression})"
        ));
        assert!(!report.ok && !report.complete, "{report:#?}");
        assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
        assert_eq!(report.diagnostics[0].code, "PNX9001");
    }
}

#[test]
fn binds_literal_and_unknown_length_vectors_with_clojure_nil_semantics() {
    let report = check(
        "(defn first-price {:t/sig '[(s/coll-of number? :kind vector?) :-> number?]}
           [[first-price]] (or first-price 0))
         (defn entry {:t/sig '[:-> (s/coll-of (s/tuple keyword? number?) :kind vector?)]}
           [] (mapv identity {:retail 140}))
         (defn unpack {:t/sig '[:-> number?]} []
           (let [[[k price] :as values] [[:retail 140]]]
             (+ price (count values))))",
    );
    assert!(report.ok && report.complete, "{report:#?}");

    let report = check(
        "(defn f {:t/sig '[(s/coll-of number? :kind vector?) :-> number?]}
           [[n]] (inc n))",
    );
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(
        report.diagnostics[0].actual.as_deref(),
        Some("Nil | Number")
    );
}

#[test]
fn list_paths_keep_order_through_lookup_and_writes() {
    for (expression, expected) in [
        (
            "(get-in {:orders {:status :new}} '(:orders :status))",
            "#{:new}",
        ),
        ("(get-in :target nil :fallback)", "#{:target}"),
        ("(get-in :target (list) :fallback)", "#{:target}"),
        ("(get-in {:status nil} (list :status) :missing)", "nil?"),
        (
            "(get-in (assoc-in {} (list :a :b) :saved) '(:a :b))",
            "#{:saved}",
        ),
        (
            "(get-in (update-in {:a {:b 1}} (cons :a '(:b)) inc) '( :a :b))",
            "number?",
        ),
    ] {
        let report = check(&format!(
            "(defn f {{:t/sig '[:-> {expected}]}} [] {expression})"
        ));
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }
}

#[test]
fn list_paths_preserve_write_limits_and_unresolved_lengths() {
    for expression in ["(assoc-in {} (list) :saved)", "(update-in {} nil identity)"] {
        let report = check(&format!(
            "(defn f {{:t/sig '[:-> (s/keys)]}} [] {expression})"
        ));
        let [diagnostic] = &report.diagnostics[..] else {
            panic!("{report:#?}");
        };
        assert_eq!(diagnostic.code, "PNX9001");
        assert!(diagnostic.message.contains("1 to 32 keys"));
    }
    let report = check(
        "(defn f {:t/sig '[(s/coll-of keyword? :kind seq?) :-> number?]} [p]
           (get-in {:k 1} p 0))",
    );
    let [diagnostic] = &report.diagnostics[..] else {
        panic!("{report:#?}");
    };
    assert_eq!(diagnostic.code, "PNX9001");
    assert!(diagnostic.message.contains("known positions"));
}
