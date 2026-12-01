use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("parenox-lint-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_parenox"));
        command.current_dir(&self.0).arg("lint").args(args);
        command
    }

    fn lint(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn lint_stdin(&self, args: &[&str], source: &[u8]) -> Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(source).unwrap();
        child.wait_with_output().unwrap()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reports_warnings_in_plain_text_and_uses_a_nonzero_status() {
    let project = TestDir::new("plain");
    fs::write(project.0.join("app.clj"), "\n(do)\n").unwrap();
    let output = project.lint(&["app.clj"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "app.clj:2:2: warning[empty-do]: Empty do always returns nil\n",
    );
}

#[test]
fn lints_a_directory_with_json_positions_without_reading_project_config() {
    let project = TestDir::new("json");
    fs::write(project.0.join("parenox.edn"), "not valid config").unwrap();
    fs::create_dir(project.0.join(".clj-kondo")).unwrap();
    fs::write(project.0.join(".clj-kondo/config.edn"), "not valid config").unwrap();
    fs::create_dir(project.0.join("src")).unwrap();
    fs::write(
        project.0.join("src/a.cljc"),
        "#?(:cljs (do) :clj (if b 1 1))",
    )
    .unwrap();
    fs::write(project.0.join("src/b.cljs"), "(unclosed").unwrap();
    fs::write(project.0.join("src/notes.edn"), "(do)").unwrap();

    let output = project.lint(&[".", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["version"], 1);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert!(findings[0]["path"].as_str().unwrap().ends_with("a.cljc"));
    assert_eq!(findings[0]["code"], "identical-if-literals");
    assert_eq!(findings[0]["span"]["start"]["column"], 21);
    assert_eq!(findings[1]["code"], "reader-error");
    assert_eq!(findings[1]["level"], "error");
}

#[test]
fn distinguishing_clean_input_from_missing_paths_does_not_require_execution() {
    let project = TestDir::new("clean");
    fs::write(project.0.join("app.clj"), "(do (missing-call))").unwrap();
    assert!(project.lint(&["app.clj"]).status.success());
    assert_eq!(project.lint(&["absent.clj"]).status.code(), Some(2));
}

#[test]
fn applies_only_the_explicit_edn_config() {
    let project = TestDir::new("config");
    fs::write(project.0.join("app.clj"), "(do)\n(if nil 0 1)\n").unwrap();
    fs::write(
        project.0.join(".parenox-lint.edn"),
        "{:rules {:empty-do :off :constant-if-test :error}}",
    )
    .unwrap();

    let default = project.lint(&["app.clj"]);
    let text = String::from_utf8_lossy(&default.stdout);
    assert!(text.contains("warning[empty-do]"), "{text}");
    assert!(!text.contains("constant-if-test"), "{text}");

    let output = project.lint(&[
        "app.clj",
        "--config",
        ".parenox-lint.edn",
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["code"], "constant-if-test");
    assert_eq!(findings[0]["level"], "error");
    assert_eq!(findings[0]["span"]["start"]["line"], 2);
    assert_eq!(findings[0]["span"]["start"]["column"], 5);
}

#[test]
fn reports_invalid_config_at_its_source_position_before_linting() {
    let project = TestDir::new("invalid-config");
    fs::write(project.0.join("app.clj"), "(do)").unwrap();
    fs::write(
        project.0.join("lint.edn"),
        "{:rules\n {:reader-error :off}}",
    )
    .unwrap();
    let output = project.lint(&["app.clj", "--config", "lint.edn", "--format", "json"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("lint.edn:2:3: Unknown lint rule :reader-error"),
        "{err}"
    );
}

#[test]
fn reports_unused_binding_at_its_declaration_in_source_order() {
    let project = TestDir::new("unused-binding");
    fs::write(
        project.0.join("app.clj"),
        "(let* [dead 1 used 2]\n  (do)\n  used)",
    )
    .unwrap();
    fs::write(
        project.0.join("lint.edn"),
        "{:rules {:unused-binding :error}}",
    )
    .unwrap();
    let output = project.lint(&["--config", "lint.edn", "app.clj", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0]["code"], "unused-binding");
    assert_eq!(findings[0]["level"], "error");
    assert_eq!(findings[0]["span"]["start"]["line"], 1);
    assert_eq!(findings[0]["span"]["start"]["column"], 8);
    assert_eq!(findings[0]["span"]["end"]["column"], 12);
    assert_eq!(findings[1]["code"], "empty-do");
}

#[test]
fn applies_configured_level_to_unreachable_do_tail() {
    let project = TestDir::new("unreachable-do-tail");
    fs::write(
        project.0.join("app.clj"),
        "(do\n  (throw (ex-info \"failed\" {}))\n  (println :never))",
    )
    .unwrap();
    fs::write(
        project.0.join("lint.edn"),
        "{:rules {:unreachable-do-tail :error}}",
    )
    .unwrap();

    assert!(project.lint(&["app.clj"]).status.success());
    let output = project.lint(&["--config", "lint.edn", "app.clj"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "app.clj:3:3: error[unreachable-do-tail]: Unreachable expression after throw\n",
    );
}

#[test]
fn opts_into_shadowed_let_bindings_in_the_jvm_branch() {
    let project = TestDir::new("shadowed-let-binding");
    fs::write(
        project.0.join("app.cljc"),
        "#?(:cljs (let* [other 1 other 2] other)\n   :clj (let* [value 1 value 2] value))",
    )
    .unwrap();
    fs::write(
        project.0.join("lint.edn"),
        "{:rules {:shadowed-let-binding :error}}",
    )
    .unwrap();

    assert!(project.lint(&["app.cljc"]).status.success());
    let output = project.lint(&["--config", "lint.edn", "app.cljc"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "app.cljc:2:24: error[shadowed-let-binding]: Binding value shadows an earlier binding in the same let*\n",
    );
}

#[test]
fn opts_into_discarded_do_literals_in_the_jvm_branch() {
    let project = TestDir::new("discarded-pure-do-value");
    fs::write(
        project.0.join("app.cljc"),
        "#?(:cljs (do :other nil)\n   :clj (do :unused :result))",
    )
    .unwrap();
    fs::write(
        project.0.join("lint.edn"),
        "{:rules {:discarded-pure-do-value :error}}",
    )
    .unwrap();

    assert!(project.lint(&["app.cljc"]).status.success());
    let output = project.lint(&["--config", "lint.edn", "app.cljc"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "app.cljc:2:13: error[discarded-pure-do-value]: This literal's value is discarded by do\n",
    );
}

#[test]
fn lints_a_buffer_using_the_explicit_config_without_opening_its_label() {
    let project = TestDir::new("stdin-config");
    fs::write(
        project.0.join("lint.edn"),
        "{:rules {:empty-do :off :constant-if-test :error}}",
    )
    .unwrap();
    let output = project.lint_stdin(
        &[
            "--stdin-filename",
            "virtual/app.clj",
            "-",
            "--config",
            "lint.edn",
        ],
        b"(do)\n(if true 1 0)\n",
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "virtual/app.clj:2:5: error[constant-if-test]: This if test is always truthy\n",
    );
}

#[test]
fn uses_the_virtual_filename_for_dialect_selection_and_json_findings() {
    let project = TestDir::new("stdin-json");
    let output = project.lint_stdin(
        &["-", "--stdin-filename", "buffer.cljc", "--format", "json"],
        b"#?(:cljs (if x 1 1)\n   :clj (do))",
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["version"], 1);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["path"], "buffer.cljc");
    assert_eq!(findings[0]["code"], "empty-do");
    assert_eq!(findings[0]["span"]["start"]["line"], 2);
    assert_eq!(findings[0]["span"]["start"]["column"], 10);

    let clean = project.lint_stdin(&["--stdin-filename", "buffer.cljs", "-"], b"(do nil)");
    assert!(clean.status.success(), "{clean:?}");
    assert!(clean.stdout.is_empty());
}

#[test]
fn rejects_ambiguous_stdin_arguments_and_unsupported_dialects() {
    let project = TestDir::new("stdin-usage");
    fs::write(project.0.join("app.clj"), "(do)").unwrap();
    for (args, message) in [
        (&["-"][..], "Use --stdin-filename FILE"),
        (
            &["--stdin-filename", "buffer.clj", "app.clj"][..],
            "only valid with '-'",
        ),
        (
            &["--stdin-filename", "buffer.clj", "-", "-"][..],
            "Use one '-' by itself",
        ),
        (
            &["--stdin-filename", "buffer.clj", "app.clj", "-"][..],
            "Use one '-' by itself",
        ),
        (
            &["--stdin-filename", "buffer.edn", "-"][..],
            "needs a .clj, .cljs or .cljc extension",
        ),
    ] {
        let output = project.lint(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
}

#[test]
fn reports_invalid_utf8_as_a_stdin_io_error() {
    let project = TestDir::new("stdin-encoding");
    let output = project.lint_stdin(&["--stdin-filename", "buffer.clj", "-"], b"(do)\xFF");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("buffer.clj: cannot read stdin:"),
        "{stderr}"
    );
    assert!(stderr.contains("UTF-8"), "{stderr}");
}
