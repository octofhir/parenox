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
fn fail_level_changes_status_but_not_findings_for_files_or_stdin() {
    let project = TestDir::new("fail-level");
    fs::write(
        project.0.join("lint.edn"),
        "{:rules {:constant-if-test :error}}",
    )
    .unwrap();
    for (source, error) in [
        ("(do)\n", None),
        ("(do)\n(if nil 0 1)\n", Some("constant-if-test")),
        ("(do)\n(unclosed", Some("reader-error")),
    ] {
        fs::write(project.0.join("app.clj"), source).unwrap();
        for format in ["plain", "json"] {
            let common = ["--config", "lint.edn", "--format", format];
            let default = project.lint(&[&common[..], &["app.clj"]].concat());
            assert_eq!(default.status.code(), Some(1), "{default:?}");
            for (level, status) in [("warning", 1), ("error", i32::from(error.is_some()))] {
                let options = [&common[..], &["--fail-level", level]].concat();
                let file = project.lint(&[&options[..], &["app.clj"]].concat());
                let stdin = project.lint_stdin(
                    &[&options[..], &["--stdin-filename", "app.clj", "-"]].concat(),
                    source.as_bytes(),
                );
                for output in [file, stdin] {
                    assert_eq!(output.status.code(), Some(status), "{output:?}");
                    assert_eq!(output.stdout, default.stdout);
                    assert!(output.stderr.is_empty(), "{output:?}");
                }
            }
            if format == "json" {
                let report: Value = serde_json::from_slice(&default.stdout).unwrap();
                let findings = report["findings"].as_array().unwrap();
                assert_eq!(findings.len(), if error.is_some() { 2 } else { 1 });
                assert_eq!(findings[0]["level"], "warning");
                assert_eq!(findings[0]["code"], "empty-do");
                if let Some(code) = error {
                    assert_eq!(findings[1]["level"], "error");
                    assert_eq!(findings[1]["code"], code);
                }
            } else {
                let text = String::from_utf8_lossy(&default.stdout);
                assert!(text.contains("warning[empty-do]"), "{text}");
                if let Some(code) = error {
                    assert!(text.contains(&format!("error[{code}]")), "{text}");
                }
            }
        }
    }

    let invalid = project.lint(&["--fail-level", "off", "app.clj"]);
    assert_eq!(invalid.status.code(), Some(2), "{invalid:?}");
    assert!(invalid.stdout.is_empty());
}

#[test]
fn unused_import_reaches_json_and_sarif_at_either_failure_threshold() {
    let project = TestDir::new("unused-import");
    let path = "app.clj";
    let source = b"(ns app (:import [java.time Instant]))\r\n(defn now [] :not-yet)\r\n";
    fs::write(project.0.join(path), source).unwrap();
    fs::write(
        project.0.join("lint.edn"),
        "{:rules {:unused-import :warning}}",
    )
    .unwrap();
    let mut reports = Vec::new();
    for format in ["json", "sarif"] {
        let mut warning_report = None;
        for (threshold, status) in [("warning", 1), ("error", 0)] {
            let common = [
                "--config",
                "lint.edn",
                "--format",
                format,
                "--fail-level",
                threshold,
            ];
            let file = project.lint(&[&common[..], &[path]].concat());
            let stdin = project.lint_stdin(
                &[&common[..], &["--stdin-filename", path, "-"]].concat(),
                source,
            );
            for output in [&file, &stdin] {
                assert_eq!(output.status.code(), Some(status), "{output:?}");
                assert!(output.stderr.is_empty(), "{output:?}");
            }
            assert_eq!(file.stdout, stdin.stdout);
            if let Some(report) = &warning_report {
                assert_eq!(report, &file.stdout);
            } else {
                warning_report = Some(file.stdout);
            }
        }
        reports.push(serde_json::from_slice::<Value>(&warning_report.unwrap()).unwrap());
    }

    let [finding] = reports[0]["findings"].as_array().unwrap().as_slice() else {
        panic!("expected exactly one JSON warning: {}", reports[0]);
    };
    assert_eq!(finding["code"], "unused-import");
    assert_eq!(finding["level"], "warning");
    assert_eq!(finding["path"], path);
    let start = finding["span"]["start"]["offset"].as_u64().unwrap() as usize;
    let end = finding["span"]["end"]["offset"].as_u64().unwrap() as usize;
    assert_eq!(&source[start..end], b"Instant");

    let [sarif] = reports[1]["runs"][0]["results"]
        .as_array()
        .unwrap()
        .as_slice()
    else {
        panic!("expected exactly one SARIF warning: {}", reports[1]);
    };
    assert_eq!(sarif["ruleId"], finding["code"]);
    assert_eq!(sarif["level"], finding["level"]);
    assert_eq!(sarif["message"]["text"], finding["message"]);
    let location = &sarif["locations"][0]["physicalLocation"];
    assert_eq!(location["artifactLocation"]["uri"], path);
    assert_eq!(
        location["region"],
        serde_json::json!({"startLine":1,"startColumn":start+1,"endLine":1,"endColumn":end+1})
    );
}

