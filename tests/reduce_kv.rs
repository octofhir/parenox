use parenox::{Report, Session, Source};

fn check(expression: &str, contract: &str) -> Report {
    let source = format!("(defn run {{:t/sig '[:-> {contract}]}} [] {expression})");
    Session::default().check("reduce_kv.clj", &source)
}

#[test]
fn reducer_keeps_heterogeneous_keys_paired_with_their_value_types() {
    let source = include_str!("../examples/reduce_kv.clj");
    let report = Session::default().check("reduce_kv.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let edited = source.replace("(count value)", "value");
    let report = Session::default().check("reduce_kv.clj", &edited);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("String"));
    assert!(
        error
            .notes
            .iter()
            .any(|note| note.contains("reduction step"))
    );
}

#[test]
fn vectors_supply_ordered_ordinals_and_reduced_stops_the_fold() {
    for (body, contract) in [
        (
            r#"(reduce-kv (fn [result index item] (conj result [index item])) [] ["first" false])"#,
            "(clojure.spec.alpha/tuple (clojure.spec.alpha/tuple number? #{\"first\"})
                                      (clojure.spec.alpha/tuple number? #{false}))",
        ),
        (
            r#"(reduce-kv (fn [total index item] (if (= index 0) (reduced item) (inc item)))
                          0 ["stop" false])"#,
            r#"#{"stop"}"#,
        ),
        (
            "(reduce-kv (fn [_ k _] (reduced k)) nil {:only nil})",
            "#{:only}",
        ),
        (
            "(reduced? (reduce-kv (fn [_ _ _] (reduced (reduced 1))) nil [42]))",
            "#{true}",
        ),
    ] {
        let report = check(body, contract);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }
}

