use parenox_linter::{Code, Config, Finding, Language, Level, lint, lint_with_config};

fn checks(source: &str, language: Language, branches: &str) -> Vec<Finding> {
    let config = Config::from_edn(&format!(
        "{{:rules {{:unused-import :warning}} :cljc-branches {branches}}}"
    ))
    .unwrap();
    lint_with_config(source, language, &config)
}

fn import_spans<'a>(source: &'a str, findings: &[Finding]) -> Vec<(usize, usize, &'a str)> {
    findings
        .iter()
        .filter(|f| f.code == Code::UnusedImport)
        .map(|f| {
            assert_eq!(f.level, Level::Warning);
            let start = f.span.start;
            (
                start.line(),
                start.column(),
                &source[start.offset..f.span.end.offset],
            )
        })
        .collect()
}

#[test]
fn reports_the_written_names_for_flat_and_grouped_imports_in_source_order() {
    let source = r#"(ns demo
  "Date and Instant appear only in documentation"
  (:import java.util.Date [java.time Instant] (java.io File) [java.net URI]))
(def instant :Instant)
(java.time.Instant/now)
(def file "Filename in documentation")
(def date (new java.util.Date))
(def uri (URI. "https://example.test/"))
#_(def unused (File. "discarded"))"#;
    assert!(lint(source, Language::Clojure).is_empty());
    let findings = checks(source, Language::Clojure, ":clj");
    assert_eq!(
        import_spans(source, &findings),
        [
            (3, 12, "java.util.Date"),
            (3, 38, "Instant"),
            (3, 56, "File")
        ]
    );
    assert_eq!(findings.len(), 3);
}

#[test]
fn recognizes_classes_constructors_members_arrays_metadata_and_macro_data() {
    let source = r#"(clojure.core/ns demo
  (:import [java.time Instant LocalDate]
           [java.util Date Calendar UUID Timer]
           [java.io File BufferedReader InputStream FileReader]
           [java.awt Point]))
(def klass Instant)
(new LocalDate)
(Date.)
(Calendar/getInstance)
(def callable UUID/new)
(defn buffer [^Timer/1 xs ^File f ^"BufferedReader" r] xs)
(unknown-macro (quote InputStream))
(unknown-macro '^{:tag FileReader} x)
(def generated `(Point.))"#;
    assert_eq!(checks(source, Language::Clojure, ":clj"), []);
}

#[test]
fn checks_only_the_selected_jvm_branch_in_portable_files() {
    let source = r#"(ns demo
  (:import [java.util Date Calendar])
  #?(:clj (:import [java.time LocalDate LocalTime])
     :cljs (:import [goog.date DateTime])))
#?(:clj (Calendar/getInstance) :cljs (Date.))
#?(:clj (def day LocalDate) :cljs (DateTime.))
#?(:cljs (LocalTime.))"#;
    for mode in [":clj", ":both"] {
        let findings = checks(source, Language::Cljc, mode);
        assert_eq!(
            import_spans(source, &findings),
            [(2, 23, "Date"), (3, 41, "LocalTime")]
        );
        assert_eq!(findings.len(), 2);
    }
    assert_eq!(checks(source, Language::Cljc, ":cljs"), []);
    assert_eq!(
        checks(
            "(ns demo (:import goog.date.Date))",
            Language::ClojureScript,
            ":both"
        ),
        []
    );
}

#[test]
fn ignores_alias_declarations_but_keeps_possible_class_qualifiers() {
    let source = "(ns demo (:require [clojure.string :as Date]) (:import [java.util Date]))";
    let findings = checks(source, Language::Clojure, ":clj");
    assert_eq!(findings.len(), 1);
    assert_eq!(import_spans(source, &findings), [(1, 67, "Date")]);
    // Don't guess which namespace or Class a written prefix denotes.
    let call = format!("{source}\n(Date/upper-case \"a\")");
    assert_eq!(checks(&call, Language::Clojure, ":clj"), []);
}

#[test]
fn skips_absence_claims_in_a_partially_read_or_dynamic_namespace() {
    for source in [
        "'(ns demo (:import [java.util Date]))",
        "(my-ns-macro (ns demo (:import [java.util Date])))",
        "(ns demo (:import '[java.util Date] [java.time Instant]))",
        "(ns demo (:import [a Date] [b Date]))",
        "(ns demo (:import [java.util Date]) (:load \"more\"))",
        "(ns demo (:import [java.util Date])) (clojure.core/in-ns 'other)",
        "(ns demo (:import [java.util Date])) (eval '(Date.))",
        "(ns demo (:import [java.util Date])) (get (ns-imports *ns*) (symbol \"Date\"))",
        "(ns demo (:import [java.util Date])) (resolve (symbol \"Date\"))",
        "(ns demo (:import [java.util Date])) (apply clojure.core/resolve [(symbol \"Date\")])",
        "(ns demo (:import [java.util Date])) (.getMapping *ns* (symbol \"Date\"))",
    ] {
        assert_eq!(checks(source, Language::Clojure, ":clj"), [], "{source}");
    }
    let findings = checks(
        "(ns demo (:import [java.util Date])) (new Date",
        Language::Clojure,
        ":clj",
    );
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].code, Code::ReaderError);
}