#[test]
fn emits_lint_findings_as_sarif_with_relative_uris_and_code_point_columns() {
    let project = TestDir::new("sarif");
    let path = "src/demo #é%.cljc";
    let source = ";; heading\r\n[\"🙂\" (do)]\r\n";
    fs::create_dir(project.0.join("src")).unwrap();
    fs::write(project.0.join(path), source).unwrap();
    let flags = ["--format", "sarif", "--fail-level", "error"];
    let file = project.lint(&[&flags[..], &[path]].concat());
    let input = project.lint_stdin(
        &[&flags[..], &["--stdin-filename", path, "-"]].concat(),
        source.as_bytes(),
    );
    assert_eq!(file.status.code(), Some(0), "{file:?}");
    assert_eq!(input.status.code(), Some(0), "{input:?}");
    assert!(file.stderr.is_empty() && input.stderr.is_empty());
    assert_eq!(file.stdout, input.stdout);

    let report: Value = serde_json::from_slice(&file.stdout).unwrap();
    assert_eq!(report["version"], "2.1.0");
    let run = &report["runs"][0];
    assert_eq!(run["tool"]["driver"]["name"], "Parenox Linter");
    assert_eq!(run["columnKind"], "unicodeCodePoints");
    let srcroot = run["originalUriBaseIds"]["%SRCROOT%"]["uri"]
        .as_str()
        .unwrap();
    assert!(srcroot.starts_with("file:///") && srcroot.ends_with('/'));

    let rules = run["tool"]["driver"]["rules"].as_array().unwrap();
    assert!(rules.iter().any(|rule| rule["id"] == "empty-do"));
    assert!(rules.iter().any(|rule| rule["id"] == "reader-error"));
    let results = run["results"].as_array().unwrap();
    let [finding] = &results[..] else {
        panic!("Expected one SARIF result: {report}");
    };
    assert_eq!(finding["ruleId"], "empty-do");
    assert_eq!(finding["level"], "warning");
    assert_eq!(finding["message"]["text"], "Empty do always returns nil");
    let location = &finding["locations"][0]["physicalLocation"];
    assert_eq!(
        location["artifactLocation"],
        serde_json::json!({"uri": "src/demo%20%23%C3%A9%25.cljc", "uriBaseId": "%SRCROOT%"})
    );
    assert_eq!(
        location["region"],
        serde_json::json!({
            "startLine": 2, "startColumn": 7, "endLine": 2, "endColumn": 9
        })
    );

    let empty = project.lint_stdin(
        &["--format", "sarif", "--stdin-filename", "app.clj", "-"],
        b"42",
    );
    assert_eq!(empty.status.code(), Some(0), "{empty:?}");
    let empty: Value = serde_json::from_slice(&empty.stdout).unwrap();
    assert_eq!(empty["runs"][0]["results"], serde_json::json!([]));
    assert_eq!(
        empty["runs"][0]["tool"]["driver"]["rules"].as_array(),
        Some(rules)
    );
}

