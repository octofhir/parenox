use parenox::{Report, Session};

fn check(body: &str) -> Report {
    let source = format!("(ns demo (:require [clojure.spec.alpha :as s]))\n{body}");
    Session::default().check("map_keys.clj", &source)
}

#[test]
fn checks_string_keyed_catalog_and_reports_nil_and_wrong_dictionary_values() {
    let mut session = Session::default();
    let report = session.check("map_keys.clj", include_str!("../examples/map_keys.clj"));
    assert!(report.ok && report.complete, "{report:#?}");

    let report = session.check(
        "map_keys_bad.clj",
        include_str!("../examples/map_keys_bad.clj"),
    );
    assert!(report.complete && !report.ok, "{report:#?}");
    let [lookup, update] = &report.diagnostics[..] else {
        panic!("{report:#?}");
    };
    assert_eq!(lookup.actual.as_deref(), Some("Nil | Number"));
    assert_eq!(update.expected.as_deref(), Some("Map<String, Number>"));
    assert_eq!(
        update.actual.as_deref(),
        Some("Map<String, Number | String>")
    );
}

#[test]
fn scopes_dynamic_presence_to_both_bindings() {
    for (expression, expected) in [
        ("(if (contains? m k) (inc (get m k)) 0)", None),
        (
            "(if (contains? m k) (let [k other-key] (inc (get m k))) 0)",
            Some("PNX2322"),
        ),
        (
            "(if (contains? m k) (let [m other-map] (inc (get m k))) 0)",
            Some("PNX2322"),
        ),
        (
            "(if (contains? m k) (as-> other-map m (inc (get m k))) 0)",
            Some("PNX2322"),
        ),
        (
            "(if (contains? m k) (inc (get m other-key)) 0)",
            Some("PNX2322"),
        ),
        ("(if (contains? m k) 0 (req! m k))", Some("PNX2741")),
    ] {
        let report = check(&format!(
            "(s/def ::prices (s/map-of string? number?))
             (defn f {{:t/sig '[::prices string? ::prices string? :-> number?]}}
               [m k other-map other-key] {expression})"
        ));
        assert!(report.complete, "{expression}: {report:#?}");
        let codes: Vec<_> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, expected.as_slice(), "{expression}: {report:#?}");
    }

    let report = check(
        r#"(defn f {:t/sig '[(s/map-of string? number?) string? :-> string?]} [m k]
             (if (contains? m k) "present" (get m k "missing")))"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");

    let report = check(
        "(defn f {:t/sig '[map? string? :-> number?]} [m k]
           (if (contains? m k) (get m k) 0))",
    );
    assert!(!report.ok && !report.complete, "{report:#?}");
    assert_eq!(report.diagnostics[0].code, "PNX9003");
}

