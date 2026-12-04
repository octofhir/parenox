use parenox::{Report, Session, Source};

fn check(expression: &str, expected: &str) -> Report {
    let source = format!("(ns demo) (defn f {{:t/sig '[:-> {expected}]}} [] {expression})");
    Session::default().check("handlers.clj", &source)
}

#[test]
fn try_joins_recovery_and_success_but_ignores_cleanup_values() {
    let report = Session::default().check("handlers.clj", include_str!("../examples/handlers.clj"));
    assert!(report.ok && report.complete, "{report:#?}");
    let bad = include_str!("../examples/handlers_bad.clj");
    let report = Session::default().check("handlers_bad.clj", bad);
    assert!(!report.ok && report.complete, "{report:#?}");
    let [wrong_type, recur] = report.diagnostics.as_slice() else {
        panic!("{report:#?}")
    };
    assert_eq!(wrong_type.code, "PNX2322");
    assert_eq!(wrong_type.expected.as_deref(), Some("Number"));
    assert_eq!(
        &bad[wrong_type.span.start.offset..wrong_type.span.end.offset],
        "(:field (ex-data e))"
    );
    assert_eq!(wrong_type.actual.as_deref(), Some(":id"));
    assert_eq!(recur.code, "PNX1001");
    assert_eq!(recur.message, "Cannot recur across try");
}

#[test]
fn handlers_keep_clojure_scope_and_tail_rules() {
    for (expression, expected) in [
        ("(try)", "nil?"),
        ("(try 1)", "number?"),
        ("(try 1 (catch Throwable e (inc \"dead\")))", "number?"),
        ("(try (throw nil) (catch Throwable e))", "nil?"),
        (
            "(try (throw nil) (catch RuntimeException e 1) (catch NullPointerException e \"dead\"))",
            "number?",
        ),
        (
            "(try 1 (catch Throwable e (loop [i 0] (recur i))))",
            "number?",
        ),
        ("(try 1 (finally (loop [i 0] (recur i))))", "number?"),
        (
            "(loop [once? true] (if once? (do (try 1) (recur false)) 2))",
            "number?",
        ),
    ] {
        let report = check(expression, expected);
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }

    for (expression, code, message) in [
        (
            "(loop [x 0] (try (recur x)))",
            "PNX1001",
            "Cannot recur across try",
        ),
        (
            "(loop [x 0] (try 1 (catch Throwable e (recur x))))",
            "PNX1001",
            "recur is only allowed in tail position",
        ),
        (
            "(loop [x 0] (try 1 (finally (recur x))))",
            "PNX1001",
            "recur is only allowed in tail position",
        ),
        (
            "(try 1 (finally 2) (catch Throwable e 3))",
            "PNX1001",
            "finally must be the last clause",
        ),
        (
            "(try 1 (catch Throwable e 2) 3)",
            "PNX1001",
            "Only catch or finally",
        ),
        (
            "(try 1 (catch Throwable ns/e 2))",
            "PNX1001",
            "unqualified binding",
        ),
        (
            "(try 1 (catch String e 2))",
            "PNX1001",
            "must extend Throwable",
        ),
        (
            "(try 1 (catch vendor.CustomException e 2))",
            "PNX9001",
            "outside the supported JVM exception classes",
        ),
        (
            "(try 1 (catch Throwable e 1) (finally e))",
            "PNX2304",
            "Unresolved or private",
        ),
        (
            "(try 1 (catch Throwable e unresolved))",
            "PNX2304",
            "Unresolved or private",
        ),
    ] {
        let report = check(expression, "number?");
        assert_eq!(report.diagnostics.len(), 1, "{expression}: {report:#?}");
        assert_eq!(
            report.diagnostics[0].code, code,
            "{expression}: {report:#?}"
        );
        assert!(
            report.diagnostics[0].message.contains(message),
            "{expression}: {report:#?}"
        );
    }
}

#[test]
fn known_throws_select_handlers_and_preserve_structured_data() {
    for (expression, expected) in [
        (
            r#"(try (throw (ex-info "missing" {:code "MISSING"}))
                 (catch NullPointerException e (inc "unreachable"))
                 (catch RuntimeException e (:code (ex-data e))))"#,
            r#"#{"MISSING"}"#,
        ),
        (
            r#"(try (throw nil)
                 (catch ExceptionInfo e (:code (ex-data e)))
                 (catch NullPointerException e "fallback"))"#,
            r#"#{"fallback"}"#,
        ),
        (
            r#"(try 1 (catch ExceptionInfo e (:code (ex-data e))))"#,
            "number?",
        ),
        (
            r#"(try (try (throw (ex-info "missing" {:code "INNER"}))
                       (catch ExceptionInfo e (throw e)))
                 (catch ExceptionInfo e (:code (ex-data e))))"#,
            r#"#{"INNER"}"#,
        ),
        (
            r#"(try (inc (throw (ex-info "missing" {:code "DIRECT"})))
                 (catch ExceptionInfo e (:code (ex-data e))))"#,
            r#"#{"DIRECT"}"#,
        ),
        (
            r#"(try (loop [] (recur)) (finally (inc "unreachable")))"#,
            "number?",
        ),
    ] {
        let report = check(expression, expected);
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }
}

