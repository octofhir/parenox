use parenox::Session;

#[test]
fn entry_access_distinguishes_known_entries_rejected_values_and_opaque_inputs() {
    let source = r#"
(ns entry (:require [clojure.spec.alpha :as s]))
(defn active {:t/sig '[:-> #{false}]} [] (val (first {:active false})))
(defn absent-value {:t/sig '[:-> nil?]} [] (val (find {:active nil} :active)))
(defn missing {:t/sig '[:-> #{:caught}]} []
  (try (do (val (find {} :absent)) (inc "unreachable"))
       (catch NullPointerException _ :caught)))
(defn wrong-shape [] (key [:active false]))
(defn open-input {:t/sig '[any? :-> any?]} [candidate] (key candidate))
(defn open-vector {:t/sig '[(s/tuple keyword? boolean?) :-> any?]} [candidate]
  (val candidate))
(defn shadowed {:t/sig '[:-> number?]} []
  (let [key (fn [x] x)] (key 42)))
(defn spread {:t/sig '[:-> #{:active}]} [] (apply key [(first {:active true})]))
"#;
    let report = Session::default().check("entry.clj", source);
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.code != "PNX9002")
        .map(|finding| {
            let span = finding.span;
            (
                span.start.line(),
                &source[span.start.offset..span.end.offset],
                finding.code.as_str(),
                finding.severity,
                finding.contract.as_ref().map(|origin| origin.name.as_str()),
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            (
                6,
                "(find {} :absent)",
                "PNX2322",
                "error",
                Some("clojure.core/val")
            ),
            (
                8,
                "[:active false]",
                "PNX2322",
                "error",
                Some("clojure.core/key")
            ),
            (
                9,
                "candidate",
                "PNX9001",
                "warning",
                Some("clojure.core/key")
            ),
            (
                11,
                "candidate",
                "PNX9001",
                "warning",
                Some("clojure.core/val")
            ),
        ],
        "{report:#?}"
    );
}

#[test]
fn found_entries_keep_nil_and_false_through_presence_guards() {
    let entries = include_str!("../examples/entries.clj");
    let report = Session::default().check("entries.clj", entries);
    assert!(report.ok && report.complete, "{report:#?}");

    let source = r#"
        (defn nil-entry {:t/sig '[:-> nil?]} []
          (if-let [[found-key value :as entry] (find {:name nil} :name)]
            (if (= found-key (key entry)) value "different key")
            "missing"))
        (defn false-entry {:t/sig '[:-> #{false}]} []
          (val (apply find [{:enabled false} :enabled])))
        (defn missing-entry {:t/sig '[map? :-> nil?]} [row]
          (find (dissoc row :hidden) :hidden))
        (defn nil-target {:t/sig '[:-> nil?]} []
          (find nil 0.5))
    "#;
    let report = Session::default().check("presence.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn contains_guards_determine_find_presence_for_the_same_map_and_key() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn present {:t/sig '[{:labels (s/map-of string? string?)} string? :-> string?]} [owner k]
  (if (contains? (:labels owner) k) (val (find (:labels owner) k)) "missing"))
(defn absent {:t/sig '[{:labels (s/map-of string? string?)} string? :-> nil?]} [owner k]
  (when-not (contains? (:labels owner) k) (find (:labels owner) k)))
(defn open-absent {:t/sig '[map? string? :-> nil?]} [m k]
  (when-not (contains? m k) (find m k)))
(defn nullable-map {:t/sig '[(s/nilable (s/map-of string? string?)) string? :-> string?]} [m k]
  (if (contains? m k) (val (find m k)) "missing"))
(defn nil-value {:t/sig '[(s/map-of string? nil?) string? :-> nil?]} [m k]
  (when (contains? m k) (val (find m k))))
(defn false-value {:t/sig '[(s/map-of string? false?) string? :-> #{false}]} [m k]
  (if (contains? m k) (val (find m k)) false))"#;
    let report = Session::default().check("find.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn a_guarded_find_still_checks_the_value_and_respects_key_and_function_shadowing() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn wrong-field {:t/sig '[(s/map-of string? int?) string? :-> string?]} [m k]
  (if (contains? m k) (subs (val (find m k)) 0) "missing"))
(defn other-key {:t/sig '[(s/map-of string? string?) string? string? :-> string?]} [m k other]
  (if (contains? m k)
    (let [k other] (val (find m k)))
    "missing"))
(defn shadowed {:t/sig '[(s/map-of string? string?) string? :-> string?]} [m k]
  (let [find (fn [_m _k] nil)]
    (if (contains? m k) (val (find m k)) "missing")))"#;
    let report = Session::default().check("find.clj", source);
    assert!(report.complete, "{report:#?}");
    let [wrong, other, shadowed] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(wrong.code, "PNX2322");
    assert_eq!(wrong.expected.as_deref(), Some("String"));
    assert_eq!(other.code, "PNX2322");
    assert_eq!(
        other.actual.as_deref(),
        Some("Nil | MapEntry<String, String>")
    );
    assert_eq!(shadowed.code, "PNX2322");
    assert_eq!(shadowed.actual.as_deref(), Some("Nil"));
}

#[test]
fn testing_a_find_result_refines_the_dictionary_in_both_branches() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn found {:t/sig '[{:labels (s/map-of string? string?)} string? :-> string?]} [owner k]
  (if-let [[_ value] (find (:labels owner) k)]
    (str value (subs (get-in owner [:labels k]) 0))
    "missing"))
(defn non-nil {:t/sig '[(s/map-of string? string?) string? :-> string?]} [m k]
  (if-some [entry (find m k)] (subs (get m k) 0) "missing"))
(defn absent {:t/sig '[(s/map-of string? number?) string? :-> #{:present :missing}]} [m k]
  (let [entry (find m k) saved entry]
    (if (nil? saved) (get m k :missing) :present)))
(defn lookup-alias {:t/sig '[(s/map-of string? string?) (s/map-of string? string?) string? :-> string?]}
  [m other k]
  (let [saved m entry (find m k) m other]
    (if entry (subs (get saved k) 0) "missing")))
(defn keyword-key {:t/sig '[(t/map {:opt {:title string?}}) :-> string?]} [m]
  (if (some? (find m :title)) (subs (:title m) 0) "missing"))"#;
    let report = Session::default().check("find.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn find_facts_keep_nil_values_and_the_original_bindings() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn nilable-value {:t/sig '[(s/map-of string? (s/nilable string?)) string? :-> string?]} [m k]
  (if (find m k) (subs (get m k) 0) "missing"))
(defn rebound {:t/sig '[(s/map-of string? string?) string? string? :-> string?]} [m k other]
  (let [entry (find m k) k other]
    (if entry (subs (get m k) 0) "missing")))
(defn shadowed {:t/sig '[(s/map-of string? string?) string? :-> string?]} [m k]
  (let [find (fn [_map _key] :yes) entry (find m k)]
    (if entry (subs (get m k) 0) "missing")))"#;
    let report = Session::default().check("find.clj", source);
    assert!(report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 3, "{report:#?}");
    for finding in report.diagnostics {
        assert_eq!(finding.code, "PNX2322");
        assert_eq!(finding.actual.as_deref(), Some("Nil | String"));
        assert_eq!(
            &source[finding.span.start.offset..finding.span.end.offset],
            "(get m k)"
        );
    }
}

#[test]
fn finite_key_alternatives_keep_key_and_value_types_paired() {
    let source = r#"
        (ns demo (:require [clojure.spec.alpha :as s]))
        (defn choose {:t/sig '[#{:count :name}
                              :-> (s/or :count (s/tuple #{:count} number?)
                                        :name (s/tuple #{:name} string?))]}
          [selector]
          (find {:count 7 :name "Ada"} selector))
        (defn label {:t/sig '[(s/map-of string? (s/nilable string?)) string? :-> (s/nilable string?)]}
          [labels selector]
          (if-let [entry (find labels selector)] (val entry) "missing"))
    "#;
    let report = Session::default().check("choices.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let edited = source.replace(
        r#"(if-let [entry (find labels selector)] (val entry) "missing")"#,
        "(val (find labels selector))",
    );
    let report = Session::default().check("choices.clj", &edited);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.expected.as_deref(), Some("MapEntry"));
}

#[test]
fn indexed_inputs_return_entries_with_the_requested_index() {
    let source = r#"
        (ns demo (:require [clojure.spec.alpha :as s]))
        (defn fixed {:t/sig '[:-> number?]} [] (key (find [nil false] 1)))
        (defn nested {:t/sig '[:-> #{false}]} []
          (val (find (find {:status false} :status) 1)))
        (defn absent {:t/sig '[:-> nil?]} []
          (or (find [nil false] -1) (find [nil false] 2) (find [nil false] :unknown)))
        (defn typed {:t/sig '[(s/coll-of string? :kind vector?) :-> (s/nilable string?)]}
          [items]
          (when-let [entry (find items 1)] (val entry)))
    "#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn a_dictionary_find_returns_the_stored_key_domain() {
    let source = r#"(ns find-keys (:require [clojure.spec.alpha :as s]))
        (defn lookup {:t/sig '[(s/map-of string? number?) :-> (s/tuple string? number?)]} [m]
          (or (find m "key") ["key" 0]))"#;
    let report = Session::default().check("find_keys.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let overclaim = source.replace("(s/tuple string? number?)", r#"(s/tuple #{"key"} number?)"#);
    let report = Session::default().check("find_keys.clj", &overclaim);
    assert!(!report.ok && report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert!(
        finding
            .actual
            .as_deref()
            .unwrap()
            .contains("MapEntry<String, Number>")
    );
}

#[test]
fn find_returns_stored_keys_for_wider_or_equivalent_lookup_keys() {
    let source = r#"
        (ns find-keys (:require [clojure.spec.alpha :as s]))
        (defn fixed {:t/sig '[:-> int?]} []
          (if-let [entry (find {1 :present} 1N)] (key entry) 0))
        (defn either {:t/sig '[keyword?
                               :-> (s/or :count (s/tuple #{:count} int?)
                                         :label (s/tuple #{:label} string?)
                                         :absent nil?)]}
          [lookup]
          (find {:count 1 :label "ready"} lookup))
    "#;
    let report = Session::default().check("find_keys.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn ordinary_map_lookups_prove_equivalent_integer_keys() {
    let (source, _) = include_str!("fixtures/numeric-map-key-classes.clj")
        .split_once(";; JVM-only assertions.")
        .unwrap();
    let report = Session::default().check("lookup_keys.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
    let overclaim = source.replace("#{:hit :missing}", "#{:hit}");
    let report = Session::default().check("lookup_keys.clj", &overclaim);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some(":hit | :missing"));
}

#[test]
fn a_proven_find_retains_the_selected_collection() {
    for body in [
        r#"(mapv first (val (find {:stored [["x"]]} :stored)))"#,
        r#"(mapv first (val (find [[["x"]]] 4294967296N)))"#,
    ] {
        let source = format!(
            r#"(ns find-values (:require [clojure.spec.alpha :as s]))
            (defn read-value {{:t/sig '[:-> (s/tuple #{{"x"}})]}} [] {body})"#
        );
        let report = Session::default().check("find_values.clj", &source);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }
}

#[test]
fn diagnostics_distinguish_invalid_targets_and_unmodeled_keys() {
    let source = r#"
        (defn invalid {:t/sig '[:-> nil?]} [] (find #{:name} :name))
        (defn wide-index {:t/sig '[:-> nil?]} [] (find [:name] 9223372036854775808N))
        (defn undeclared {:t/sig '[map? :-> nil?]} [row] (find row :name))
    "#;
    let report = Session::default().check("diagnostics.clj", source);
    let [target, index, undeclared] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.ok && !report.complete, "{report:#?}");
    assert_eq!(target.contract.as_ref().unwrap().name, "clojure.core/find");
    for (diagnostic, code, syntax) in [
        (target, "PNX2322", "#{:name}"),
        (index, "PNX9001", "9223372036854775808N"),
        (undeclared, "PNX9003", ":name"),
    ] {
        assert_eq!(diagnostic.code, code);
        let span = diagnostic.span;
        assert_eq!(&source[span.start.offset..span.end.offset], syntax);
    }
}

#[test]
fn both_arguments_are_evaluated_even_when_the_target_is_nil() {
    let source = r#"
        (defn f {:t/sig '[:-> #{:key}]} []
          (try
            (find nil (throw (ex-info "key failed" {:stage :key})))
            (catch clojure.lang.ExceptionInfo e (:stage (ex-data e)))))
    "#;
    let report = Session::default().check("order.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}