#[test]
fn keeps_errors_in_sarif_and_fails_the_same_ci_threshold() {
    let project = TestDir::new("sarif error");
    fs::write(project.0.join("bad.clj"), "(do)\n(unclosed").unwrap();
    let output = project.lint(&["--format", "sarif", "--fail-level", "error", "bad.clj"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = report["runs"][0]["results"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0]["ruleId"], "empty-do");
    assert_eq!(findings[0]["level"], "warning");
    assert_eq!(findings[1]["ruleId"], "reader-error");
    assert_eq!(findings[1]["level"], "error");
}

#[test]
fn lint_stdin_does_not_read_its_label_as_an_explicit_config() {
    let project = TestDir::new("lint stdin config conflict");
    fs::write(project.0.join("virtual.clj"), [0xff]).unwrap();
    let output = project.lint_stdin(
        &[
            "--config",
            "./virtual.clj",
            "--stdin-filename",
            "virtual.clj",
            "-",
        ],
        b"(do)",
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("stdin filename conflicts with --config")
    );
}

#[cfg(unix)]
#[test]
fn sarif_names_the_file_actually_read_through_symlink_and_parent_segments() {
    let project = TestDir::new("sarif symlink");
    let outside = project.0.join("outside");
    let work = project.0.join("work");
    fs::create_dir_all(outside.join("inner")).unwrap();
    fs::create_dir(&work).unwrap();
    std::os::unix::fs::symlink("../outside/inner", work.join("hop")).unwrap();
    fs::write(work.join("example.clj"), "42").unwrap();
    fs::write(outside.join("example.clj"), "(do)").unwrap();

    let output = project
        .command(&["--format", "sarif", "hop/../example.clj"])
        .current_dir(&work)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let result = &report["runs"][0]["results"][0];
    assert_eq!(result["ruleId"], "empty-do");
    let location = &result["locations"][0]["physicalLocation"]["artifactLocation"];
    let file = reqwest::Url::parse(location["uri"].as_str().unwrap()).unwrap();
    assert_eq!(
        file.to_file_path().unwrap(),
        outside.join("example.clj").canonicalize().unwrap()
    );
    assert!(location.get("uriBaseId").is_none());
}

#[test]
fn portable_lint_shows_configured_findings_from_both_platforms() {
    let project = TestDir::new("cljc branches");
    let source = b"(ns demo (:require [lib.live :as used] [lib.quiet :as unused]))\n\
                  #?(:clj (do) :cljs (if nil (used/f) :fallback))\n";
    fs::write(project.0.join("app.cljc"), source).unwrap();
    fs::write(
        project.0.join("lint.edn"),
        "{:cljc-branches :both :rules {:unused-alias :warning :constant-if-test :error}}",
    )
    .unwrap();
    let flags = [
        "--format",
        "json",
        "--config",
        "lint.edn",
        "--fail-level",
        "error",
    ];
    let file = project.lint(&[&flags[..], &["app.cljc"]].concat());
    let stdin = project.lint_stdin(
        &[&flags[..], &["--stdin-filename", "app.cljc", "-"]].concat(),
        source,
    );
    assert_eq!(file.status.code(), Some(1), "{file:?}");
    assert_eq!(stdin.status, file.status, "{stdin:?}");
    assert_eq!(stdin.stdout, file.stdout);
    let report: Value = serde_json::from_slice(&file.stdout).unwrap();
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(
        findings
            .iter()
            .map(|finding| finding["code"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["unused-alias", "empty-do", "constant-if-test"],
    );
    assert!(findings[0]["message"].as_str().unwrap().contains("unused"));
    assert_eq!(findings[2]["level"], "error");
}

#[test]
fn lint_preserves_unexcluded_core_calls_in_the_selected_jvm_branch() {
    let project = TestDir::new("core exclude branches");
    let source = b"(ns demo\n\
                     #?(:clj (:refer-clojure :exclude [get-in])\n\
                        :cljs (:refer-clojure :exclude [update-in])))\n\
                   #?(:clj [(get-in m [:excluded])\n\
                            (-> m (update-in [:jvm] f))\n\
                            (clojure.core/get-in m [:qualified])]\n\
                      :cljs [(-> m (update-in [:js] f)) (get-in m [:js-only])])\n";
    fs::write(project.0.join("app.cljc"), source).unwrap();
    let flags = [
        "--config",
        "lint.edn",
        "--format",
        "json",
        "--fail-level",
        "error",
    ];
    for (branch, expected) in [
        ("clj", &[(5, 18, 24), (6, 24, 36)][..]),
        ("cljs", &[][..]),
        ("both", &[(5, 18, 24), (6, 24, 36)][..]),
    ] {
        fs::write(
            project.0.join("lint.edn"),
            format!("{{:cljc-branches :{branch} :rules {{:single-key-in :warning}}}}"),
        )
        .unwrap();
        let file = project.lint(&[&flags[..], &["app.cljc"]].concat());
        let stdin = project.lint_stdin(
            &[&flags[..], &["--stdin-filename", "app.cljc", "-"]].concat(),
            source,
        );
        assert!(file.status.success() && file.stderr.is_empty(), "{file:?}");
        assert_eq!(stdin.status, file.status, "{stdin:?}");
        assert_eq!(stdin.stdout, file.stdout);
        let report: Value = serde_json::from_slice(&file.stdout).unwrap();
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), expected.len(), "{branch}: {findings:?}");
        for (finding, (line, start, end)) in findings.iter().zip(expected) {
            assert_eq!(finding["path"], "app.cljc");
            assert_eq!(finding["code"], "single-key-in");
            assert_eq!(finding["level"], "warning");
            assert_eq!(finding["span"]["start"]["line"], *line);
            assert_eq!(finding["span"]["start"]["column"], *start);
            assert_eq!(finding["span"]["end"]["line"], *line);
            assert_eq!(finding["span"]["end"]["column"], *end);
        }
    }
}

#[test]
fn lint_explicit_function_source_verifies_but_does_not_lint_the_provider() {
    let project = TestDir::new("function source");
    let source = b"(ns example (:require [lib.sample :as a]))\n\
                   (defn f [data] (-> data (update-in [:threaded] inc) (a/use-value)))\n\
                   (defn g [data] (a/use-value (get-in data [:direct])))\n";
    fs::write(project.0.join("app.cljc"), source).unwrap();
    fs::write(
        project.0.join("lint.edn"),
        "{:rules {:single-key-in :warning} :function-calls #{lib.sample/use-value}}",
    )
    .unwrap();
    fs::write(
        project.0.join("provider.cljc"),
        "(ns lib.sample)
         #?(:clj (defn use-value [data] (get-in data [:provider-only]))
            :cljs (defmacro use-value [_] nil))",
    )
    .unwrap();
    fs::write(
        project.0.join("duplicate.clj"),
        "(ns lib.sample) (defmacro use-value [_] nil)",
    )
    .unwrap();

    let flags = [
        "--config",
        "lint.edn",
        "--format",
        "json",
        "--fail-level",
        "error",
    ];
    let expectations = [
        (&[][..], &[(3, "[:direct]")][..]),
        (
            &["--function-source", "provider.cljc"][..],
            &[(2, "[:threaded]"), (3, "[:direct]")][..],
        ),
        (&["--function-source", "duplicate.clj"][..], &[][..]),
        (
            &[
                "--function-source",
                "provider.cljc",
                "--function-source",
                "duplicate.clj",
            ][..],
            &[][..],
        ),
    ];
    for (proof, expected) in expectations {
        let options = [&flags[..], proof].concat();
        let file = project.lint(&[&options[..], &["app.cljc"]].concat());
        let stdin = project.lint_stdin(
            &[&options[..], &["--stdin-filename", "app.cljc", "-"]].concat(),
            source,
        );
        assert!(file.status.success() && file.stderr.is_empty(), "{file:?}");
        assert_eq!(stdin.status, file.status, "{stdin:?}");
        assert_eq!(stdin.stdout, file.stdout);
        let report: Value = serde_json::from_slice(&file.stdout).unwrap();
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), expected.len(), "{proof:?}: {findings:?}");
        for (finding, (line, path)) in findings.iter().zip(expected) {
            assert_eq!(finding["path"], "app.cljc");
            assert_eq!(finding["code"], "single-key-in");
            assert_eq!(finding["span"]["start"]["line"], *line);
            let start = finding["span"]["start"]["offset"].as_u64().unwrap() as usize;
            let end = finding["span"]["end"]["offset"].as_u64().unwrap() as usize;
            assert_eq!(&source[start..end], path.as_bytes());
        }
    }
}

