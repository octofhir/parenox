use std::path::Path;
use std::process::Command;

use parenox_analysis::{Session, Source};

const FIXTURE: &str = include_str!("fixtures/regex_matcher.clj");

#[test]
fn stateful_re_find_rejects_proved_bad_arguments_and_keeps_its_coverage_gap() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("regex_matcher.clj", FIXTURE);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            assert_eq!(finding.code, "PNX2322", "{report:#?}");
            assert_eq!(
                finding.contract.as_ref().map(|origin| origin.name.as_str()),
                Some("clojure.core/re-find")
            );
            &FIXTURE[finding.span.start.offset..finding.span.end.offset]
        })
        .collect();
    assert_eq!(errors, ["token-pattern", "nil"]);
    assert_eq!(report.stats.checked_functions, 6);
    let gaps: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| {
            finding.code == "PNX9001"
                && finding.message == "The stateful Matcher overload of re-find is unchecked"
        })
        .map(|finding| finding.span.start.line())
        .collect();
    assert_eq!(gaps, [22, 26, 26, 26], "{report:#?}");
    assert!(!report.complete);
}

#[test]
fn unproved_re_find_macro_does_not_evaluate_its_written_operand() {
    let core = Source {
        path: "clojure/core.clj",
        source: r#"(ns clojure.core)
(defmacro install-shadow [macro-name]
  `(defmacro ~macro-name [_arg#] true))
(install-shadow re-find)"#,
    };
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns consumer)
(defn wants-string {:t/sig '[string? :-> string?]} [s] s)
(defn read-result {:t/sig '[:-> t/any]} []
  (do (clojure.core/re-find (throw nil))
      (wants-string 7)))"#,
    };
    let report = Session::default().check_project(&[core, consumer], None);
    let file = report
        .files
        .iter()
        .find(|file| file.path == consumer.path)
        .unwrap();
    let findings: Vec<_> = file
        .diagnostics
        .iter()
        .map(|finding| {
            (
                finding.code.as_str(),
                &consumer.source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX9001", "(clojure.core/re-find (throw nil))"),
            ("PNX2322", "7")
        ],
        "{report:#?}"
    );
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn re_find_matcher_argument_and_state_match_the_pinned_clojure_jvm() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = package.parent().unwrap().parent().unwrap();
    let fixture = package.join("tests/fixtures/regex_matcher.clj");
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= "new new " (regex-matcher/replace-incomplete-token "old old " "old" "new")))
      (assert (= ["old" "old" nil] (regex-matcher/good-matcher)))
      (assert (= "x" (regex-matcher/unknown-matcher (re-matcher #"x" "x"))))
      (assert (= :local (regex-matcher/shadowed-re-find)))
      (assert (try (regex-matcher/pattern-instead-of-matcher)
                   false
                   (catch ClassCastException _ true)))
      (assert (try (regex-matcher/nil-matcher)
                   false
                   (catch NullPointerException _ true))))"#;
    let output = Command::new("clojure")
        .current_dir(workspace)
        .args(["-M", "-i"])
        .arg(fixture)
        .args(["-e", oracle])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
