use std::fs;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("parenox-fmt-stdin-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn fmt(&self, args: &[&str], source: Option<&[u8]>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_parenox"));
        command.current_dir(&self.0).arg("fmt").args(args);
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

fn formatted(output: &Output, expected: &str) {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(output.stdout, expected.as_bytes());
}

#[test]
fn formats_cljc_from_stdin_like_a_file_without_reading_or_writing_the_label() {
    let project = Project::new("parity");
    let label = "src/example é.cljc";
    let path = project.0.join(label);
    let source = concat!(
        ";; keep 🦊\r\n",
        "#_ (discard   \"two  spaces\")\r\n",
        "#?(:clj  (str  \"🙂  fox\") :cljs #js {:a  1})",
    );
    let expected = concat!(
        ";; keep 🦊\r\n",
        "#_ (discard   \"two  spaces\")\r\n",
        "#?(:clj (str \"🙂  fox\") :cljs #js {:a 1})\r\n",
    );
    fs::create_dir(project.0.join("src")).unwrap();
    fs::write(&path, source).unwrap();
    formatted(&project.fmt(&[label], None), expected);

    let on_disk = ";; different bytes on disk\r\n";
    fs::write(&path, on_disk).unwrap();
    let input = project.fmt(&["--stdin-filename", label, "-"], Some(source.as_bytes()));
    formatted(&input, expected);
    assert_eq!(fs::read_to_string(path).unwrap(), on_disk);
}

#[test]
fn applies_default_and_explicit_format_configs_and_checks_without_output() {
    let project = Project::new("config");
    fs::write(
        project.0.join("parenox.edn"),
        r#"{:paths ["missing-root"]
            :format {:indent-width 4 :insert-final-newline? false :indent-rules {lab/wrap :block}}}"#,
    )
    .unwrap();
    fs::write(
        project.0.join("alternate.edn"),
        r#"{:format {:indent-width 3 :indent-rules {lab/wrap :block}}}"#,
    )
    .unwrap();
    let label = "not-on-disk/example.cljs";
    let args = ["--stdin-filename", label, "-"];
    let source = b"(lab/wrap #js {:a  1}\n(str  :hello))";
    let expected = "(lab/wrap #js {:a 1}\n    (str :hello))";
    formatted(&project.fmt(&args, Some(source)), expected);
    let explicit = project.fmt(
        &["--config", "alternate.edn", "--stdin-filename", label, "-"],
        Some(source),
    );
    formatted(&explicit, "(lab/wrap #js {:a 1}\n   (str :hello))\n");

    let args = ["--check", "--stdin-filename", label, "-"];
    let dirty = project.fmt(&args, Some(source));
    assert_eq!(dirty.status.code(), Some(1), "{dirty:?}");
    assert!(dirty.stdout.is_empty(), "{dirty:?}");
    assert!(
        String::from_utf8_lossy(&dirty.stderr).contains(&format!("{label}: would reformat")),
        "{dirty:?}"
    );
    let clean = project.fmt(&args, Some(expected.as_bytes()));
    formatted(&clean, "");
    assert!(!project.0.join(label).exists());
}

#[test]
fn formats_a_virtual_parenox_edn_without_using_it_as_config() {
    let project = Project::new("config-buffer");
    let label = "./parenox.edn";
    let path = project.0.join(label);
    let stale = "{:format {:indent-width 0}}";
    fs::write(&path, stale).unwrap();
    let source = b" {:paths  [\"src\"]} ";

    let preview = project.fmt(&["--stdin-filename", label, "-"], Some(source));
    formatted(&preview, "{:paths [\"src\"]}\n");

    let explicit = project.fmt(
        &["--config", "parenox.edn", "--stdin-filename", label, "-"],
        Some(source),
    );
    assert_eq!(explicit.status.code(), Some(2), "{explicit:?}");
    assert!(explicit.stdout.is_empty(), "{explicit:?}");
    let error = String::from_utf8_lossy(&explicit.stderr);
    assert!(
        error.contains("stdin filename conflicts with --config"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), stale);
}

#[test]
fn validates_the_stdin_dialect_and_rejects_writes_and_extra_inputs() {
    let project = Project::new("invalid");
    let label = "target.edn";
    let path = project.0.join(label);
    let on_disk = "{:existing  :untouched}\r\n";
    fs::write(&path, on_disk).unwrap();
    let input = project.fmt(&["--stdin-filename", label, "-"], Some(on_disk.as_bytes()));
    formatted(&input, "{:existing :untouched}\r\n");

    let conditional = b";; only allowed in Clojure source\r\n#?(:clj 1 :cljs 2)";
    let invalid = project.fmt(&["--stdin-filename", label, "-"], Some(conditional));
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert!(invalid.stdout.is_empty(), "{invalid:?}");
    let error = String::from_utf8_lossy(&invalid.stderr);
    assert!(error.contains("target.edn:2:1"), "{error}");
    formatted(
        &project.fmt(&["--stdin-filename", "label.clj", "-"], Some(conditional)),
        ";; only allowed in Clojure source\r\n#?(:clj 1 :cljs 2)\r\n",
    );

    let rejected: &[(&[&str], &str)] = &[
        (&["-"], "--stdin-filename"),
        (&["--stdin-filename", label, label], "--stdin-filename"),
        (&["--stdin-filename", label, "-", label], "stdin"),
        (&["--stdin-filename", "label.txt", "-"], ".edn"),
        (&["--write", "--stdin-filename", label, "-"], "--write"),
    ];
    for (args, expected) in rejected {
        let output = project.fmt(args, Some(b"{:new :unexpected}"));
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{args:?}: {error}");
    }
    assert_eq!(fs::read_to_string(path).unwrap(), on_disk);
}

#[test]
fn rejects_invalid_utf8_and_input_over_four_mebibytes() {
    let project = Project::new("limits");
    let args = ["--stdin-filename", "virtual.edn", "-"];
    let mut at_limit = b"[1  2]\n".to_vec();
    at_limit.resize(4 * 1024 * 1024, b' ');
    formatted(&project.fmt(&args, Some(&at_limit)), "[1 2]\n");
    at_limit.push(b' ');

    for (source, expected) in [(&b"[1  2]\n;\xff"[..], "UTF-8"), (&at_limit[..], "4 MiB")] {
        let output = project.fmt(&args, Some(source));
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("virtual.edn") && error.contains(expected),
            "{error}"
        );
    }
}
