use std::fs;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("parenox-check-stdin-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn check(&self, args: &[&str], source: Option<&[u8]>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_parenox"));
        command.current_dir(&self.0).arg("check").args(args);
        let Some(source) = source else {
            return command.output().unwrap();
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Err(error) = child.stdin.take().unwrap().write_all(source) {
            // Usage errors can close stdin without consuming the buffer.
            assert_eq!(error.kind(), ErrorKind::BrokenPipe);
        }
        child.wait_with_output().unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn report(output: &Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn matches_file_reports_and_uses_buffer_bytes_with_a_virtual_cljc_label() {
    let project = Project::new("parity");
    let label = "src/demo #é%.cljc";
    let path = project.0.join(label);
    let source = concat!(
        "(ns demo)\r\n",
        "(defn check-me {:t/sig '[:-> number?]} [] #?(:clj (do \"🙂\" (inc \"bad\")) :cljs 0))\r\n",
    );
    fs::create_dir(project.0.join("src")).unwrap();
    fs::write(&path, source).unwrap();
    let file_json = project.check(&["--json", label], None);
    let file_sarif = project.check(&["--format", "sarif", label], None);

    // Neither the differently populated label nor an ambient project config
    // should contribute any text to this standalone check.
    let on_disk = "(ns demo) (defn check-me [] 42)";
    fs::write(&path, on_disk).unwrap();
    fs::write(project.0.join("parenox.edn"), "not a config").unwrap();
    fs::write(project.0.join("deps.edn"), "not a manifest").unwrap();
    let stdin_json = project.check(
        &["--json", "--stdin-filename", label, "-"],
        Some(source.as_bytes()),
    );
    let stdin_sarif = project.check(
        &["--format", "sarif", "--stdin-filename", label, "-"],
        Some(source.as_bytes()),
    );
    let mut buffer_report = report(&stdin_json, 1);
    let mut file_report = report(&file_json, 1);
    buffer_report.as_object_mut().unwrap().remove("stats");
    file_report.as_object_mut().unwrap().remove("stats");
    assert_eq!(buffer_report, file_report);
    assert_eq!(buffer_report["path"], label);
    assert_eq!(buffer_report["complete"], true);

    let offset = source.find("\"bad\"").unwrap();
    let line_start = source.find('\n').unwrap() + 1;
    let column = source[line_start..offset].chars().count() + 1;
    let diagnostics = buffer_report["diagnostics"].as_array().unwrap();
    let [finding] = diagnostics.as_slice() else {
        panic!("{buffer_report}")
    };
    assert_eq!(finding["code"], "PNX2322");
    assert_eq!(
        finding["span"]["start"],
        json!({"line":2,"column":column,"offset":offset})
    );
    assert_eq!(
        finding["span"]["end"],
        json!({"line":2,"column":column + 5,"offset":offset + 5})
    );

    let sarif = report(&stdin_sarif, 1);
    assert_eq!(sarif, report(&file_sarif, 1));
    let run = &sarif["runs"][0];
    assert_eq!(run["columnKind"], "unicodeCodePoints");
    let location = &run["results"][0]["locations"][0]["physicalLocation"];
    assert_eq!(
        location["artifactLocation"],
        json!({
            "uri":"src/demo%20%23%C3%A9%25.cljc", "uriBaseId":"%SRCROOT%"
        })
    );
    assert_eq!(
        location["region"],
        json!({
            "startLine":2, "startColumn":column, "endLine":2, "endColumn":column + 5
        })
    );
    assert_eq!(fs::read_to_string(path).unwrap(), on_disk);
}

#[test]
fn checks_unannotated_bodies_without_traversing_explicit_config_source_roots() {
    let project = Project::new("unannotated");
    fs::write(
        project.0.join("config.edn"),
        r#"{:paths ["does-not-exist"]}"#,
    )
    .unwrap();
    let label = "missing-src/checkme.clj";
    let source = b"(ns checkme)\n(defn check-me [] (inc \"bad\"))";
    let args = [
        "--config",
        "config.edn",
        "--allow-incomplete",
        "--json",
        "--stdin-filename",
        label,
        "-",
    ];
    let default = report(&project.check(&args, Some(source)), 0);
    let findings = default["diagnostics"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{default}");
    assert_eq!(findings[0]["code"], "PNX9002");
    let full = project.check(
        &[&["--check-unannotated"][..], &args].concat(),
        Some(source),
    );
    let full = report(&full, 1);
    assert_eq!(full["path"], label);
    assert!(
        full["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["code"] == "PNX2322"),
        "{full}"
    );
    assert!(!project.0.join(label).exists());
}

#[test]
fn rejects_stdin_label_collisions_before_reading_declared_support_files() {
    let project = Project::new("support-collisions");
    let label = "virtual.clj";
    let path = project.0.join(label);
    let on_disk = [0xff];
    fs::write(&path, on_disk).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(label, project.0.join("linked.clj")).unwrap();

    for (field, support) in [
        ("dependency-sources", "./virtual.clj"),
        ("dependency-sources", "."),
        ("externs", "./virtual.clj"),
        ("dependency-externs", "./virtual.clj"),
        #[cfg(unix)]
        ("dependency-sources", "linked.clj"),
    ] {
        fs::write(
            project.0.join("cfg.edn"),
            format!("{{:{field} [\"{support}\"]}}"),
        )
        .unwrap();
        let output = project.check(
            &["--config", "cfg.edn", "--stdin-filename", label, "-"],
            Some(b"(ns checkme)"),
        );
        assert_eq!(output.status.code(), Some(2), "{field}: {output:?}");
        assert!(output.stdout.is_empty(), "{field}: {output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("stdin filename conflicts"),
            "{field}: {error}"
        );
        assert!(!error.contains("UTF-8"), "{field}: {error}");
    }
    assert_eq!(fs::read(path).unwrap(), on_disk);
}

#[test]
fn rejects_stdin_without_one_supported_virtual_filename() {
    let project = Project::new("usage");
    let cases: &[(&[&str], &str)] = &[
        (&["-"], "--stdin-filename"),
        (
            &["--stdin-filename", "label.clj", "disk.clj"],
            "--stdin-filename",
        ),
        (&["--stdin-filename", "label.clj", "-", "disk.clj"], "stdin"),
        (&["--stdin-filename", "label.clj", "-", "-"], "stdin"),
        (&["--stdin-filename", "label.cljs", "-"], ".clj"),
        (&["--stdin-filename", "label.edn", "-"], ".clj"),
    ];
    for (args, expected) in cases {
        let output = project.check(args, Some(b"(ns checkme)"));
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{args:?}: {error}");
    }
}

#[test]
fn requires_utf8_and_limits_stdin_to_four_mebibytes() {
    let project = Project::new("limits");
    let args = ["--json", "--stdin-filename", "virtual.clj", "-"];
    let mut max = b"(ns checkme)\n".to_vec();
    max.resize(4 * 1024 * 1024, b' ');
    assert_eq!(
        report(&project.check(&args, Some(&max)), 0)["complete"],
        true
    );
    max.push(b' ');

    for (source, expected) in [(&b"(ns checkme)\n;\xff"[..], "UTF-8"), (&max[..], "4 MiB")] {
        let output = project.check(&args, Some(source));
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("virtual.clj") && error.contains(expected),
            "{error}"
        );
    }
}
