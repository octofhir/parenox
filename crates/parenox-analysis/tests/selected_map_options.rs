use std::path::Path;
use std::process::Command;

use parenox_analysis::Session;

const FIXTURE: &str = include_str!("fixtures/selected_map_options.clj");

#[test]
fn eliminating_a_map_branch_removes_its_nil_even_when_the_selected_value_is_unknown() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("selected_map_options.clj", FIXTURE);
    assert_eq!(report.stats.checked_functions, 2);
    assert!(
        !report.complete,
        "The supplied value still has no known type"
    );
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .collect();
    assert_eq!(errors.len(), 1, "{report:#?}");
    let error = errors[0];
    assert_eq!(
        (error.span.start.line(), error.code.as_str()),
        (15, "PNX2322")
    );
    assert_eq!(
        &FIXTURE[error.span.start.offset..error.span.end.offset],
        "options"
    );
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn options_branch_selection_matches_pinned_clojure() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = package.parent().unwrap().parent().unwrap();
    let fixture = package.join("tests/fixtures/selected_map_options.clj");
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= "stop" (selected-map-options/validate-options true nil)))
      (assert (true? (selected-map-options/validate-options false {:from "value"})))
      (assert (false? (selected-map-options/validate-options false {})))
      (assert (= :threw (try (selected-map-options/missing-options true {:from "value"})
                             (catch NullPointerException _ :threw)))))"#;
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
