use parenox_analysis::{Session, Source};

#[test]
fn a_keyword_identity_arm_proves_the_local_subject() {
    let source = r#"(ns caller)
(defn option-label {:t/sig '[any? :-> #{"filenames"}]} [option]
  (case option
    :ns-exclude-regex "filenames"
    :filenames (name option)
    "filenames"))
(defn namespaced-label {:t/sig '[any? :-> #{"tool"}]} [option]
  (case option
    (:tool/open :tool/save) (namespace option)
    "tool"))
(defn same {:t/sig '(t/all [a] [a :-> a])} [value]
  (case value :known value value))"#;
    let report = Session::default().check("caller.cljc", source);
    assert!(report.complete && report.ok, "{report:#?}");
    assert_eq!(report.stats.checked_functions, 3);
}

#[test]
fn a_keyword_in_an_equivalence_bucket_or_unselected_arm_proves_nothing() {
    let source = r#"(ns caller)
(defn collision {:t/sig '[any? :-> any?]} [option]
  (case option :tool/Aa (name option) :tool/BB :second nil))
(defn mixed {:t/sig '[any? :-> any?]} [option]
  (case option :filenames (name option) "help" :second nil))
(defn fallback {:t/sig '[any? :-> any?]} [option]
  (case option :filenames :selected (name option)))"#;
    let report = Session::default().check("caller.clj", source);
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            (
                finding.code.as_str(),
                finding.span.start.line(),
                &source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX9001", 3, "option"),
            ("PNX9001", 5, "option"),
            ("PNX9001", 7, "option"),
        ],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 3);
}

#[test]
fn a_known_core_helper_write_invalidates_the_cached_case_proof() {
    let caller = Source {
        path: "caller.clj",
        source: r#"(ns caller)
(defn label {:t/sig '[any? :-> any?]} [option]
  (case option :filenames (name option) ""))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/prep-hashes identity)",
    };
    let mut session = Session::default();
    assert!(session.check_project(&[caller], None).complete);
    assert_eq!(
        session.check_project(&[caller], None).files[0]
            .stats
            .reused_functions,
        1
    );
    let changed = session.check_project(&[caller, writer], None);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX9001"
                && finding.message.contains("clojure.core/name")),
        "{changed:#?}"
    );
    assert_eq!(changed.files[0].stats.reused_functions, 0);
    assert!(session.check_project(&[caller], None).complete);
}
