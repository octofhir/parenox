use std::path::Path;
use std::process::Command;

use parenox_analysis::Session;

const FIXTURE: &str = include_str!("fixtures/jvm_time_projections.clj");

#[test]
#[ignore = "requires local JDK class metadata and the pinned Clojure CLI/JVM"]
fn final_time_projections_return_objects_and_preserve_nullable_dispatch() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("jvm_time_projections.clj", FIXTURE);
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
        [("PNX2322", "(.toInstant time)"), ("PNX2322", "time")],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 6);

    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = package.parent().unwrap().parent().unwrap();
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (let [time (java.time.LocalDateTime/of 1970 1 1 0 0 2)
            offset java.time.ZoneOffset/UTC]
        (assert (= 0 (jvm-time-projections/epoch-day time)))
        (assert (= 2 (jvm-time-projections/second-of-day time)))
        (assert (= 2000 (jvm-time-projections/offset-millis (.atOffset time offset))))
        (assert (= 2000 (jvm-time-projections/zoned-millis (.atZone time offset)))))
      (let [override (reify java.time.chrono.ChronoZonedDateTime (toInstant [_] nil))]
        (assert (= :threw (try (jvm-time-projections/interface-millis override)
                               (catch NullPointerException _ :threw)))))
      (assert (= :threw (try (jvm-time-projections/nullable-date nil)
                             (catch NullPointerException _ :threw))))
      (assert (= :overflow (try (jvm-time-projections/offset-millis java.time.OffsetDateTime/MAX)
                                (catch ArithmeticException _ :overflow)))))"#;
    let output = Command::new("clojure")
        .current_dir(workspace)
        .args(["-M", "-i"])
        .arg(package.join("tests/fixtures/jvm_time_projections.clj"))
        .args(["-e", oracle])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
