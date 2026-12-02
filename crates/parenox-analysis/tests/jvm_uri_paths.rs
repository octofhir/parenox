use std::path::Path;
use std::process::Command;

use parenox_analysis::{Session, Source};

const FIXTURE: &str = include_str!("fixtures/jvm_uri_paths.clj");

#[test]
#[ignore = "requires local JDK class metadata and the pinned Clojure CLI/JVM"]
fn uri_path_factory_returns_a_path_without_making_other_members_non_nil() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("jvm_uri_paths.clj", FIXTURE);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            (
                finding.code.as_str(),
                &FIXTURE[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [
            ("PNX2322", "(.getParent (Paths/get uri))"),
            ("PNX2322", "(.toString path)"),
        ],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 4);

    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = package.parent().unwrap().parent().unwrap();
    let fixture = package.join("tests/fixtures/jvm_uri_paths.clj");
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (let [root (first (java.io.File/listRoots))]
        (assert (= (.getPath root) (jvm-uri-paths/uri-obj->filepath (.toURI root))))
        (assert (= :threw (try (jvm-uri-paths/missing-parent (.toURI root))
                               (catch NullPointerException _ :threw)))))
      (assert (= :threw (try (jvm-uri-paths/missing-provider)
                             (catch java.nio.file.FileSystemNotFoundException _ :threw))))
      (let [override (reify java.nio.file.Path (toString [_] nil))]
        (assert (= :threw (try (jvm-uri-paths/path-text override)
                               (catch NullPointerException _ :threw))))))"#;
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

#[test]
fn a_namespace_alias_named_paths_keeps_its_own_get_contract() {
    let provider = Source {
        path: "provider.clj",
        source: "(ns provider) (defn get {:t/sig '[t/any :-> nil?]} [_] nil)",
    };
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns consumer (:require [provider :as Paths] [clojure.string :as string]))
(defn consume []
  (string/replace (Paths/get :key) "from" "to"))"#,
    };
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check_project(&[provider, consumer], None);
    let findings = &report.files[1].diagnostics;
    assert!(
        findings.iter().any(|finding| {
            finding.code == "PNX2322"
                && finding.expected.as_deref() == Some("String")
                && finding.actual.as_deref() == Some("Nil")
                && &consumer.source[finding.span.start.offset..finding.span.end.offset]
                    == "(Paths/get :key)"
        }),
        "{report:#?}"
    );
}