#[test]
fn lint_rejects_unspecified_or_non_jvm_function_source_inputs() {
    let project = TestDir::new("function source inputs");
    fs::write(project.0.join("lint.edn"), "{}").unwrap();
    for (args, message) in [
        (
            &["--function-source", "never-open.clj", "app.clj"][..],
            "--config",
        ),
        (
            &[
                "--config",
                "lint.edn",
                "--function-source",
                "never-open.cljs",
                "app.clj",
            ][..],
            "--function-source needs a .clj or .cljc file",
        ),
        (
            &[
                "--config",
                "lint.edn",
                "--function-source",
                "./virtual.clj",
                "--stdin-filename",
                "virtual.clj",
                "-",
            ][..],
            "stdin filename conflicts with --function-source",
        ),
    ] {
        let report = project.lint(args);
        assert_eq!(report.status.code(), Some(2), "{report:?}");
        assert!(
            String::from_utf8_lossy(&report.stderr).contains(message),
            "{report:?}"
        );
        assert!(report.stdout.is_empty(), "{report:?}");
    }
}

#[test]
fn only_lints_configured_macro_suffixes_when_the_model_is_explicit() {
    let project = TestDir::new("macro lint model");
    let source = "(ns sample (:require [example.wrapper :as w]))\n\
                  (w/run (reduce prefix xs) (reduce suffix xs))\n";
    fs::write(project.0.join("sample.clj"), source).unwrap();
    fs::write(
        project.0.join("control.edn"),
        "{:rules {:reduce-without-init :warning}}",
    )
    .unwrap();
    fs::write(
        project.0.join("model.edn"),
        "{:rules {:reduce-without-init :warning}
          :macro-body-after {example.wrapper/run 1}}",
    )
    .unwrap();

    for (config, expected) in [
        ("control.edn", &[][..]),
        ("model.edn", &["(reduce suffix xs)"][..]),
    ] {
        let output = project.lint(&[
            "sample.clj",
            "--config",
            config,
            "--format",
            "json",
            "--fail-level",
            "error",
        ]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        let matches: Vec<_> = json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|finding| {
                assert_eq!(finding["code"], "reduce-without-init");
                assert_eq!(finding["level"], "warning");
                let start = finding["span"]["start"]["offset"].as_u64().unwrap() as usize;
                let end = finding["span"]["end"]["offset"].as_u64().unwrap() as usize;
                &source[start..end]
            })
            .collect();
        assert_eq!(matches, expected, "{config}");
    }
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout and an external clj-kondo executable"]
fn clj_kondo_pilot_shared_lint_rules_match() {
    let ([ours], theirs) = pilot_lint_reports(
        "shared lint pilot",
        ["{:rules {:empty-do :off :identical-if-literals :off
                   :unused-alias :warning :docstring-leading-trailing-whitespace :warning}}"],
        "{:output {:format :json}
          :linters ^:replace {:unused-alias {:level :warning}
                              :docstring-leading-trailing-whitespace {:level :warning}}}",
    );
    let ours = parenox_pilot_findings(&ours);
    assert_eq!(ours, kondo_pilot_findings(&theirs));
    assert_eq!(
        ours,
        [
            (
                "lib/src/clojure_lsp/feature/signature_help.clj",
                "unused-alias",
                "warning",
                7,
                28,
                7,
                34
            ),
            (
                "lib/src/clojure_lsp/shared.clj",
                "docstring-leading-trailing-whitespace",
                "warning",
                109,
                3,
                109,
                42
            ),
        ]
    );
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout and an external clj-kondo executable"]
fn clj_kondo_pilot_reduce_without_init_matches_known_expression_positions() {
    let ([unmodeled, modeled], theirs) = pilot_lint_reports(
        "reduce lint pilot",
        [
            "{:rules {:empty-do :off :identical-if-literals :off :reduce-without-init :warning}}",
            "{:rules {:empty-do :off :identical-if-literals :off :reduce-without-init :warning}
              :macro-body-after {clojure-lsp.shared/logging-task 1}}",
        ],
        "{:output {:format :json}
          :linters ^:replace {:reduce-without-init {:level :warning}}}",
    );
    let finding = |path, line, start, end| {
        (
            path,
            "reduce-without-init",
            "warning",
            line,
            start,
            line,
            end,
        )
    };
    let matching = [
        finding("lib/src/clojure_lsp/classpath.clj", 159, 10, 28),
        finding("lib/src/clojure_lsp/config.clj", 153, 9, 57),
        finding("lib/src/clojure_lsp/feature/completion_lib.clj", 153, 8, 22),
        finding("lib/src/clojure_lsp/kondo.clj", 580, 12, 40),
    ];
    assert_eq!(parenox_pilot_findings(&unmodeled), matching);
    let mut reference = matching.to_vec();
    // This call is inside logging-task. Only the explicit model opens its body.
    reference.push(finding("lib/src/clojure_lsp/classpath.clj", 52, 10, 22));
    reference.sort_unstable();
    assert_eq!(parenox_pilot_findings(&modeled), reference);
    assert_eq!(kondo_pilot_findings(&theirs), reference);
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout and an external clj-kondo executable"]
fn clj_kondo_pilot_single_key_in_matches_with_function_contracts() {
    let ([unmodeled, modeled], theirs) = pilot_lint_reports(
        "single key lint pilot",
        [
            "{:rules {:empty-do :off :identical-if-literals :off :single-key-in :warning}}",
            "{:rules {:empty-do :off :identical-if-literals :off :single-key-in :warning}
              :function-calls #{clojure-lsp.clj-depend/analyze-uri!
                                clojure-lsp.clj-depend/analyze-paths!}}",
        ],
        "{:output {:format :json}
          :linters ^:replace {:single-key-in {:level :warning}}}",
    );
    let finding =
        |path, line, start, end| (path, "single-key-in", "warning", line, start, line, end);
    let matching = [
        finding("lib/src/clojure_lsp/internal_api.clj", 32, 43, 62),
        finding(
            "lib/test/clojure_lsp/feature/completion_test.clj",
            920,
            99,
            111,
        ),
    ];
    assert_eq!(parenox_pilot_findings(&unmodeled), matching);
    let mut reference = matching.to_vec();
    let tests = "lib/test/clojure_lsp/clj_depend_test.clj";
    reference.extend([finding(tests, 111, 114, 126), finding(tests, 160, 114, 126)]);
    reference.sort_unstable();
    assert_eq!(parenox_pilot_findings(&modeled), reference);
    assert_eq!(kondo_pilot_findings(&theirs), reference);
}

