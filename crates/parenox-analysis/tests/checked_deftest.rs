use std::collections::BTreeSet;

use parenox_analysis::{Report, Session, Source};

const VENDOR: Source = Source {
    path: "vendor.edn",
    source: "{vendor/label [string? :-> string?]}",
};

fn app_report(report: &parenox_analysis::ProjectReport) -> &Report {
    report
        .files
        .iter()
        .find(|file| file.path == "app_test.clj")
        .unwrap()
}

fn check_with_vendor(source: &str) -> parenox_analysis::ProjectReport {
    Session::default().check_project_with_externs(
        &[Source {
            path: "app_test.clj",
            source,
        }],
        &[VENDOR],
    )
}

#[test]
fn checks_standard_literal_and_predicate_assertions_without_reporting_test_failures() {
    let source = r#"
(ns demo.checked-test
  (:require [clojure.test :as t :refer [deftest is testing]]))

(deftest scalars
  (testing "literal assertions"
    (is nil)
    (is false "this would fail only at runtime")
    (is true)
    (is 42)
    (is 1/2)
    (is :value)
    (is "value"))
  (t/testing "standard predicates"
    (t/is (= 1 2))
    (t/is (clojure.core/= :value :value))
    (is (nil? nil))
    (is (clojure.core/some? false))
    (is (true? true))
    (is (clojure.core/false? false))
    (is (not false))))
(clojure.test/deftest qualified
  (clojure.test/is (clojure.core/not true)))
"#;
    let report = Session::default().check("app_test.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
    assert!(report.diagnostics.is_empty(), "{report:#?}");
}

#[test]
fn ordinary_assertions_check_core_predicates_and_short_circuit_expressions() {
    let source = r#"(ns demo.assertions (:require [clojure.test :as t] [clojure.string :as s]))
        (t/deftest values
          (let [truth "ready"] (t/is truth))
          (t/is (string? "ready"))
          (t/is (and (map? {}) (vector? [])))
          (t/is (or true (s/trim :skipped)))
          (t/is (and false (s/trim :unreached)))
          (t/is #{:ready})
          (t/is {:value (s/trim :invalid-map-value)})
          (t/is (number? (s/trim :invalid-predicate-argument))))"#;
    let report = Session::default().check("predicates_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let spans: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, "PNX2322");
            &source[finding.span.start.offset..finding.span.end.offset]
        })
        .collect();
    assert_eq!(spans, [":invalid-map-value", ":invalid-predicate-argument"]);
}

#[test]
fn conditional_test_bodies_narrow_locals_and_check_reached_setup_calls() {
    let source = r#"(ns demo.conditional-tests
        (:require [clojure.test :as t] [clojure.string :as s] [clojure.spec.alpha :as spec]))
      (defn prepare {:t/sig '[string? :-> string?]} [value] (s/trim value))
      (defn optional {:t/sig '[boolean? :-> (spec/nilable string?)]} [ready?]
        (when ready? " ready "))
      (t/deftest conditionals
        (do
          (prepare "ready")
          (let [value (optional true)]
            (if (some? value)
              (t/is (= "ready" (s/trim value)))
              (t/is (nil? value))))
          (when false (t/is (= "" (s/trim :dead-when))))
          (when true (t/is (= "" (s/trim :live-when))))
          (if-let [ready (optional true)]
            (t/is (= "ready" (s/trim ready)))
            (t/is true))
          (when-let [flag false] (t/is (= "" (s/trim :dead-when-let))))
          (when-some [flag false] (t/is (= "" (s/trim flag))))
          (prepare :bad-setup)))
      (t/deftest stops
        (when-not false
          (let [ignored (throw (ex-info "stop" {}))]
            (t/is (= "" (s/trim :dead-after-throw)))))
        (t/is (= "" (s/trim :dead-after-condition))))"#;
    let report = Session::default().check("conditional_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let mismatches: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, "PNX2322");
            &source[finding.span.start.offset..finding.span.end.offset]
        })
        .collect();
    assert_eq!(mismatches, [":live-when", "flag", ":bad-setup"]);
}

#[test]
fn assertion_expressions_distinguish_caught_exceptions_from_divergence() {
    let source = r#"(ns demo.assertion-expressions (:require [clojure.test :as t] [clojure.string :as s]))
      (t/deftest macro-expressions
        (t/is (if true (string? "ready") (inc "unreachable-if")))
        (t/is (when-let [value nil] (inc "unreachable-binding")))
        (t/is (try (throw (ex-info "known" {:value "ready"}))
                   (catch ExceptionInfo error (= "ready" (:value (ex-data error))))))
        (t/is (-> :invalid-threaded-operand s/trim)))
      (t/deftest catches-exceptions
        (t/is (when true (throw (ex-info "test catches this" {}))))
        (t/is (= 1 (inc "after-caught-throw"))))
      (t/deftest diverges
        (t/is (do (loop [] (recur))))
        (t/is (= 1 (inc "unreached-after-loop"))))
      (t/deftest diverges-on-first-row
        (t/are [first-row] (= true (if first-row (loop [] (recur)) (inc "unreached-row")))
          true false)
        (t/is (= 1 (inc "unreached-after-table"))))"#;
    let report = Session::default().check("assertions_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let mismatches: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, "PNX2322");
            &source[finding.span.start.offset..finding.span.end.offset]
        })
        .collect();
    assert_eq!(
        mismatches,
        [":invalid-threaded-operand", "\"after-caught-throw\""]
    );
}

#[test]
fn two_assertions_report_distinct_argument_occurrences() {
    let source = r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v]))