#[test]
fn exception_messages_preserve_nullness_across_bindings_and_catches() {
    let source = r#"(ns demo (:require [clojure.string :as s] [clojure.spec.alpha :as spec]))
(defn without-throwable {:t/sig '[:-> (spec/tuple nil? nil? nil?)]} []
  [(ex-message nil) (ex-message {:message "ordinary map"}) (ex-message :bad)])
(defn constructed {:t/sig '[:-> string?]} []
  (let [error (ex-info " message " {})]
    (s/trim (apply ex-message [error]))))
(defn both-non-nil {:t/sig '[boolean? :-> string?]} [flag]
  (try (if flag (throw (ex-info "first" {:first true}))
           (throw (ex-info "second" {:second true})))
       (catch RuntimeException error (s/trim (.getMessage error)))))
(defn rethrown {:t/sig '[:-> nil?]} []
  (try (try (throw (ex-info nil {}))
            (catch ExceptionInfo error (throw error)))
       (catch Throwable error (ex-message error))))
(defn either {:t/sig '[boolean? :-> (spec/nilable string?)]} [flag]
  (ex-message (if flag (ex-info "present" {}) (ex-info nil {}))))
(defn virtual-message-can-throw {:t/sig '[t/any :-> (spec/nilable string?)]} [error]
  (try (ex-message error) (catch ExceptionInfo _ (inc "virtual handler") "recovered")))
(defn nil-argument {:t/sig '[:-> string?]} []
  (s/trim (ex-message (ex-info nil {}))))"#;
    let report = Session::default().check("exception_messages.clj", source);
    assert!(report.complete, "{report:#?}");
    let [handler, finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(handler.code, "PNX2322");
    assert_eq!(
        &source[handler.span.start.offset..handler.span.end.offset],
        "\"virtual handler\""
    );
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("Nil"));
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "(ex-message (ex-info nil {}))"
    );
}

#[test]
fn a_root_write_invalidates_a_cached_exception_accessor() {
    for accessor in ["ex-message", "ex-cause"] {
        let source = format!(
            "(ns reader) (defn read-exception {{:t/sig '[:-> nil?]}} [] ({accessor} (ex-info nil {{}})))"
        );
        let writer_source = format!(
            "(ns writer) (alter-var-root #'clojure.core/{accessor} (constantly (constantly :changed)))"
        );
        let reader = Source {
            path: "reader.clj",
            source: &source,
        };
        let writer = Source {
            path: "writer.clj",
            source: &writer_source,
        };
        let mut session = Session::default();
        let stock = session.check_project(&[reader], None);
        assert!(stock.ok && stock.complete, "{stock:#?}");
        let changed = session.check_project(&[reader, writer], None);
        let [finding] = changed.files[0].diagnostics.as_slice() else {
            panic!("{changed:#?}");
        };
        assert_eq!(finding.code, "PNX9001");
        assert!(finding.message.contains("explicit root write"));
    }
}

#[test]
fn exception_causes_retain_their_types_through_local_bindings_and_catches() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as spec]))
(defn non-exception {:t/sig '[:-> nil?]} []
  (ex-cause {:cause :ordinary-map}))
(defn missing-cause {:t/sig '[:-> nil?]} []
  (ex-cause (ex-info "standalone" {})))
(defn wrapped {:t/sig '[:-> #{:original}]} []
  (let [cause (ex-info "original" {:code :original})
        wrapper (ex-info "wrapper" {} cause)]
    (:code (ex-data (apply ex-cause [wrapper])))))
(defn caught {:t/sig '[boolean? :-> (spec/nilable #{:original})]} [flag]
  (try
    (if flag
      (throw (ex-info "wrapper" {} (ex-info "original" {:code :original})))
      (throw (ex-info "standalone" {})))
    (catch RuntimeException error
      (when-some [cause (.getCause error)]
        (:code (ex-data cause))))))
(defn an-override-can-throw {:t/sig '[t/any :-> t/any]} [error]
  (try (ex-cause error)
       (catch ExceptionInfo _ (inc "virtual catch"))))"#;
    let report = Session::default().check("exception_causes.clj", source);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "\"virtual catch\""
    );
}

#[test]
fn an_ordinary_function_call_keeps_catch_results_possible() {
    let source = r#"
        (ns demo)
        (defn- fail {:t/sig '[:-> string?]} []
          (throw (ex-info "missing" {:code "MISSING"})))
        (defn handle {:t/sig '[:-> string?]} []
          (try (fail)
               (catch ExceptionInfo e (count (ex-data e)))))
    "#;
    let report = Session::default().check("handlers.clj", source);
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert_eq!(
        report.diagnostics[0].actual.as_deref(),
        Some("JVM fixed-precision integer in the JVM int range | String")
    );
}