#[test]
fn vector_length_contracts_preserve_the_reduction_result_and_indices() {
    let source = r#"(ns demo.bounds (:require [clojure.spec.alpha :as s]))
(defn last-value {:t/sig '[(s/coll-of number? :kind vector? :min-count 1) :-> number?]} [values]
  (reduce-kv (fn [_ _ item] item) nil values))
(defn last-index {:t/sig '[(s/coll-of number? :kind vector? :min-count 1) :-> int?]} [values]
  (reduce-kv (fn [_ index _] index) nil values))
(defn second-index {:t/sig '[(s/coll-of number? :kind vector? :count 2) :-> #{true}]} [values]
  (= 1 (reduce-kv (fn [_ index _] index) nil values)))
(defn empty {:t/sig '[(s/coll-of number? :kind vector? :max-count 0) :-> #{:empty}]} [values]
  (reduce-kv (fn [_ _ _] (inc "never called")) :empty values))
(defn wrong-cast {:t/sig '[(s/coll-of number? :kind vector? :max-count 0) :-> any?]} [values]
  (reduce-kv false :empty values))
(defn open {:t/sig '[any? :-> any?]} [values]
  (reduce-kv (fn [_ _ item] item) nil values))"#;
    let report = Session::default().check("reduce-kv-bounds.clj", source);
    let [error, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.expected.as_deref(), Some("Callable or Nil"));
    assert_eq!(error.actual.as_deref(), Some("false"));
    assert_eq!(
        &source[error.span.start.offset..error.span.end.offset],
        "false"
    );
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(
        &source[gap.span.start.offset..gap.span.end.offset],
        "values"
    );
}

#[test]
fn empty_inputs_return_initial_value_with_jvm_reducer_casts() {
    for body in [
        "(reduce-kv 7 :initial nil)",
        "(reduce-kv nil :initial [])",
        "(reduce-kv 'ignored :initial {})",
        "(reduce-kv inc :initial {})",
    ] {
        let report = check(body, "#{:initial}");
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }
    for (body, code) in [
        ("(reduce-kv 7 :initial {})", "PNX2322"),
        ("(reduce-kv 7 :initial [])", "PNX2322"),
        ("(reduce-kv inc :initial [1])", "PNX2554"),
        ("(reduce-kv inc [])", "PNX2554"),
        ("(reduce-kv inc :initial 42)", "PNX2322"),
    ] {
        let report = check(body, "#{:initial}");
        let [error] = report.diagnostics.as_slice() else {
            panic!("{body}: {report:#?}");
        };
        assert!(!report.ok && report.complete, "{body}: {report:#?}");
        assert_eq!(error.code, code, "{body}: {report:#?}");
    }
}

#[test]
fn eager_argument_effects_reach_the_handler_before_reduction() {
    let report = check(
        r#"(try
               (reduce-kv (fnil + (throw (ex-info "reducer" {:stage :reducer})))
                          (throw (ex-info "initial" {:stage :initial}))
                          (throw (ex-info "input" {:stage :input})))
               (catch clojure.lang.ExceptionInfo e (:stage (ex-data e))))"#,
        "#{:reducer}",
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn open_maps_and_unbounded_growth_report_analysis_gaps() {
    let report = Session::default().check(
        "open.clj",
        "(defn run {:t/sig '[map? :-> number?]} [row]
           (reduce-kv (fn [acc _ _] acc) 0 row))",
    );
    assert!(!report.complete);
    assert_eq!(report.diagnostics[0].code, "PNX9001");
    assert!(report.diagnostics[0].message.contains("open map"));

    let inputs = "1 ".repeat(16);
    let report = check(
        &format!("(reduce-kv (fn [acc _ _] [acc acc]) nil [{inputs}])"),
        "(clojure.spec.alpha/coll-of nil? :kind vector?)",
    );
    assert!(!report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert_eq!(report.diagnostics[0].code, "PNX9001");
    assert!(report.diagnostics[0].message.contains("accumulator shape"));
}

#[test]
fn truthiness_of_an_open_value_does_not_prove_a_reduction_mismatch() {
    let source = r#"(defn known {:t/sig '[:-> map?]} []
  (when-let [input {:ok 1}] (reduce-kv (fn [out k v] (assoc out k v)) {} input)))
(defn wrong {:t/sig '[:-> t/any]} []
  (reduce-kv (fn [out k v] out) {} :clojure.spec.alpha/invalid))
(defn opaque {:t/sig '[t/any :-> t/any]} [input]
  (when-let [remaining input]
    (reduce-kv (fn [out k v] out) {} remaining)))"#;
    let report = Session::default().check("demo.clj", source);
    let [wrong, opaque] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(wrong.code, "PNX2322");
    assert_eq!(wrong.span.start.line(), 4);
    assert_eq!(opaque.code, "PNX9001");
    assert_eq!(opaque.severity, "warning");
    assert_eq!(
        &source[opaque.span.start.offset..opaque.span.end.offset],
        "remaining"
    );
    assert!(opaque.message.contains("Cannot prove"));
}

#[test]
fn reduce_kv_fallback_checks_fixed_ordinary_lists_in_order() {
    let source = r#"(defn paired {:t/sig '[:-> #{:a}]} []
  (reduce-kv (fn [_ key _] (reduced key)) nil (list (find {:a 1} :a) 42)))
(defn no-reducer {:t/sig '[:-> #{:empty}]} []
  (reduce-kv false :empty (list)))
(defn wrong-entry {:t/sig '[:-> t/any]} []
  (reduce-kv (fn [out key value] (assoc out key value)) {} (list (find {:a 1} :a) "oops")))
(defn unknown-entry {:t/sig '[t/any :-> t/any]} [entry]
  (reduce-kv (fn [out key value] (assoc out key value)) {} (list entry)))"#;
    let report = Session::default().check("demo.clj", source);
    let [wrong, opaque] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(wrong.code, "PNX2322");
    assert_eq!(wrong.expected.as_deref(), Some("java.util.Map.Entry"));
    assert_eq!(
        &source[wrong.span.start.offset..wrong.span.end.offset],
        "\"oops\""
    );
    assert_eq!(opaque.code, "PNX9001");
    assert_eq!(
        &source[opaque.span.start.offset..opaque.span.end.offset],
        "entry"
    );
}

#[test]
fn reduce_kv_distinguishes_empty_primitive_and_unproved_reference_array_inputs() {
    let source = r#"(ns array-reduction)
(defn empty-array {:t/sig '[:-> #{:initial}]} []
  (reduce-kv false :initial (object-array 0)))
(defn invalid-input {:t/sig '[:-> #{:caught}]} []
  (try (reduce-kv (fn [acc _ _] acc) nil (long-array [1]))
       (catch ClassCastException _ :caught)))
(defn entries {:t/sig '[:-> any?]} []
  (reduce-kv (fn [_ _ v] v) nil (object-array [(find {:a false} :a)])))"#;
    let report = Session::default().check("reduce-kv-array.clj", source);
    let [error, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.expected.as_deref(), Some("java.util.Map.Entry"));
    assert_eq!(
        &source[error.span.start.offset..error.span.end.offset],
        "(long-array [1])"
    );
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.severity, "warning");
    assert_eq!(
        &source[gap.span.start.offset..gap.span.end.offset],
        "(object-array [(find {:a false} :a)])"
    );

    let app = Source {
        path: "reduce-kv-array.clj",
        source,
    };
    let writer = Source {
        path: "startup.clj",
        source: "(ns startup) (alter-var-root #'clojure.core/reduce-kv (fn [_] (fn [_ x _] x)))",
    };
    let mut session = Session::default();
    assert_eq!(
        session.check_project(&[app], None).files[0].diagnostics[0].code,
        "PNX2322"
    );
    let changed = session.check_project(&[app, writer], None);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322"),
        "{changed:#?}"
    );
    assert_eq!(
        session.check_project(&[app], None).files[0].diagnostics[0].code,
        "PNX2322"
    );
}

#[test]
fn reduce_kv_uses_string_emptiness_before_the_entry_cast() {
    let source = r#"(ns string-reduction)
(defn empty-input {:t/sig '[:-> #{:empty}]} [] (reduce-kv false :empty ""))
(defn nonempty-input {:t/sig '[string? :-> #{:caught}]} [text]
  (if (< 0 (count text))
    (try (reduce-kv (fn [_ _ value] value) nil text)
         (catch ClassCastException _ :caught))
    :caught))
(defn open-input {:t/sig '[string? :-> nil?]} [input] (reduce-kv false nil input))"#;
    let report = Session::default().check("reduce-kv-string.clj", source);
    let [error, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("Character"));
    assert_eq!(
        &source[error.span.start.offset..error.span.end.offset],
        "text"
    );
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.severity, "warning");
    assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "input");
}

#[test]
fn first_class_assoc_preserves_map_fields_in_calls_and_reductions() {
    let source = r#"(defn copied {:t/sig '[:-> #{false}]} []
  (:flag (reduce-kv assoc {} {:flag false})))
(defn updated {:t/sig '[:-> #{"ready"}]} []
  (let [update assoc]
    (:name (update {:flag false} :name "ready"))))
(defn spread {:t/sig '[:-> #{false}]} []
  (:flag (apply assoc {} [:name "ready" :flag false])))
(defn broken {:t/sig '[:-> t/any]} []
  (let [update assoc] (update {} :name)))
(defn opaque {:t/sig '[t/any :-> t/any]} [target]
  (let [update assoc] (update target :name "ready")))"#;
    let report = Session::default().check("demo.clj", source);
    let [wrong, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(wrong.code, "PNX2554");
    assert_eq!(
        &source[wrong.span.start.offset..wrong.span.end.offset],
        "(update {} :name)"
    );
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.span.start.line(), 11);
}