#[test]
#[ignore = "requires rewrite-clj 1.2.50 source and a clj-kondo executable"]
fn rewrite_editz_single_key_matches_clj_kondo_in_jvm_modes() {
    portable_lint_smoke(
        &rewrite_clj_source_root(),
        "zip/editz.cljc",
        "single-key-in",
        &[(85, 26, 85, 34), (98, 43, 98, 46)],
        true,
        &[],
        "#{}",
    );
}

#[test]
#[ignore = "requires rewrite-clj 1.2.50 source and a clj-kondo executable"]
fn rewrite_paredit_single_key_matches_clj_kondo_in_jvm_modes() {
    portable_lint_smoke(
        &rewrite_clj_source_root(),
        "paredit.cljc",
        "single-key-in",
        &[
            (144, 34, 144, 45),
            (241, 35, 241, 44),
            (753, 36, 753, 47),
            (757, 41, 757, 44),
        ],
        true,
        &["node.cljc", "zip.cljc"],
        "#{rewrite-clj.node/string-node rewrite-clj.zip/replace rewrite-clj.zip/insert-right}",
    );
}

#[test]
#[ignore = "requires pinned Malli source and a clj-kondo executable"]
fn malli_cond_reduce_matches_clj_kondo_in_jvm_modes() {
    let source =
        PathBuf::from(std::env::var_os("PARENOX_MALLI_PILOT").expect("PARENOX_MALLI_PILOT"));
    portable_lint_smoke(
        &source,
        "src/malli/transform.cljc",
        "reduce-without-init",
        &[(40, 5, 45, 59)],
        false,
        &[],
        "#{}",
    );
}

