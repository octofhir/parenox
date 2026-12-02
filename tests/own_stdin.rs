use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("parenox-stdin-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let project = Self(path);
        fs::create_dir_all(project.0.join("extra/demo")).unwrap();
        fs::create_dir(project.0.join("empty")).unwrap();
        fs::write(
            project.0.join("deps.edn"),
            r#"{:paths []
                :deps {org.clojure/clojure {:mvn/version "1.13.0-alpha11"}}
                :aliases {:app {:extra-paths ["extra"]}}}"#,
        )
        .unwrap();
        fs::write(
            project.0.join("extra/demo/lib.clj"),
            "(ns demo.lib) (defn answer [x] (+ x 2))",
        )
        .unwrap();
        project
    }

    fn run(&self, backend: &str, args: &[&str], source: &[u8]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_parenox"));
        command
            .current_dir(&self.0)
            .args(["run", "--backend", backend, "--alias", "app", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !args.is_empty() {
            command.arg("--").args(args);
        }
        if backend == "parenox" {
            command.env_clear().env("PATH", self.0.join("empty"));
        }
        let mut child = command.spawn().unwrap();
        child.stdin.take().unwrap().write_all(source).unwrap();
        child.wait_with_output().unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SCRIPT: &[u8] = b"(ns demo.stdin (:require [demo.lib :as lib]))\n\
                        (prn [*file* *command-line-args* (lib/answer 40)])";

#[test]
fn runs_a_stdin_script_against_alias_source_roots_without_java() {
    let project = Project::new("paths");
    for (args, expected) in [
        (&[][..], "[nil nil 42]\n"),
        (
            &["two words", "λ", "-d", ""][..],
            "[nil (\"two words\" \"λ\" \"-d\" \"\") 42]\n",
        ),
    ] {
        let output = project.run("parenox", args, SCRIPT);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes());
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}

#[test]
fn reports_parse_errors_against_stdin_not_a_disk_file() {
    let project = Project::new("error");
    let output = project.run("parenox", &[], b"(prn :before)\n)");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.stdout, b":before\n");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("<stdin>:2:1"), "{error}");
}

#[test]
fn rejects_invalid_utf8_and_oversized_input_before_evaluating_it() {
    let project = Project::new("limits");
    let mut invalid = b"(prn :must-not-run)\n;".to_vec();
    invalid.push(0xff);
    let mut too_big = b"(prn :must-not-run)\n;".to_vec();
    too_big.resize(4 * 1024 * 1024 + 1, b' ');
    for (source, expected) in [(&invalid, "UTF-8"), (&too_big, "4 MiB")] {
        let output = project.run("parenox", &[], source);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("<stdin>") && error.contains(expected),
            "{error}"
        );
    }
}

#[test]
#[ignore = "requires installed Clojure CLI and the project's pinned JVM"]
fn stdin_arguments_output_and_exit_match_the_pinned_jvm() {
    let project = Project::new("parity");
    let args = ["two words", "λ", "-d", ""];
    for (source, code) in [(SCRIPT, 0), (&b"(prn :before)\n)"[..], 1)] {
        let jvm = project.run("jvm", &args, source);
        let native = project.run("parenox", &args, source);
        assert_eq!(jvm.status.code(), Some(code), "{jvm:?}");
        assert_eq!(native.status, jvm.status, "{native:?}");
        assert_eq!(native.stdout, jvm.stdout);
        if code == 0 {
            assert!(jvm.stderr.is_empty(), "{jvm:?}");
            assert!(native.stderr.is_empty(), "{native:?}");
        }
    }
}