(t/deftest duplicate-diagnostics
  (t/is (= "label" (v/label nil)))
  (t/testing "nested"
    (t/is (some? (v/label nil)) "same contract, different source occurrence")))
"#;
    let checked = check_with_vendor(source);
    let report = app_report(&checked);
    assert!(report.complete && !report.ok, "{checked:#?}");
    let [first, second] = report.diagnostics.as_slice() else {
        panic!("{checked:#?}");
    };
    for finding in [first, second] {
        assert_eq!(finding.code, "PNX2322", "{finding:#?}");
        assert_eq!(
            &source[finding.span.start.offset..finding.span.end.offset],
            "nil"
        );
        let contract = finding.contract.as_ref().unwrap();
        assert_eq!(contract.name, "vendor/label");
        assert_eq!(contract.path.as_deref(), Some(VENDOR.path));
    }
    assert_ne!(first.span, second.span);
    assert_ne!(first.id.as_deref().unwrap(), second.id.as_deref().unwrap());
}

#[test]
fn unsupported_assertions_keep_the_deftest_gap_and_only_proven_errors() {
    for unsupported in [
        "(t/is (= true (opaque/value)))",
        r#"(t/is (thrown-with-msg? fixture.UnavailableException #"message" 1))"#,
        "(t/are [k] (= {k :first :value :second} {:value :second}) :value)",
        "(t/is true (str \"computed message\"))",
        "(t/is)",
    ] {
        let source = format!(
            r#"
(ns demo.checked-test
  (:require [clojure.test :as t] [vendor :as v] [opaque :as opaque]))

(t/deftest covered (t/is false))
(t/deftest partial
  (t/is (= "label" (v/label nil)))
  {unsupported})
"#
        );
        let checked = check_with_vendor(&source);
        let report = app_report(&checked);
        assert!(!report.complete, "{unsupported}: {checked:#?}");
        let [gap, mismatch] = report.diagnostics.as_slice() else {
            panic!("{unsupported}: {checked:#?}");
        };
        assert_eq!(gap.code, "PNX9001", "{gap:#?}");
        assert_eq!(gap.severity, "warning", "{gap:#?}");
        assert_eq!(
            gap.span.start.offset,
            source.find("(t/deftest partial").unwrap() + 1
        );
        assert_eq!(mismatch.code, "PNX2322", "{mismatch:#?}");
        assert_eq!(
            &source[mismatch.span.start.offset..mismatch.span.end.offset],
            "nil"
        );
    }
}