#[test]
#[ignore = "requires pinned Malli source and a clj-kondo executable"]
fn malli_reify_reduce_matches_clj_kondo_in_jvm_modes() {
    let source =
        PathBuf::from(std::env::var_os("PARENOX_MALLI_PILOT").expect("PARENOX_MALLI_PILOT"));
    portable_lint_smoke(
        &source,
        "src/malli/registry.cljc",
        "reduce-without-init",
        &[(59, 21, 59, 71)],
        false,
        &[],
        "#{}",
    );
}

fn rewrite_clj_source_root() -> PathBuf {
    PathBuf::from(
        std::env::var_os("PARENOX_REWRITE_CLJ_SOURCE").expect("PARENOX_REWRITE_CLJ_SOURCE"),
    )
    .parent()
    .unwrap()
    .to_owned()
}

fn portable_lint_smoke(
    root: &std::path::Path,
    relative: &str,
    rule: &str,
    spans: &[(u64, u64, u64, u64)],
    kondo_on_cljs: bool,
    proof_sources: &[&str],
    functions: &str,
) {
    let path = std::path::Path::new(relative)
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let project = TestDir::new(path);
    for input in std::iter::once(relative).chain(proof_sources.iter().copied()) {
        let contents = fs::read_to_string(root.join(input)).unwrap();
        for token in [
            ":hooks",
            ":clj-kondo/config",
            ":dangerously-allow-string-hooks",
        ] {
            assert!(
                !contents.contains(token),
                "unexpected inline configuration: {token}"
            );
        }
        let name = std::path::Path::new(input).file_name().unwrap();
        fs::write(project.0.join(name), contents).unwrap();
    }
    fs::create_dir(project.0.join("kondo")).unwrap();
    let kondo = PathBuf::from(std::env::var_os("PARENOX_CLJ_KONDO").expect("PARENOX_CLJ_KONDO"))
        .canonicalize()
        .unwrap();
    let expected: Vec<_> = spans
        .iter()
        .map(|&(row, start, end_row, end)| (path, rule, "warning", row, start, end_row, end))
        .collect();
    for (branch, features) in [
        ("clj", "[:clj]"),
        ("cljs", "[:cljs]"),
        ("both", "[:clj :cljs]"),
    ] {
        fs::write(
            project.0.join("lint.edn"),
            format!(
                "{{:cljc-branches :{branch} :function-calls {functions}
                   :rules {{:empty-do :off :identical-if-literals :off :{rule} :warning}}}}"
            ),
        )
        .unwrap();
        let mut args = vec![
            "--config",
            "lint.edn",
            "--format",
            "json",
            "--fail-level",
            "error",
        ];
        for provider in proof_sources {
            args.extend(["--function-source", *provider]);
        }
        args.push(path);
        let ours = project.lint(&args);
        assert!(ours.status.success() && ours.stderr.is_empty(), "{ours:?}");
        let ours: Value = serde_json::from_slice(&ours.stdout).unwrap();
        let ours = parenox_pilot_findings(&ours);

        let config = format!(
            "{{:cljc {{:features {features}}} :output {{:format :json}}
               :linters ^:replace {{:{rule} {{:level :warning}}}}}}"
        );
        let theirs = Command::new(&kondo)
            .current_dir(&project.0)
            .args([
                "--repro",
                "--config-dir",
                "kondo",
                "--cache",
                "false",
                "--fail-level",
                "error",
                "--config",
                &config,
                "--lint",
                path,
            ])
            .output()
            .unwrap();
        assert!(
            theirs.status.success() && theirs.stderr.is_empty(),
            "{theirs:?}"
        );
        let theirs: Value = serde_json::from_slice(&theirs.stdout).unwrap();
        assert_eq!(theirs["summary"]["files"], 1);
        let expected_kondo = if branch == "cljs" && !kondo_on_cljs {
            &[][..]
        } else {
            expected.as_slice()
        };
        assert_eq!(kondo_pilot_findings(&theirs), expected_kondo, "{branch}");
        if branch == "cljs" {
            assert!(ours.is_empty(), "{ours:?}");
        } else {
            assert_eq!(ours, expected, "{branch}");
        }
    }
}

