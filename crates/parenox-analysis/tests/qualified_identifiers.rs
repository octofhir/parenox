use parenox_analysis::{Session, Source};

#[test]
fn a_true_stock_predicate_proves_the_namespace_of_either_identifier_kind() {
    let source = r#"(ns caller)
(defn label {:t/sig '[any? :-> string?]} [value]
  (if (qualified-ident? value) (str (name value) (namespace value)) ""))
(defn namespace-only {:t/sig '[any? :-> string?]} [value]
  (if (qualified-ident? value) (namespace value) ""))
(defn qualified-but-possibly-null-name {:t/sig '[any? :-> string?]} [value]
  (if (qualified-ident? value) (name value) ""))
(defn other-binding {:t/sig '[any? :-> any?]} [value]
  (when (qualified-ident? value)
    (let [value 'plain] (subs (namespace value) 0))))
(defn shadowed-predicate {:t/sig '[:-> any?]} []
  (let [qualified-ident? (constantly true)
        value 'plain]
    (when (qualified-ident? value) (subs (namespace value) 0))))
(defn same {:t/sig '(t/all [a] [a :-> a])} [value]
  (if (qualified-ident? value) value value))"#;
    let report = Session::default().check("caller.cljc", source);
    let findings: Vec<_> = report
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
        findings,
        [
            ("PNX2322", "(if (qualified-ident? value) (name value) \"\")"),
            ("PNX2322", "(namespace value)"),
            ("PNX2322", "(namespace value)")
        ],
        "{report:#?}"
    );
    assert_eq!(
        report.diagnostics[0].actual.as_deref(),
        Some("Nil | String")
    );
    assert_eq!(report.stats.checked_functions, 6);
}

#[test]
fn identifier_literals_keep_their_exact_predicate_result() {
    for (argument, expected) in [
        (":app/button", true),
        ("'app/button", true),
        (":button", false),
        ("'button", false),
        ("'/", false),
        ("\"app/button\"", false),
        ("nil", false),
    ] {
        let source = format!(
            "(ns caller) (defn test-predicate {{:t/sig '[:-> #{{{expected}}}]}} [] (qualified-ident? {argument}))"
        );
        let report = Session::default().check("caller.clj", &source);
        assert!(report.complete && report.ok, "{argument}: {report:#?}");
    }
}

#[test]
fn a_project_root_write_disables_the_stock_identifier_proof() {
    let caller = Source {
        path: "caller.clj",
        source: r#"(ns caller)
(defn label {:t/sig '[any? :-> any?]} [value]
  (when (qualified-ident? value) (namespace value)))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/qualified-ident? (constantly (constantly true)))",
    };
    let mut session = Session::default();
    assert!(session.check_project(&[caller], None).complete);
    let changed = session.check_project(&[caller, writer], None);
    assert!(
        changed.files[0].diagnostics.iter().any(
            |finding| finding.code == "PNX9001" && finding.message.contains("qualified-ident?")
        ),
        "{changed:#?}"
    );
    assert_eq!(changed.files[0].stats.reused_functions, 0);
}
