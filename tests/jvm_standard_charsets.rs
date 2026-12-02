use std::process::Command;

use parenox::Session;

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM and local JDK class metadata"]
fn standard_charset_constants_are_non_nil_but_an_ordinary_field_can_be_nil() {
    const PATH: &str = "tests/fixtures/jvm-standard-charsets.clj";
    let source = include_str!("fixtures/jvm-standard-charsets.clj");
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check(PATH, source);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            (
                finding.code.as_str(),
                &source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [
            (
                "PNX2322",
                "(.-sval (StreamTokenizer. (StringReader. \"\")))"
            ),
            ("PNX2322", "(.displayName charset)"),
        ],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 4);

    let smoke = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= "hé" (jvm-standard-charsets/decode-uri "h%C3%A9")))
      (assert (= ["US-ASCII" "ISO-8859-1" "UTF-16" "UTF-16BE" "UTF-16LE"]
                 (jvm-standard-charsets/charset-names)))
      (let [provider (proxy [java.nio.charset.Charset] ["test-charset" nil]
                       (displayName [] nil))]
        (assert (= "test-charset" (.name provider)))
        (assert (try (jvm-standard-charsets/display-name provider)
                     false
                     (catch NullPointerException _ true))))
      (assert (= :threw (try (jvm-standard-charsets/null-field)
                             (catch NullPointerException _ :threw)))))"#;
    let jvm = Command::new("clojure")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-M", "-i", PATH, "-e", smoke])
        .output()
        .unwrap();
    assert!(
        jvm.status.success(),
        "{}",
        String::from_utf8_lossy(&jvm.stderr)
    );
}
