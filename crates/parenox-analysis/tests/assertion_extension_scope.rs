use parenox_analysis::{ProjectReport, Report, Session, Source};

const APP: Source = Source {
    path: "app_test.clj",
    source: r#"
(ns demo.checked-test (:require [clojure.test :as t] [clojure.string :as str]))
(t/deftest checked (t/is (= "" (str/trim 42))))
"#,
};

#[test]
fn an_unrelated_assertion_extension_can_appear_and_disappear_in_a_warm_snapshot() {
    let mut session = Session::default();
    let standard = session.check_project(&[APP], None);
    assert_standard_dispatch(&standard);

    for source in [
        r#"
(ns demo.extension (:require [clojure.test :as t]))
(def dispatch (resolve 't/assert-expr))
(.addMethod ^clojure.lang.MultiFn @dispatch '= (fn [_ _] true))
"#,
        r#"
(ns demo.extension (:require [clojure.test :as t]))
(def dispatch (resolve (first (keys '#::t{assert-expr true}))))
(.addMethod ^clojure.lang.MultiFn @dispatch '= (fn [_ _] true))
"#,
        r#"
(ns demo.extension (:require [clojure.test :refer [assert-expr]
                              :rename {assert-expr custom-dispatch}]))
(defmethod custom-dispatch '= [_ _] true)
"#,
    ] {
        let extension = Source {
            path: "extension.clj",
            source,
        };
        let blocked = session.check_project(&[APP, extension], None);
        assert_opaque_dispatch(&blocked);
        let warm_blocked = session.check_project(&[APP, extension], None);
        assert_opaque_dispatch(&warm_blocked);

        let restored = session.check_project(&[APP], None);
        assert_standard_dispatch(&restored);
        assert_eq!(
            app_report(&restored).diagnostics[0].id,
            app_report(&standard).diagnostics[0].id
        );
    }
}

#[test]
fn assertion_expansion_root_writes_replace_cached_builtin_checks() {
    let mut session = Session::default();
    assert_standard_dispatch(&session.check_project(&[APP], None));
    for source in [
        "(ns demo.writer (:require [clojure.test :as t])) \
         (alter-var-root #'t/try-expr (constantly (fn [& _] true)))",
        "(ns demo.writer (:require [clojure.test :as t])) \
         (alter-var-root #'t/is (constantly (fn [& _] true)))",
    ] {
        let writer = Source {
            path: "writer.clj",
            source,
        };
        assert_opaque_dispatch(&session.check_project(&[APP, writer], None));
        assert_standard_dispatch(&session.check_project(&[APP], None));
    }
}

#[test]
fn inert_assertion_extension_spellings_preserve_standard_dispatch() {
    let mut session = Session::default();
    for (path, source) in [
        (
            "provider.clj",
            r#"(ns demo.provider) (def data "assert-expr")"#,
        ),
        (
            "provider.clj",
            "(ns demo.provider)\n;; assert-expr\n(def data :safe)",
        ),
        (
            "provider.clj",
            "(ns demo.provider (:require [clojure.test :as t]))\n#_(resolve 't/assert-expr)\n(def data :safe)",
        ),
        (
            "provider.cljc",
            "(ns demo.provider (:require [clojure.test :as t]))\n#?(:clj (def data :safe) :cljs (resolve 't/assert-expr))",
        ),
        (
            "provider.clj",
            "(ns demo.provider (:require [unrelated :as-alias u]))\n(def data '#::u{assert-expr true})",
        ),
    ] {
        let report = session.check_project(&[APP, Source { path, source }], None);
        assert_standard_dispatch(&report);
    }
}

#[test]
fn deftest_checks_assertions_in_sequential_lexical_bindings() {
    let source = r#"
(ns demo.bindings (:require [clojure.test :as t] [clojure.string :as str]))
(t/deftest bound-assertions
  (let [text "  ok  "
        trimmed (str/trim text)
        {:keys [index]} {:index 7}]
    (t/testing "bindings"
      (let [index (inc index)]
        (t/is (= "ok" trimmed))
        (t/is (= "" (str/trim index)))))))
"#;
    let report = Session::default().check("bindings_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "index"
    );
}

#[test]
fn an_initializer_can_stop_a_test_body_but_is_catches_its_operand_failure() {
    let source = r#"
(ns demo.bindings (:require [clojure.test :as t] [clojure.string :as str]))
(t/deftest stopped
  (t/testing "outside the assertion"
    (let [ignored (throw (ex-info "stop" {}))]
      (t/is (= "" (str/trim :unreachable)))))
  (t/is (= "" (str/trim :also-unreachable))))
(t/deftest continues
  (t/is (= "" (throw (ex-info "caught by is" {}))))
  (let [value 7]
    (t/is (= "" (str/trim value)))))
"#;
    let report = Session::default().check("bindings_test.clj", source);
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

#[test]
fn scoped_test_functions_use_peer_definitions_and_captured_bindings() {
    let source = r#"
(ns demo.local-tests (:require [clojure.test :as t] [clojure.string :as str]))
(t/deftest local-functions
  (let [prefix "prefix:"]
    (letfn [(forward [input] (render input))
            (render [value] (str (str/trim prefix) (str/trim value)))]
      (let [prefix :shadowed]
        (t/is (= "prefix:good" (forward " good ")))
        (t/is (= "prefix:bad" (forward 42)))))))
"#;
    let report = Session::default().check("local_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        finding.contract.as_ref().unwrap().name,
        "clojure.string/trim"
    );
}

#[test]
fn test_doseq_checks_reached_assertions_with_lexical_bindings() {
    let source = r#"(ns demo.iteration (:require [clojure.test :as t]))
        (t/deftest lexical
          (doseq [{:keys [value]} [{:value "bad"}]
                  :let [checked (str value)] :when (string? checked)]
            (t/testing "eligible entries" (t/is (= 1 (inc checked))))))
        (t/deftest no-iterations
          (doseq [x []] (t/is (= 1 (inc "unreached"))))
          (doseq [x [false] :while x] (t/is (= 1 (inc "unreached"))))
          (t/is (= 1 1)))
        (t/deftest stopped
          (doseq [x (throw (ex-info "initializer" {}))] (t/is (= 1 (inc "unreached"))))
          (t/is (= 1 (inc "unreached"))))"#;
    let report = Session::default().check("iteration_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    let range = finding.span.start.offset..finding.span.end.offset;
    assert_eq!(&source[range], "checked");
}

#[test]
fn a_changed_traversal_var_invalidates_cached_doseq_assertions() {
    const TEST: Source = Source {
        path: "iteration_test.clj",
        source: r#"(ns demo.iteration (:require [clojure.test :as t]))
            (t/deftest lexical (doseq [value ["bad"]] (t/is (= 1 (inc value)))))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/seq (constantly (fn [_] nil)))",
    };
    let mut session = Session::default();
    let stock = session.check_project(&[TEST], None);
    assert_eq!(stock.files[0].diagnostics[0].code, "PNX2322");
    let changed = session.check_project(&[TEST, writer], None);
    let [finding] = changed.files[0].diagnostics.as_slice() else {
        panic!("{changed:#?}");
    };
    assert_eq!(finding.code, "PNX9001");
    let restored = session.check_project(&[TEST], None);
    let [finding] = restored.files[0].diagnostics.as_slice() else {
        panic!("{restored:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.id, stock.files[0].diagnostics[0].id);
}

#[test]
fn message_assertions_check_patterns_only_when_the_expected_class_can_be_caught() {
    let source = r#"(ns demo.messages (:require [clojure.test :as t]))
        (t/deftest valid
          (t/is (thrown-with-msg? clojure.lang.ExceptionInfo #"failure"
                  (let [failure (ex-info "failure" {})] (throw failure)))))
        (t/deftest wrong-pattern
          (t/is (thrown-with-msg? clojure.lang.ExceptionInfo "plain"
                  (throw (ex-info "failure" {})))))
        (t/deftest pattern-not-reached
          (t/is (thrown-with-msg? clojure.lang.ExceptionInfo (inc "unreached") (throw nil)))
          (t/is (thrown-with-msg? clojure.lang.ExceptionInfo (inc "unreached") :normal)))"#;
    let report = Session::default().check("messages_test.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    let range = finding.span.start.offset..finding.span.end.offset;
    assert_eq!(&source[range], r#""plain""#);
}

#[test]
fn message_assertions_distinguish_a_nil_message_from_an_unproven_message() {
    let source = r#"(ns demo.messages (:require [clojure.test :as t]))
        (t/deftest no-message
          (t/is (thrown-with-msg? clojure.lang.ExceptionInfo #"failure"
                  (throw (ex-info nil {})))))
        (t/deftest may-have-message
          (t/is (thrown-with-msg? IndexOutOfBoundsException #"failure" (aget (int-array 0) 0))))"#;
    let report = Session::default().check("messages_test.clj", source);
    let [missing, unchecked] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(missing.code, "PNX2322");
    assert_eq!(missing.actual.as_deref(), Some("Nil"));
    assert_eq!(unchecked.code, "PNX9001");
    assert!(unchecked.message.contains("non-nil message"));
}

#[test]
fn nested_test_bindings_fit_on_a_checker_thread() {
    let nested = 120;
    for binding in ["(let [] ", "(letfn [] ", "(doseq [] "] {
        let source = format!(
            "(ns demo.deep (:require [clojure.test :as t]))\n(t/deftest deep {}(t/is true){})",
            binding.repeat(nested),
            ")".repeat(nested)
        );
        let report = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || Session::default().check("deep_test.clj", &source))
            .unwrap()
            .join()
            .unwrap();
        assert!(report.ok && report.complete, "{binding}: {report:#?}");
    }
}

fn app_report(report: &ProjectReport) -> &Report {
    report
        .files
        .iter()
        .find(|file| file.path == APP.path)
        .unwrap()
}

fn assert_standard_dispatch(project: &ProjectReport) {
    let report = app_report(project);
    assert!(report.complete && !report.ok, "{project:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{project:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &APP.source[finding.span.start.offset..finding.span.end.offset],
        "42"
    );
}

fn assert_opaque_dispatch(project: &ProjectReport) {
    let report = app_report(project);
    assert!(!report.complete, "{project:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{project:#?}");
    };
    assert_eq!(finding.code, "PNX9001");
    assert!(finding.message.contains("t/deftest"), "{finding:#?}");
}
