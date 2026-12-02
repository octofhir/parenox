use std::process::Command;

use parenox::Session;

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM and local JDK class metadata"]
fn message_digest_factory_returns_non_nil_or_throws() {
    const PATH: &str = "tests/fixtures/jvm-message-digest.clj";
    let source = include_str!("fixtures/jvm-message-digest.clj");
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
        [(
            "PNX2322",
            "(Security/getProvider \"parenox-not-a-java-provider\")"
        )],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 5);

    let smoke = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= "900150983cd24fb0d6963f7d28e17f72"
                 (jvm-message-digest/md5 (byte-array [97 98 99]))))
      (let [provider (.getProvider (java.security.MessageDigest/getInstance "SHA-256"))]
        (assert (= 32 (jvm-message-digest/named-provider (.getName provider))))
        (assert (= 32 (jvm-message-digest/provider-instance provider))))
      (assert (= 32 (jvm-message-digest/tagged-method-value "SHA-256")))
      (assert (= :threw (try (jvm-message-digest/tagged-method-value "parenox-not-an-algorithm")
                             (catch java.security.NoSuchAlgorithmException _ :threw))))
      (assert (= :threw (try (jvm-message-digest/null-provider)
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
