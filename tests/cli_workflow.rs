use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;
struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("parenox {name} {}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn checks_formats_and_lints_a_project_then_runs_a_local_namespace() {
    let root = Fixture::new("CI workflow");
    fs::create_dir_all(root.0.join("src/ci")).unwrap();
    fs::create_dir_all(root.0.join("commands/ci")).unwrap();
    fs::write(
        root.0.join("deps.edn"),
        r#"{:paths ["src"] :aliases {:report {:extra-paths ["commands"]}}}"#,
    )
    .unwrap();
    fs::write(
        root.0.join("src/ci/inputs.cljc"),
        "(ns ci.inputs)\n(def base #?(:clj 41 :cljs 0))\n",
    )
    .unwrap();
    let path = root.0.join("src/build.clj");
    let broken = concat!(
        "(ns build (:require [ci.inputs :as input]))\n",
        "(defn answer {:t/sig '[:-> int?]} []\n",
        "    (inc   \"bad\"))\n(do)\n",
    );
    fs::write(&path, broken).unwrap();
    let opened = root.cli(&["check", "--json"]);
    assert_eq!(opened.status.code(), Some(1), "{opened:?}");
    let report: Value = serde_json::from_slice(&opened.stdout).unwrap();
    assert_eq!(report["files"][0]["diagnostics"][0]["code"], "PNX2322");

    let fixed = broken.replace("\"bad\"", "input/base");
    fs::write(&path, &fixed).unwrap();
    let checked = root.cli(&["check", "--json"]);
    assert!(checked.status.success(), "{checked:?}");
    let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(checked["complete"], true);
    assert_eq!(checked["files"][0]["diagnostics"], serde_json::json!([]));

    assert_eq!(root.cli(&["fmt", "--check"]).status.code(), Some(1));
    let formatted = root.cli(&["fmt", "--write"]);
    assert!(formatted.status.success(), "{formatted:?}");
    assert!(root.cli(&["fmt", "--check"]).status.success());
    assert_ne!(fs::read_to_string(&path).unwrap(), fixed);
    assert!(root.cli(&["check"]).status.success());

    let lint = root.cli(&["lint", "--fail-level", "error", "--format", "json"]);
    assert!(lint.status.success(), "{lint:?}");
    let lint: Value = serde_json::from_slice(&lint.stdout).unwrap();
    assert_eq!(lint["findings"][0]["code"], "empty-do");
    assert_eq!(lint["findings"][0]["level"], "warning");

    // Load the same portable source the checker found through deps.edn.
    fs::write(
        root.0.join("commands/ci/report.clj"),
        concat!(
            "(ns ci.report (:require [ci.inputs :as input]))\n",
            "(defn -main [] (prn ((fn [] (inc input/base)))))\n",
        ),
    )
    .unwrap();
    let run = root.cli(&[
        "run",
        "--backend",
        "parenox",
        "--alias",
        "report",
        "--main",
        "ci.report",
    ]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"42\n");
    assert!(run.stderr.is_empty(), "{run:?}");
}