fn pilot_lint_reports<const N: usize>(
    name: &str,
    configs: [&str; N],
    kondo_rules: &str,
) -> ([Value; N], Value) {
    let project = TestDir::new(name);
    let pilot = PathBuf::from(std::env::var_os("PARENOX_LINT_PILOT").expect("PARENOX_LINT_PILOT"));
    let kondo = PathBuf::from(std::env::var_os("PARENOX_CLJ_KONDO").expect("PARENOX_CLJ_KONDO"))
        .canonicalize()
        .unwrap();
    let config = project.0.join("lint.edn");
    let kondo_config = project.0.join("kondo");
    fs::create_dir(&kondo_config).unwrap();

    let revision = Command::new("git")
        .current_dir(&pilot)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(revision.status.success(), "{revision:?}");
    assert_eq!(
        std::str::from_utf8(&revision.stdout).unwrap().trim(),
        "1e93ac58bede574786c5cc75b0fd3a51bc224f7a"
    );
    let tracked = Command::new("git")
        .current_dir(&pilot)
        .args([
            "ls-files", "-z", "--", "lib/src", "lib/test", "cli/src", "cli/test",
        ])
        .output()
        .unwrap();
    assert!(tracked.status.success(), "{tracked:?}");
    let files = std::str::from_utf8(&tracked.stdout)
        .unwrap()
        .split('\0')
        .filter(|path| path.ends_with(".clj"))
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 127);

    let ours = configs.map(|parenox_config| {
        fs::write(&config, parenox_config).unwrap();
        let ours = Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(&pilot)
            .args([
                "lint",
                "--format",
                "json",
                "--fail-level",
                "error",
                "--config",
            ])
            .arg(&config)
            .args(&files)
            .output()
            .unwrap();
        assert_eq!(ours.status.code(), Some(0), "{ours:?}");
        serde_json::from_slice(&ours.stdout).unwrap()
    });
    let theirs = Command::new(kondo)
        .current_dir(&pilot)
        .args(["--repro", "--config-dir"])
        .arg(&kondo_config)
        .args(["--cache", "false", "--config", kondo_rules, "--lint"])
        .args(&files)
        .output()
        .unwrap();
    assert_eq!(theirs.status.code(), Some(2), "{theirs:?}");
    let theirs: Value = serde_json::from_slice(&theirs.stdout).unwrap();
    assert_eq!(theirs["summary"]["files"], files.len());
    (ours, theirs)
}

type PilotFinding<'a> = (&'a str, &'a str, &'a str, u64, u64, u64, u64);

fn parenox_pilot_findings(report: &Value) -> Vec<PilotFinding<'_>> {
    let mut results: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| {
            (
                finding["path"].as_str().unwrap(),
                finding["code"].as_str().unwrap(),
                finding["level"].as_str().unwrap(),
                finding["span"]["start"]["line"].as_u64().unwrap(),
                finding["span"]["start"]["column"].as_u64().unwrap(),
                finding["span"]["end"]["line"].as_u64().unwrap(),
                finding["span"]["end"]["column"].as_u64().unwrap(),
            )
        })
        .collect();
    results.sort_unstable();
    results
}

fn kondo_pilot_findings(report: &Value) -> Vec<PilotFinding<'_>> {
    let mut results: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| {
            (
                finding["filename"].as_str().unwrap(),
                finding["type"].as_str().unwrap(),
                finding["level"].as_str().unwrap(),
                finding["row"].as_u64().unwrap(),
                finding["col"].as_u64().unwrap(),
                finding["end-row"].as_u64().unwrap(),
                finding["end-col"].as_u64().unwrap(),
            )
        })
        .collect();
    results.sort_unstable();
    results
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
fn lints_manifest_paths_and_only_the_selected_alias() {
    let project = TestDir::new("manifest");
    for (dir, filename, source) in [
        ("src", "app.cljs", "(do)"),
        ("test", "smoke.cljc", "#?(:clj (do) :cljs nil)"),
        ("scratch", "scratch.clj", "(unclosed"),
    ] {
        fs::create_dir(project.0.join(dir)).unwrap();
        fs::write(project.0.join(dir).join(filename), source).unwrap();
    }
    fs::write(
        project.0.join("deps.edn"),
        r#"{:paths [:sources]
             :aliases {:sources ["src"] :test {:extra-paths ["test"]}}}"#,
    )
    .unwrap();
    for (args, expected) in [
        (&[][..], &["app.cljs"][..]),
        (&["--alias", "test"][..], &["app.cljs", "smoke.cljc"][..]),
    ] {
        let output = project.lint(&[args, &["--format", "json", "--fail-level", "error"]].concat());
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), expected.len(), "{report}");
        for (finding, &filename) in findings.iter().zip(expected) {
            assert!(finding["path"].as_str().unwrap().ends_with(filename));
            assert_eq!(finding["code"], "empty-do");
            assert_eq!(finding["level"], "warning");
        }
    }
    let absent = project.lint(&["--alias", "absent"]);
    assert_eq!(absent.status.code(), Some(2), "{absent:?}");
    assert!(String::from_utf8_lossy(&absent.stderr).contains("unknown project alias :absent"));
}

