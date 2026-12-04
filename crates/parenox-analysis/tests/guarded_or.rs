use std::path::Path;
use std::process::Command;

use parenox_analysis::{Report, Session, Source};

const FIXTURE: &str = include_str!("fixtures/guarded_or.clj");

fn mismatches(report: &Report) -> Vec<usize> {
    report
        .diagnostics
        .iter()
        .filter(|finding| finding.code == "PNX2322")
        .map(|finding| finding.span.start.line())
        .collect()
}

#[test]
fn the_selected_local_requires_both_branches_to_be_proven() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("guarded_or.clj", FIXTURE);
    assert_eq!(report.stats.checked_functions, 3);
    assert_eq!(mismatches(&report), [27], "{report:#?}");
    assert!(
        report.diagnostics.iter().any(|finding| {
            finding.span.start.line() == 10
                && finding.code == "PNX9001"
                && finding.message.contains("converted to a symbol")
        }),
        "Proving a value truthy does not prove it can be converted to a symbol: {report:#?}"
    );
}

#[test]
fn the_proof_does_not_follow_rebound_locals_or_shadowed_core_operators() {
    let source = r#"(ns shadowed-or (:require [clojure.spec.alpha :as s]))
(defn gate {:t/sig '[(s/nilable boolean?) (s/nilable string?) symbol? :-> t/any]}
  [enabled primary fallback]
  (let [choice (when-not enabled (or primary fallback))]
    (let [enabled false]
      (cond enabled nil
            primary (symbol choice)))))
(defn first {:t/sig '[(s/nilable boolean?) (s/nilable string?) (s/nilable symbol?) :-> t/any]}
  [enabled primary fallback]
  (let [choice (when-not enabled (or primary fallback))]
    (let [primary "not the same local"]
      (cond enabled nil
            primary (symbol choice)))))
(defn core {:t/sig '[(s/nilable boolean?) (s/nilable string?) (s/nilable symbol?) :-> t/any]}
  [enabled primary fallback]
  (let [or (fn [_left right] right)
        choice (when-not enabled (or primary fallback))]
    (cond enabled nil
          primary (symbol choice))))
(defn replaced {:t/sig '[(s/nilable boolean?) (s/nilable string?) (s/nilable symbol?) :-> t/any]}
  [enabled primary fallback]
  (let [choice (when-not enabled (or primary fallback))
        choice fallback]
    (cond enabled nil
          primary (symbol choice))))
(defn some-is-not-truthy
  {:t/sig '[(s/nilable boolean?) (s/nilable boolean?) (s/nilable string?) :-> t/any]}
  [enabled primary fallback]
  (let [choice (when-not enabled (or primary fallback))]
    (cond enabled nil
          (some? primary) (symbol choice))))"#;
    let report = Session::default().check("shadowed_or.clj", source);
    assert_eq!(mismatches(&report), [7, 13, 19, 25, 31], "{report:#?}");
}

#[test]
fn a_modeled_write_to_the_core_operator_invalidates_the_cached_check() {
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns consumer (:require [clojure.spec.alpha :as s]
                                           [clojure.string :as string]))
(defn selected {:t/sig '[(s/nilable boolean?) (s/nilable string?) symbol? :-> boolean?]}
  [enabled primary fallback]
  (let [choice (when enabled (or primary fallback))]
    (if (and enabled primary) (string/starts-with? choice "pre") false)))"#,
    };
    let mut session = Session::default();
    assert!(session.check_project(&[consumer], None).complete);
    assert_eq!(
        session
            .check_project(&[consumer], None)
            .stats
            .reused_functions,
        1
    );

    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/or (constantly nil))",
    };
    let changed = session.check_project(&[consumer, writer], None);
    let consumer = &changed.files[0];
    assert_eq!(consumer.stats.checked_functions, 1, "{changed:#?}");
    assert!(
        consumer.diagnostics.iter().any(|finding| {
            finding.code == "PNX9001" && finding.message.contains("clojure.core/or")
        }),
        "{changed:#?}"
    );
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn guarded_local_or_matches_pinned_clojure() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = package.parent().unwrap().parent().unwrap();
    let fixture = package.join("tests/fixtures/guarded_or.clj");
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= 'clj (guarded-or/chosen-lib nil "clj" "clojure.core" false)))
      (assert (= 'clj (guarded-or/chosen-lib false "clj" "clojure.core" true)))
      (assert (= :refer (guarded-or/chosen-lib :name "clj" "clojure.core" false)))
      (assert (guarded-or/prefix? true "prefix" 'fallback))
      (assert (false? (guarded-or/prefix? false "prefix" 'fallback)))
      (assert (= :threw (try (guarded-or/missing-gate true "alias" 'fallback)
                             (catch IllegalArgumentException _ :threw)))))"#;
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