#[test]
fn dynamic_presence_follows_the_exact_nested_dictionary_and_key_binding() {
    for (expression, expected) in [
        ("(get (:labels owner) k)", None),
        ("(get-in (:labels owner) [k])", None),
        ("(get-in owner [:labels k])", None),
        ("(get-in owner [:labels k] :missing)", None),
        ("(let [saved (:labels owner)] (get saved k))", None),
        ("(get (:other owner) k)", Some("PNX2322")),
        ("(get (:labels owner) other-key)", Some("PNX2322")),
        (
            "(let [owner other-owner] (get (:labels owner) k))",
            Some("PNX2322"),
        ),
        (
            "(let [k other-key] (get (:labels owner) k))",
            Some("PNX2322"),
        ),
    ] {
        let source = format!(
            "(s/def ::labels (s/map-of string? string?))
             (defn f {{:t/sig '[{{:labels ::labels :other ::labels}} string? {{:labels ::labels}} string? :-> string?]}}
               [owner k other-owner other-key]
               (if (contains? (:labels owner) k) (subs {expression} 0) \"missing\"))"
        );
        let report = check(&source);
        assert!(report.complete, "{expression}: {report:#?}");
        let codes: Vec<_> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, expected.as_slice(), "{expression}: {report:#?}");
    }

    let report = check(
        r#"(defn f {:t/sig '[{:labels (s/map-of string? (s/nilable string?))} string? :-> string?]}
  [owner k]
  (if (contains? (:labels owner) k) (subs (get (:labels owner) k) 0) "missing"))"#,
    );
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("Nil | String"));

    let report = check(
        r#"(s/def ::labels (s/map-of string? string?))
(s/def ::owner (s/keys :opt-un [::labels]))
(defn f {:t/sig '[::owner string? :-> string?]} [owner k]
  (if (contains? (get owner :labels {"fallback" "ok"}) k)
    (subs (get-in owner [:labels k]) 0)
    "missing"))"#,
    );
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("Nil | String"));
}

#[test]
fn failed_nested_contains_makes_required_lookup_a_proven_error() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn f {:t/sig '[{:labels (s/map-of string? string?)} string? :-> string?]}
  [owner k]
  (if (contains? (:labels owner) k)
    "present"
    (req! (:labels owner) k)))"#;
    let report = Session::default().check("demo.clj", source);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete);
    assert_eq!(error.code, "PNX2741");
    assert_eq!(&source[error.span.start.offset..error.span.end.offset], "k");
    assert!(error.message.contains("`k`"));
    assert!(
        error
            .help
            .as_deref()
            .is_some_and(|help| help.contains("contains?"))
    );
}

#[test]
fn saved_contains_result_refines_the_same_dictionary_and_key() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn present {:t/sig '[{:labels (s/map-of string? string?)} string? :-> string?]} [owner k]
  (let [present? (contains? (:labels owner) k) saved present?]
    (if saved (subs (get-in owner [:labels k]) 0) "missing")))