#[test]
fn lints_project_paths_without_linting_configured_dependency_sources() {
    let project = TestDir::new("project-paths");
    fs::write(project.0.join("app.clj"), "(do)").unwrap();
    fs::write(project.0.join("library.clj"), "(unclosed").unwrap();
    fs::write(project.0.join("deps.edn"), "not valid config").unwrap();
    fs::write(
        project.0.join("parenox.edn"),
        r#"{:paths ["app.clj"]
             :dependency-sources ["library.clj"] :externs ["missing.edn"]}"#,
    )
    .unwrap();
    let output = project.lint(&["--fail-level", "error"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "app.clj:1:2: warning[empty-do]: Empty do always returns nil\n",
    );
}

#[test]
fn missing_project_paths_do_not_trigger_a_scan_of_the_working_directory() {
    let project = TestDir::new("no-project-paths");
    fs::write(project.0.join("scratch.clj"), "(unclosed").unwrap();
    let output = project.lint(&["--format", "json"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("No source paths"));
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
    fs::write(project.0.join("parenox.edn"), "not valid config").unwrap();
    fs::write(project.0.join("deps.edn"), "not valid config").unwrap();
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
        (
            &["--alias", "test", "--stdin-filename", "buffer.clj", "-"][..],
            "cannot be used with",
        ),
        (&["-"][..], "--stdin-filename FILE"),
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
fn lints_an_explicit_manifest_relative_to_its_own_directory() {
    let work = TestDir::new("other project cwd");
    fs::write(work.0.join("parenox.edn"), "not project configuration").unwrap();
    let project = TestDir::new("other project root");
    fs::create_dir(project.0.join("src")).unwrap();
    fs::create_dir(project.0.join("test")).unwrap();
    let manifest = project.0.join("deps.edn");
    fs::write(
        &manifest,
        r#"{:paths ["src"] :deps {example/missing {:mvn/version "1"}}
            :aliases {:test {:extra-paths ["test"]}}}"#,
    )
    .unwrap();
    let source = project.0.join("src/app.cljc");
    let test = project.0.join("test/app_test.clj");
    for path in [&source, &test, &work.0.join("not_selected.clj")] {
        fs::write(path, "(do)").unwrap();
    }
    let flags = ["--deps", manifest.to_str().unwrap(), "--format", "json"];
    for (aliases, expected) in [
        (vec![], vec![&source]),
        (vec!["--alias", "test"], vec![&source, &test]),
    ] {
        let output = work.lint(&[flags.as_slice(), aliases.as_slice()].concat());
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), expected.len(), "{report}");
        for (finding, path) in findings.iter().zip(expected) {
            assert_eq!(finding["path"], path.to_str().unwrap());
            assert_eq!(finding["code"], "empty-do");
        }
    }
    let mixed = work.lint(&[flags.as_slice(), &["not_selected.clj"]].concat());
    assert_eq!(mixed.status.code(), Some(2), "{mixed:?}");
    assert!(mixed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&mixed.stderr).contains("--deps"));
}

#[test]
fn lint_stdin_requires_utf8_and_shares_the_check_and_format_size_limit() {
    let project = TestDir::new("stdin bounds");
    let mut at_limit = b"(do)\n".to_vec();
    at_limit.resize(4 * 1024 * 1024, b' ');
    let label = "virtual.cljc";
    let args = ["--stdin-filename", label, "-", "--format", "json"];
    let valid = project.lint_stdin(&args, &at_limit);
    assert_eq!(valid.status.code(), Some(1), "{valid:?}");
    assert!(valid.stderr.is_empty(), "{valid:?}");
    assert!(String::from_utf8_lossy(&valid.stdout).contains("empty-do"));
    at_limit.push(b' ');

    let input = project.0.join("input.txt");
    for (bytes, reason) in [(&b";\xff"[..], "UTF-8"), (&at_limit[..], "4 MiB")] {
        fs::write(&input, bytes).unwrap();
        let invalid = project
            .command(&args)
            .stdin(fs::File::open(&input).unwrap())
            .output()
            .unwrap();
        assert_eq!(invalid.status.code(), Some(2), "{invalid:?}");
        assert!(invalid.stdout.is_empty(), "{invalid:?}");
        let error = String::from_utf8_lossy(&invalid.stderr);
        assert!(error.contains(label) && error.contains(reason), "{error}");
    }
}
