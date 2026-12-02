use std::path::Path;
use std::process::Command;

use parenox_analysis::{Session, Source};

const FIXTURE: &str = include_str!("fixtures/split_limit.clj");

#[test]
fn string_split_reports_definite_limit_overflow_without_rejecting_fractional_limits() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("split_limit.clj", FIXTURE);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error" && finding.code != "PNX9004")
        .map(|finding| {
            assert_eq!(finding.code, "PNX2801", "{report:#?}");
            assert_eq!(
                finding.contract.as_ref().map(|origin| origin.name.as_str()),
                Some("clojure.string/split")
            );
            &FIXTURE[finding.span.start.offset..finding.span.end.offset]
        })
        .collect();
    assert_eq!(
        errors,
        [
            "2147483648",
            "-2147483649N",
            "9223372036854775808N",
            "2147483648N"
        ],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 8);
    assert!(report.diagnostics.iter().any(|finding| {
        finding.code == "PNX9004"
            && finding
                .message
                .contains("Argument 3 of clojure.string/split")
    }));
}

#[test]
fn a_replaced_clojure_string_split_is_not_given_the_stock_int_limit() {
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns consumer (:require [clojure.string :as string]))
(defn use-split [] (string/split "a/b" #"/" 2147483648))"#,
    };
    let core = Source {
        path: "clojure/string.clj",
        source: "(ns clojure.string) (defn split [_text _pattern limit] [limit])",
    };
    let mut session = Session::default().with_unannotated_bodies(true);
    let stock = session.check_project(&[consumer], None);
    assert!(
        stock.files[0]
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX2801")
    );
    let replaced = session.check_project(&[consumer, core], None);
    assert!(
        replaced.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code != "PNX2801"),
        "{replaced:#?}"
    );
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn split_limit_matches_the_pinned_clojure_int_cast() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = package.parent().unwrap().parent().unwrap();
    let fixture = package.join("tests/fixtures/split_limit.clj");
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= [":" "a" "b/c"] (split-limit/ident-split ":" "a/b/c")))
      (assert (= ["first" "second" ""] (split-limit/split-lines "first\r\nsecond\n")))
      (assert (= [["a" "b" "c"] ["a" "b" "c"] ["a" "b/c"] ["a" "b" "c"] ["a" "b/c"]]
                 (split-limit/allowed-numeric-limits)))
      (assert (= :overflow (try (split-limit/overflowing-limit)
                                (catch ArithmeticException _ :overflow))))
      (assert (= :overflow (try (split-limit/overflowing-bigint)
                                (catch ArithmeticException _ :overflow))))
      (assert (= :out-of-long (try (split-limit/beyond-long)
                                  (catch IllegalArgumentException _ :out-of-long))))
      (assert (= :overflow (split-limit/caught-overflow))))"#;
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
