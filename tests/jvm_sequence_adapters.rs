use std::process::Command;

use parenox::{Session, Source};

const PATH: &str = "tests/fixtures/jvm-sequence-adapters.clj";
const SOURCE: &str = include_str!("fixtures/jvm-sequence-adapters.clj");

#[test]
fn modeled_root_writes_invalidate_cached_sequence_adapter_checks() {
    let consumer = Source {
        path: "consumer.clj",
        source: r#"
          (ns consumer)
          (defn convert {:t/sig '[:-> t/any]} []
            (iterator-seq nil))
        "#,
    };
    let provider = Source {
        path: "provider.clj",
        source: "(ns provider)",
    };
    let mut session = Session::default();
    let initial = session.check_project(&[provider, consumer], None);
    let has_mismatch = |report: &parenox::ProjectReport| {
        report.files.iter().any(|file| {
            file.path == consumer.path
                && file
                    .diagnostics
                    .iter()
                    .any(|finding| finding.code == "PNX2322")
        })
    };
    assert!(has_mismatch(&initial), "{initial:#?}");

    let changed = Source {
        source: "(ns provider) (alter-var-root #'clojure.core/iterator-seq (constantly identity))",
        ..provider
    };
    let edited = session.check_project(&[changed, consumer], None);
    assert!(!has_mismatch(&edited), "{edited:#?}");
    let restored = session.check_project(&[provider, consumer], None);
    assert!(has_mismatch(&restored), "{restored:#?}");
}

#[test]
#[ignore = "requires local JDK class metadata"]
fn jvm_adapters_check_the_input_without_requiring_a_nonempty_sequence() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check(PATH, SOURCE);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            (
                finding.code.as_str(),
                &SOURCE[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [
            ("PNX2322", "input"),
            ("PNX2322", "\"not an enumeration\""),
            ("PNX2322", "nil"),
            ("PNX2322", "(.entries jar)"),
        ],
        "{report:#?}"
    );
    assert!(report.diagnostics.iter().any(|finding| {
        finding.code == "PNX9001"
            && finding
                .contract
                .as_ref()
                .is_some_and(|origin| origin.name == "clojure.core/enumeration-seq")
    }));
    let entries = report
        .diagnostics
        .iter()
        .find(|finding| {
            finding.code == "PNX2322"
                && &SOURCE[finding.span.start.offset..finding.span.end.offset] == "(.entries jar)"
        })
        .unwrap();
    assert!(entries.span.start.offset > SOURCE.find("(defn from-overridable-jar").unwrap());
    assert_eq!(report.stats.checked_functions, 9);
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn jvm_adapter_oracle_preserves_nil_elements_and_delays_the_first_element() {
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (nil? (iterator-seq (java.util.Collections/emptyIterator))))
      (assert (nil? (enumeration-seq (java.util.Collections/emptyEnumeration))))
      (assert (= ["item"] (vec (jvm-sequence-adapters/from-enumeration))))
      (let [path (java.io.File. (.toURI (.getLocation (.getCodeSource
                                          (.getProtectionDomain clojure.lang.RT)))))]
        (assert (seq (jvm-sequence-adapters/from-jar (.getPath path))))
        (with-open [override (proxy [java.util.jar.JarFile] [path] (entries [] nil))]
          (assert (= :null-enumeration
                     (try (jvm-sequence-adapters/from-overridable-jar override)
                          (catch NullPointerException _ :null-enumeration))))))
      (let [events (atom [])
            input (reify java.util.Enumeration
                    (hasMoreElements [_] (swap! events conj :has) true)
                    (nextElement [_] (swap! events conj :next) nil))
            result (enumeration-seq input)]
        (assert (some? result))
        (assert (= [:has] @events))
        (assert (nil? (first result)))
        (assert (= [:has :next] @events)))
      (assert (= :nil-input (try (jvm-sequence-adapters/nil-enumeration)
                                (catch NullPointerException _ :nil-input))))
      (assert (= :wrong-class (try (jvm-sequence-adapters/wrong-enumeration)
                                  (catch ClassCastException _ :wrong-class)))))"#;
    let output = Command::new("clojure")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-M", "-i", PATH, "-e", oracle])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