(defn absent {:t/sig '[(s/map-of string? number?) string? :-> #{:present :missing}]} [m k]
  (let [present? (contains? m k)]
    (if present? :present (get m k :missing))))
(defn optional {:t/sig '[(t/map {:opt {:title string?}}) :-> string?]} [m]
  (let [present? (contains? m :title)]
    (if-not present? "missing" (subs (:title m) 0))))
(defn explicit-true {:t/sig '[(s/map-of string? string?) string? :-> string?]} [m k]
  (let [present? (contains? m k)]
    (if (= true present?) (subs (get m k) 0) "missing")))
(defn explicit-false {:t/sig '[(s/map-of string? number?) string? :-> #{:present :missing}]} [m k]
  (let [present? (contains? m k)]
    (if (false? present?) (get m k :missing) :present)))"#;
    let report = Session::default().check("map_keys.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn a_saved_contains_result_requires_a_truth_test_and_the_original_binding() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn non-nil {:t/sig '[(s/map-of string? string?) string? :-> string?]} [m k]
  (let [present? (contains? m k)]
    (if (some? present?) (subs (get m k) 0) "missing")))
(defn rebound {:t/sig '[(s/map-of string? string?) string? string? :-> string?]} [m k other]
  (let [present? (contains? m k) k other]
    (if present? (subs (get m k) 0) "missing")))
(defn shadowed {:t/sig '[(s/map-of string? string?) string? :-> string?]} [m k]
  (let [contains? (fn [_m _k] true) present? (contains? m k)]
    (if present? (subs (get m k) 0) "missing")))"#;
    let report = Session::default().check("map_keys.clj", source);
    assert!(report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 3, "{report:#?}");
    for finding in report.diagnostics {
        assert_eq!(finding.code, "PNX2322");
        assert_eq!(finding.actual.as_deref(), Some("Nil | String"));
        let span = finding.span;
        assert_eq!(&source[span.start.offset..span.end.offset], "(get m k)");
    }
}

#[test]
fn preserves_fixed_string_fields_and_tracks_possible_dynamic_overwrites() {
    for (args, params, ret, expression, expected) in [
        ("", "[]", "string?", r#"(get {:x 1 "x" "text"} "x")"#, None),
        (
            "",
            "[]",
            "number?",
            r#"(let [{price "sku"} {"sku" 4}] (inc price))"#,
            None,
        ),
        (
            "",
            "[]",
            "(s/map-of string? number?)",
            r#"(assoc-in {"sku" 1} ["other"] 2)"#,
            None,
        ),
        (
            "",
            "[]",
            "number?",
            r#"(get-in (update-in nil ["sku" :price] (fnil inc 0)) ["sku" :price])"#,
            None,
        ),
        (
            "string?",
            "[k]",
            "number?",
            r#"(get (assoc {:price 4} k "pending") :price)"#,
            None,
        ),
        (
            "string?",
            "[k]",
            "number?",
            r#"(get (assoc {"price" 4} k "pending") "price")"#,
            Some("PNX2322"),
        ),
        ("string?", "[k]", "#{false}", "(contains? {} k)", None),
    ] {
        let report = check(&format!(
            "(defn f {{:t/sig '[{args} :-> {ret}]}} {params} {expression})"
        ));
        assert!(report.complete, "{expression}: {report:#?}");
        let codes: Vec<_> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, expected.as_slice(), "{expression}: {report:#?}");
    }
    let duplicate = check(r#"(defn f {:t/sig '[:-> number?]} [] (count {"x" 1 "x" 2}))"#);
    assert!(!duplicate.ok && !duplicate.complete, "{duplicate:#?}");
    assert_eq!(duplicate.diagnostics[0].code, "PNX9000");
}

#[test]
fn numeric_assoc_requires_evidence_of_the_stored_key_class() {
    let source = r#"
        (defn abstract-map {:t/sig '[{1 keyword?} :-> map?]} [m]
          (assoc m 1N :new))
        (defn new-class {:t/sig '[:-> map?]} []
          (assoc {1 :old} 2N :new))
        (defn quoted-class {:t/sig '[:-> map?]} []
          (assoc '{1N :old} 1 :new))
    "#;
    let report = Session::default().check("integer_keys.clj", source);
    assert!(!report.complete);
    let sites: Vec<_> = report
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
        sites,
        [("PNX9001", "1N"), ("PNX9001", "2N"), ("PNX9001", "1")]
    );
}

#[test]
fn assoc_invalidates_a_child_that_may_be_replaced() {
    let source = r#"
        (defn updated {:t/sig '[{1 #{:hit}} boolean? :-> #{:hit}]} [row which]
          (let [key (if which :nested :tag)]
            (get (:nested (assoc {:nested {1 :hit}} key row)) 1N :missing)))
    "#;
    let report = Session::default().check("possible_update.clj", source);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.ok && report.complete);
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some(":hit | :missing"));
}
#[test]
fn truthiness_guards_keep_associative_operations_on_open_values_opaque() {
    let source = r#"(ns demo)
(defn correct {:t/sig '[:-> #{"ready"}]} []
  (when-let [value {:title "ready"}] (get value :title)))
(defn wrong {:t/sig '[:-> string?]} []
  (get false :title 42))
(defn read-open {:t/sig '[t/any :-> t/any]} [input]
  (when-let [value input] (get value :title)))
(defn contains-open {:t/sig '[t/any :-> t/any]} [input]
  (when-let [value input] (contains? value :title)))
(defn write-open {:t/sig '[t/any :-> t/any]} [input]
  (when-let [value input] (assoc value :title "ready")))"#;
    let report = parenox::Session::default().check("demo.clj", source);
    let [wrong, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(wrong.code, "PNX2322");
    assert_eq!(wrong.span.start.line(), 5);
    assert_eq!(wrong.actual.as_deref(), Some("Number"));
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.span.start.line(), 11);
    assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "value");
}