#[test]
fn thrown_assertions_allow_proven_expected_runtime_failures() {
    let source = r#"
(ns demo.expected-failure (:require [clojure.test :as t]))
(t/deftest expected
  (t/is (thrown? ClassCastException (inc "deliberate cast failure")))
  (t/is (thrown? IndexOutOfBoundsException (aget (int-array 0) 0)))
  (t/is (thrown? java.lang.IllegalArgumentException (select-keys {:a 1} :a)))
  (let [thrown? (constantly false)]
    (t/is (thrown? RuntimeException (throw (ex-info "data" {:code :expected})))))
  (t/is (thrown? Exception 1)))
"#;
    let report = Session::default().check("expected_failure_test.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let source = r#"
(ns demo.expected-failure (:require [clojure.test :as t]))
(t/deftest unexpected
  (t/is (thrown? ArithmeticException (inc "unexpected cast failure"))))
"#;
    let report = Session::default().check("expected_failure_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        r#""unexpected cast failure""#
    );
}

#[test]
fn table_assertions_check_map_values_at_the_original_row_site() {
    let source = r#"(ns demo.tables (:require [clojure.test :as t] [clojure.string :as str]))
        (t/deftest rows
          (t/are [key value] (= {key (str/trim value)} {:label "text"})
            :label " text "
            :label 42)
          (t/are [member] (= #{member :present} #{:ready :present}) :ready))"#;
    let report = Session::default().check("tables_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    let range = finding.span.start.offset..finding.span.end.offset;
    assert_eq!(&source[range], "42");
}

#[test]
fn table_assertions_report_the_invalid_row_operand() {
    let source = r#"
(ns demo.checked-table (:require [clojure.test :as t] [clojure.string :as s]))
(t/deftest checked
  (t/are [candidate expected] (= expected (s/trim candidate))
    " a " "a"
    42 "b"
    " c " "c"))
"#;
    let report = Session::default().check("table_test.clj", source);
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
fn table_assertions_substitute_before_evaluating_expressions() {
    let source = r#"
(ns demo.checked-table (:require [clojure.test :as t] [clojure.string :as s]))
(t/deftest checked
  (let [word "example"]
    (t/are [text expected unused] (= expected (s/trim text))
      (str " " word) word (opaque/not-evaluated)))
  (t/are [item] (= 'item item) :example)
  (t/are [] (opaque/no-rows)))
"#;
    let report = Session::default().check("table_test.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn shadowing_and_assert_expr_extensions_keep_assertions_opaque() {
    for (source, replacement) in [
        (
            r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v]))
(t/deftest replaced (t/is (= "label" (v/label nil))))
"#,
            Some(Source {
                path: "clojure/test.clj",
                source: r#"
(ns clojure.test)
(defmacro deftest [name & body] `(defn ~name [] nil))
(defmacro is [form] nil)
"#,
            }),
        ),
        (
            r#"
(ns demo.checked-test
  (:require [clojure.test :as t] [vendor :as v] [demo.assertion-extension]))
(t/deftest custom (t/is (= "label" (v/label nil))))
"#,
            Some(Source {
                path: "demo/assertion_extension.clj",
                source: r#"
(ns demo.assertion-extension (:require [clojure.test :as t]))
(defmethod t/assert-expr '= [message form] nil)
"#,
            }),
        ),
        (
            r#"
(ns demo.checked-test
  (:refer-clojure :exclude [nil?])
  (:require [clojure.test :as t] [vendor :as v]))
(defn nil? {:t/sig '[any? :-> boolean?]} [_] true)
(t/deftest shadowed (t/is (nil? (v/label nil))))
"#,
            None,
        ),
    ] {
        let mut sources = vec![Source {
            path: "app_test.clj",
            source,
        }];
        sources.extend(replacement);
        let checked = Session::default().check_project_with_externs(&sources, &[VENDOR]);
        let report = app_report(&checked);
        assert!(!report.complete, "{checked:#?}");
        assert!(!report.diagnostics.is_empty(), "{checked:#?}");
        assert!(
            report
                .diagnostics
                .iter()
                .all(|finding| finding.code == "PNX9001"),
            "{checked:#?}"
        );
    }
}

#[test]
fn a_warm_extern_edit_rechecks_an_unchanged_deftest() {
    let app = Source {
        path: "app_test.clj",
        source: r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v]))
(t/deftest vendor-contract (t/is (= "label" (v/label nil))))
"#,
    };
    let accepts_nil = Source {
        source: "{vendor/label [(clojure.spec.alpha/nilable string?) :-> string?]}",
        ..VENDOR
    };
    let mut session = Session::default();
    for _ in 0..2 {
        let checked = session.check_project_with_externs(&[app], &[accepts_nil]);
        assert!(checked.ok && checked.complete, "{checked:#?}");
    }

    let changed = session.check_project_with_externs(&[app], &[VENDOR]);
    let report = app_report(&changed);
    assert!(report.complete && !report.ok, "{changed:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{changed:#?}");
    };
    assert_eq!(finding.code, "PNX2322", "{finding:#?}");
    assert_eq!(
        &app.source[finding.span.start.offset..finding.span.end.offset],
        "nil"
    );
    assert_eq!(
        finding.contract.as_ref().unwrap().path.as_deref(),
        Some(VENDOR.path)
    );

    let warm = session.check_project_with_externs(&[app], &[VENDOR]);
    assert_eq!(app_report(&warm).diagnostics[0].id, finding.id, "{warm:#?}");
    let restored = session.check_project_with_externs(&[app], &[accepts_nil]);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn an_unreported_test_sees_a_provider_change_when_selected_again() {
    let app = Source {
        path: "app_test.clj",
        source: r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v] [clojure.string :as s]))
(t/deftest report-when-selected (t/is (= "label" (s/trim (v/value)))))
"#,
    };
    let vendor = Source {
        path: "vendor.clj",
        source: "(ns vendor) (defn value {:t/sig '[:-> string?]} [] \"label\")",
    };
    let changed = Source {
        source: "(ns vendor) (defn value {:t/sig '[:-> integer?]} [] 42)",
        ..vendor
    };
    let app_only = BTreeSet::from([app.path]);
    let vendor_only = BTreeSet::from([vendor.path]);
    let mut session = Session::default();

    let checked = session.check_project_documents(&[app, vendor], &[], &app_only);
    assert!(checked.ok && checked.complete, "{checked:#?}");
    let checked = session.check_project_documents(&[app, changed], &[], &vendor_only);
    assert!(checked.ok && checked.complete, "{checked:#?}");
    assert_eq!(checked.files[0].path, vendor.path);
    let checked = session.check_project_documents(&[app, changed], &[], &app_only);
    let report = app_report(&checked);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{checked:#?}");
    };
    assert!(report.complete, "{checked:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &app.source[finding.span.start.offset..finding.span.end.offset],
        "(v/value)"
    );
}

#[test]
fn edits_to_assertion_dispatch_override_a_cached_test_result() {
    let app = Source {
        path: "app_test.clj",
        source: r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v] [demo.extension]))
(t/deftest assertion-dispatch (t/is (= "label" (v/label nil))))
"#,
    };
    let builtins = Source {
        path: "demo/extension.clj",
        source: "(ns demo.extension (:require [clojure.test :as t]))",
    };
    let extension = Source {
        source: "(ns demo.extension (:require [clojure.test :as t]))
(defmethod t/assert-expr '= [message form] nil)",
        ..builtins
    };
    let mut session = Session::default();
    for (dispatch, complete, code) in [
        (builtins, true, "PNX2322"),
        (extension, false, "PNX9001"),
        (builtins, true, "PNX2322"),
    ] {
        let checked = session.check_project_with_externs(&[app, dispatch], &[VENDOR]);
        let report = app_report(&checked);
        assert_eq!(report.complete, complete, "{checked:#?}");
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{checked:#?}");
        };
        assert_eq!(finding.code, code, "{checked:#?}");
    }
}

#[test]
fn an_unproven_operand_compatibility_keeps_the_coverage_gap() {
    let app = Source {
        path: "app_test.clj",
        source: r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v] [clojure.string :as str]))
(t/deftest unchecked-input (t/is (= "label" (str/trim (v/value)))))
"#,
    };
    let externs = Source {
        source: "{vendor/value [:-> any?]}",
        ..VENDOR
    };
    let checked = Session::default().check_project_with_externs(&[app], &[externs]);
    let report = app_report(&checked);
    assert!(!report.complete, "{checked:#?}");
    assert_eq!(report.diagnostics.len(), 1, "{checked:#?}");
    assert_eq!(report.diagnostics[0].code, "PNX9001", "{checked:#?}");
}

#[test]
fn covering_a_test_rechecks_a_function_whose_unknown_type_was_already_masked() {
    let opaque = r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v] [clojure.string :as str]))
(defn example {:t/sig '[:-> string?]} [] (str/trim (v/value)))
(t/deftest checking (t/is (thrown-with-msg? fixture.UnavailableException #"message" 0)))
"#;
    let covered = opaque.replace(
        r#"(thrown-with-msg? fixture.UnavailableException #"message" 0)"#,
        "false",
    );
    let externs = Source {
        source: "{vendor/value [:-> any?]}",
        ..VENDOR
    };
    let mut session = Session::default();
    for (source, expected) in [
        (opaque, "PNX9001"),
        (&covered, "PNX9004"),
        (opaque, "PNX9001"),
    ] {
        let app = Source {
            path: "app_test.clj",
            source,
        };
        let checked = session.check_project_with_externs(&[app], &[externs]);
        let report = app_report(&checked);
        assert!(!report.complete, "{checked:#?}");
        assert_eq!(report.diagnostics.len(), 1, "{checked:#?}");
        assert_eq!(report.diagnostics[0].code, expected, "{checked:#?}");
        assert_eq!(report.stats.checked_functions, 1, "{checked:#?}");
    }
}

#[test]
fn checked_assertions_preserve_source_reference_findings_when_externs_disagree() {
    let app = Source {
        path: "app_test.clj",
        source: r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v]))
(t/deftest wrong-source-arity (t/is (= (v/label "a" "b") "")))
(t/deftest missing-source-var (t/is (= (v/missing) "")))
"#,
    };
    let vendor = Source {
        path: "vendor.clj",
        source: "(ns vendor)\n(defn label [x] x)",
    };
    let externs = Source {
        source: "{vendor/label [string? string? :-> string?] vendor/missing [:-> string?]}",
        ..VENDOR
    };
    let checked = Session::default().check_project_with_externs(&[app, vendor], &[externs]);
    let report = app_report(&checked);
    let codes: Vec<_> = report
        .diagnostics
        .iter()
        .map(|item| item.code.as_str())
        .collect();
    assert_eq!(codes, ["PNX2554", "PNX2304"], "{checked:#?}");
}

#[test]
fn quoted_assertion_extensions_and_prior_namespace_updates_keep_test_bodies_opaque() {
    for setup in [
        "(def extension (resolve 't/assert-expr))\n(.addMethod ^clojure.lang.MultiFn @extension '= (fn [_ _] true))",
        "(ns-unalias *ns* 't)\n(alias 't 'other.test)",
    ] {
        let source = format!(
            "(ns demo.checked-test (:require [clojure.test :as t] [clojure.string :as str]))
{setup}
(t/deftest hidden (t/is (= \"\" (str/trim 42))))"
        );
        let report = Session::default().check("app_test.clj", &source);
        assert!(!report.complete, "{report:#?}");
        assert!(report.diagnostics.iter().all(|item| item.code != "PNX2322"));
        assert!(report.diagnostics.iter().any(|item| {
            item.message
                .contains("Type checking for t/deftest declarations is unavailable")
        }));
    }
}

#[test]
fn test_vars_replacing_source_definitions_or_builtins_keep_the_declaration_gap() {
    for (definitions, name) in [
        (
            "(defn label {:t/sig '[:-> string?]} [] \"example\")",
            "label",
        ),
        ("", "str"),
        ("", "defn"),
        ("(t/deftest repeated (t/is true))", "repeated"),
    ] {
        let source = format!(
            "(ns demo.checked-test (:require [clojure.test :as t]))
{definitions}
(t/deftest {name} (t/is true))"
        );
        let report = Session::default().check("app_test.clj", &source);
        assert!(!report.complete, "{name}: {report:#?}");
        assert!(report.diagnostics.iter().any(|item| item.code == "PNX9001"));
    }
}

#[test]
fn an_unexecuted_type_comparison_does_not_block_a_checked_assertion() {
    let app = Source {
        path: "app_test.clj",
        source: r#"
(ns demo.checked-test (:require [clojure.test :as t] [vendor :as v] [clojure.string :as str]))
(t/deftest unreachable-mismatch
  (t/is (= :ok (if true :ok (str/upper-case (v/value))))))
"#,
    };
    let externs = Source {
        source: "{vendor/value [:-> any?]}",
        ..VENDOR
    };
    let checked = Session::default().check_project_with_externs(&[app], &[externs]);
    assert!(checked.ok && checked.complete, "{checked:#?}");
}
