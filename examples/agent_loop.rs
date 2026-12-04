//! Clinic edit scenario and checker benchmarks over an in-process session.
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use clap::Parser;
use parenox::{ProjectReport, Session, Source, Stats};
use serde_json::{Value, json};

#[path = "support/java_arrays.rs"]
mod java_arrays;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Snapshot {
    path: String,
    source: String,
}

impl Snapshot {
    fn new(path: impl Into<String>, source: String) -> Self {
        Self {
            path: path.into(),
            source,
        }
    }

    fn as_source(&self) -> Source<'_> {
        Source {
            path: &self.path,
            source: &self.source,
        }
    }
}

fn check_project(session: &mut Session, files: &[Snapshot], externs: &[Snapshot]) -> ProjectReport {
    let files: Vec<_> = files.iter().map(Snapshot::as_source).collect();
    let externs: Vec<_> = externs.iter().map(Snapshot::as_source).collect();
    session.check_project_with_externs(&files, &externs)
}

fn summarize(mut samples: Vec<f64>) -> Value {
    samples.sort_unstable_by(f64::total_cmp);
    let n = samples.len();
    let round = |value: f64| (value * 10.0).round() / 10.0;
    json!({
        "p50_us": round((samples[(n - 1) / 2] + samples[n / 2]) / 2.0),
        "p95_us": round(samples[(n * 95).div_ceil(100) - 1]),
        "max_us": round(samples[n - 1]),
    })
}

struct ClinicOptions<'a> {
    project: &'a str,
    iterations: usize,
    extra_externs: usize,
    extra_extern_files: usize,
    shifted_functions: usize,
    extra_consumers: usize,
}

fn clinic(root: &Path, options: ClinicOptions<'_>) -> Result<Value> {
    let ClinicOptions {
        project,
        iterations,
        extra_externs,
        extra_extern_files,
        shifted_functions,
        extra_consumers,
    } = options;
    let total_functions = 3 + shifted_functions + extra_consumers;
    let mut files: Vec<_> = ["http.clj", "model.clj", "service.clj", "store.clj"]
        .into_iter()
        .map(|name| {
            let path = Path::new(project).join(name);
            let mut source = fs::read_to_string(root.join(&path))?;
            if name == "service.clj" {
                for index in 0..shifted_functions {
                    writeln!(source,
                        "\n(defn bench-label-{index} {{:t/sig '[::model/patient :-> string?]}} [p]\n  (str/upper-case (or (:name p) \"Unnamed\")))")?;
                }
                if extra_consumers > 0 {
                    writeln!(source, "\n(def bench-unused :cold)")?;
                }
            }
            if name == "http.clj" {
                for index in 0..extra_consumers {
                    writeln!(source,
                        "\n(defn bench-view-{index} {{:t/sig '[::model/patient :-> string?]}} [p]\n  (service/display-name p))")?;
                }
            }
            Ok(Snapshot::new(path.to_string_lossy(), source))
        })
        .collect::<Result<_>>()?;
    let extern_path = Path::new(project).join("externs.edn");
    let mut original_externs = fs::read_to_string(root.join(&extern_path))?;
    let mut extras = Vec::new();
    if extra_extern_files == 0 {
        if extra_externs > 0 {
            let original = original_externs
                .trim_end()
                .strip_suffix('}')
                .ok_or("Expected an extern EDN map")?;
            original_externs.truncate(original.len());
            generate_externs(std::slice::from_mut(&mut original_externs), extra_externs)?;
        }
    } else {
        extras.resize(extra_extern_files, "{\n".to_owned());
        generate_externs(&mut extras, extra_externs)?;
    }
    let mut externs = vec![Snapshot::new(
        extern_path.to_string_lossy(),
        original_externs,
    )];
    externs.extend(extras.into_iter().enumerate().map(|(index, source)| {
        Snapshot::new(format!("{project}/bench-externs-{index}.edn"), source)
    }));

    let mut session = Session::default();
    let initial = check_project(&mut session, &files, &externs);
    let errors: Vec<_> = initial
        .files
        .iter()
        .flat_map(|file| {
            file.diagnostics.iter().map(move |d| {
                json!({
                    "file": file.path, "line": d.span.start.line(),
                    "code": d.code, "message": d.message,
                })
            })
        })
        .collect();
    assert_eq!(errors.len(), 3, "{initial:?}");
    assert!(initial.complete, "{initial:?}");
    for file in &mut files {
        file.source = file
            .source
            .replace(
                "(str/upper-case (:name patient))",
                "(str/upper-case (or (:name patient) \"Unknown\"))",
            )
            .replace("(store/find-patient 42)", "(store/find-patient id)")
            .replace("(str/starts-with? 42", "(str/starts-with? id");
    }
    let fixed = check_project(&mut session, &files, &externs);
    assert!(fixed.ok, "{fixed:?}");
    assert!(
        (2..total_functions).contains(&fixed.stats.checked_functions),
        "{fixed:?}"
    );
    let service = files
        .iter()
        .position(|file| file.path.ends_with("service.clj"))
        .unwrap();
    let mut warm_times = Vec::with_capacity(iterations);
    let mut edit_times = Vec::with_capacity(iterations);
    let mut edited = Stats::default();
    for index in 0..iterations {
        let warm = check_project(&mut session, &files, &externs);
        assert!(warm.ok, "{warm:?}");
        assert_eq!(warm.stats.checked_functions, 0, "{warm:?}");
        assert_eq!(warm.stats.reused_functions, total_functions, "{warm:?}");
        assert_eq!(warm.stats.parsed_files, 0, "{warm:?}");
        warm_times.push(warm.stats.elapsed_us as f64);
        let (before, after) = if extra_consumers == 0 {
            ("Unknown", "Anonymous")
        } else {
            ("bench-unused :cold", "bench-unused :hot")
        };
        let (old, new) = if index % 2 == 0 {
            (before, after)
        } else {
            (after, before)
        };
        files[service].source = files[service].source.replace(old, new);
        let report = check_project(&mut session, &files, &externs);
        assert!(report.ok, "{report:?}");
        let checks = report.stats.checked_functions;
        let expected_checks = if extra_consumers == 0 {
            1..=1 + shifted_functions
        } else {
            0..=2 + shifted_functions + extra_consumers
        };
        assert!(expected_checks.contains(&checks), "{report:?}");
        assert_eq!(report.stats.parsed_files, 1, "{report:?}");
        assert_eq!(
            report.stats.reused_functions,
            total_functions - checks,
            "{report:?}"
        );
        edit_times.push(report.stats.elapsed_us as f64);
        edited = report.stats;
    }
    files[service].source = files[service].source.replacen(
        "'[::model/patient :-> string?]",
        "'[::model/patient :-> number?]",
        1,
    );
    let changed = check_project(&mut session, &files, &externs);
    assert!(!changed.ok, "{changed:?}");
    assert!(
        (2 + extra_consumers..total_functions).contains(&changed.stats.checked_functions),
        "{changed:?}"
    );
    assert!(
        changed
            .files
            .iter()
            .any(|f| !f.ok && f.path.ends_with("http.clj")),
        "{changed:?}"
    );
    let mut report = json!({
        "scenario": "clinic: 4 namespaces + declared library contracts",
        "extra_externs": extra_externs,
        "extra_extern_files": extra_extern_files,
        "shifted_functions": shifted_functions,
        "extra_consumers": extra_consumers,
        "iterations": iterations, "initial_errors": errors,
        "first_check_us": initial.stats.elapsed_us, "fix_check_us": fixed.stats.elapsed_us,
        "after_fix": fixed.stats,
        "warm_check": summarize(warm_times),
        "signature_change": {"check_us": changed.stats.elapsed_us, "stats": changed.stats},
        "scope": "Release Session check time in memory. No process startup, source file I/O or JSON transport.",
    });
    let edit = if extra_consumers == 0 {
        "body_edit"
    } else {
        "unused_export_edit"
    };
    report[format!("{edit}_check")] = summarize(edit_times);
    report[edit] = json!(edited);
    if extra_extern_files > 0 {
        externs[1].source = externs[1].source.replacen(":-> string?", ":-> number?", 1);
        let updated = check_project(&mut session, &files, &externs);
        assert_eq!(updated.stats.parsed_files, 1, "{updated:?}");
        assert_eq!(updated.stats.checked_functions, 0, "{updated:?}");
        assert_eq!(
            updated.stats.reused_functions, total_functions,
            "{updated:?}"
        );
        report["unused_extern_edit"] = json!({
            "check_us": updated.stats.elapsed_us, "stats": updated.stats
        });
    }
    Ok(report)
}

fn generate_externs(parts: &mut [String], count: usize) -> Result<()> {
    for index in 0..count {
        let target = index % parts.len();
        writeln!(
            parts[target],
            " bench.library/operation-{index} [(clojure.spec.alpha/nilable :clinic.model/patient) :-> string?]"
        )?;
    }
    for part in parts {
        part.push('}');
    }
    Ok(())
}

fn synthetic(root: &Path, binary: &Path, iterations: usize, functions: usize) -> Result<Value> {
    let mut session = Session::default();
    let bad = "(ns demo (:require [clojure.spec.alpha :as s] [clojure.string :as str]))\n\
               (defn label {:t/sig '[(s/nilable string?) :-> string?]} [name] (str/upper-case name))";
    let report = session.check("edit.clj", bad);
    assert!(!report.ok, "{report:?}");
    assert!(report.complete, "{report:?}");
    assert_eq!(report.diagnostics[0].code, "PNX2322", "{report:?}");
    let fixed = bad.replace(
        "(str/upper-case name)",
        "(str/upper-case (or name \"Unknown\"))",
    );
    let report = session.check("edit.clj", &fixed);
    assert!(report.ok, "{report:?}");
    assert_eq!(report.stats.checked_functions, 1, "{report:?}");
    let report = session.check("edit.clj", &fixed);
    assert!(report.ok, "{report:?}");
    assert_eq!(report.stats.reused_functions, 1, "{report:?}");

    let small = fs::read_to_string(root.join("examples/good.clj"))?;
    let report = session.check("small.clj", &small);
    assert!(report.ok, "{report:?}");
    let small_first = report.stats.elapsed_us;
    let mut small_times = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let report = session.check("small.clj", &small);
        assert!(report.ok, "{report:?}");
        assert_eq!(report.stats.reused_functions, 4, "{report:?}");
        small_times.push(report.stats.elapsed_us as f64);
    }
    let mut large = String::from("(ns generated)\n");
    for index in 0..functions {
        large.push_str(&format!(
            "(defn f{index} {{:t/sig '[number? :-> number?]}} [x] (+ x 1))\n"
        ));
    }
    let report = session.check("large.clj", &large);
    assert!(report.ok, "{report:?}");
    let large_first = report.stats.elapsed_us;
    assert_eq!(report.stats.checked_functions, functions, "{report:?}");
    let mut warm_times = Vec::with_capacity(iterations);
    let mut edit_times = Vec::with_capacity(iterations);
    for index in 0..iterations {
        let report = session.check("large.clj", &large);
        assert!(report.ok, "{report:?}");
        assert_eq!(report.stats.reused_functions, functions, "{report:?}");
        warm_times.push(report.stats.elapsed_us as f64);
        // A same-width edit in the last body preserves all other source ranges.
        let position = large.rfind("(+ x ").unwrap() + "(+ x ".len();
        large.replace_range(
            position..position + 1,
            if index % 2 == 0 { "2" } else { "1" },
        );
        let report = session.check("large.clj", &large);
        assert!(report.ok, "{report:?}");
        assert_eq!(report.stats.checked_functions, 1, "{report:?}");
        assert_eq!(report.stats.reused_functions, functions - 1, "{report:?}");
        edit_times.push(report.stats.elapsed_us as f64);
    }
    let mut cold_times = Vec::new();
    for _ in 0..iterations.min(30) {
        let started = Instant::now();
        let output = Command::new(binary)
            .args(["check", "examples/good.clj", "--json"])
            .current_dir(root)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["ok"], true, "{report}");
        cold_times.push(started.elapsed().as_secs_f64() * 1_000_000.0);
    }
    Ok(json!({
        "iterations": iterations, "agent_edit_fix_recheck": "passed",
        "small_file": {"bytes": small.len(), "functions": 4, "first_check_us": small_first,
            "warm_check": summarize(small_times)},
        "generated_file": {"bytes": large.len(), "functions": functions,
            "first_check_us": large_first, "warm_check": summarize(warm_times),
            "single_body_edit_check": summarize(edit_times)},
        "fresh_cli_process": {"iterations": iterations.min(30), "timings": summarize(cold_times)},
        "scope": "Synthetic single-file Session checks in memory. Fresh CLI timings separately include startup and file I/O.",
    }))
}

fn wide_project(iterations: usize, functions: usize, consumers: usize) -> Result<Value> {
    const CALLS_PER_CONSUMER: usize = 64;

    let mut provider = String::from("(ns bench.provider)\n");
    for index in 0..functions {
        writeln!(
            provider,
            "(defn f{index} {{:t/sig '[number? :-> number?]}} [n] n)"
        )?;
    }
    let mut files = vec![Snapshot::new("provider.clj", provider)];
    for index in 0..consumers {
        let mut consumer = format!(
            "(ns bench.consumer-{index} (:require [bench.provider :as p]))\n(defn run []\n"
        );
        for call in 0..CALLS_PER_CONSUMER {
            let target = (index * CALLS_PER_CONSUMER + call) % functions;
            writeln!(consumer, "  (p/f{target} 1)")?;
        }
        consumer.push_str("  (p/f0))\n");
        files.push(Snapshot::new(format!("consumer_{index}.clj"), consumer));
    }
    let check_findings = |report: &ProjectReport, expected: usize| {
        let findings: Vec<_> = report
            .files
            .iter()
            .flat_map(|file| &file.diagnostics)
            .filter(|finding| finding.severity == "error")
            .collect();
        assert_eq!(findings.len(), expected, "{findings:?}");
        assert!(findings.iter().all(|finding| finding.code == "PNX2554"));
        assert!(!report.complete);
    };
    let mut cold_times = Vec::new();
    for _ in 0..iterations.min(30) {
        let report = check_project(&mut Session::default(), &files, &[]);
        check_findings(&report, consumers);
        assert_eq!(report.stats.checked_functions, functions);
        cold_times.push(report.stats.elapsed_us as f64);
    }
    let mut session = Session::default();
    let report = check_project(&mut session, &files, &[]);
    check_findings(&report, consumers);
    let mut warm_times = Vec::with_capacity(iterations);
    let mut edit_times = Vec::with_capacity(iterations);
    let bad = files[1].source.clone();
    let fixed = bad.replace("(p/f0))", "(p/f0 1))");
    for index in 0..iterations {
        let report = check_project(&mut session, &files, &[]);
        check_findings(&report, consumers - index % 2);
        assert_eq!(report.stats.parsed_files, 0);
        assert_eq!(report.stats.reused_functions, functions);
        warm_times.push(report.stats.elapsed_us as f64);

        files[1]
            .source
            .clone_from(if index % 2 == 0 { &fixed } else { &bad });
        let report = check_project(&mut session, &files, &[]);
        check_findings(&report, consumers - (index + 1) % 2);
        assert_eq!(report.stats.parsed_files, 1);
        assert_eq!(report.stats.reused_functions, functions);
        edit_times.push(report.stats.elapsed_us as f64);
    }
    Ok(json!({
        "scenario": "Generated shared provider with unannotated consumers",
        "sources": consumers + 1,
        "provider_functions": functions,
        "calls": consumers * (CALLS_PER_CONSUMER + 1),
        "iterations": iterations,
        "cold_check": {"iterations": cold_times.len(), "timings": summarize(cold_times)},
        "warm_check": summarize(warm_times),
        "single_consumer_edit_check": summarize(edit_times),
        "scope": "Release Session check time. No disk source I/O or JSON transport.",
    }))
}

#[derive(Clone, Copy)]
enum JavaWorkload {
    Fixed,
    Overloads,
    Constructors,
    Values,
    Chains,
    Fields,
    Descriptors,
    DescriptorLocals,
    DescriptorLoops,
    DescriptorBranches,
    DescriptorArrays,
}

fn java_project(iterations: usize, functions: usize, workload: JavaWorkload) -> Result<Value> {
    let file_count = if matches!(
        workload,
        JavaWorkload::Descriptors
            | JavaWorkload::DescriptorLocals
            | JavaWorkload::DescriptorLoops
            | JavaWorkload::DescriptorBranches
            | JavaWorkload::DescriptorArrays
    ) {
        java_arrays::FILE_COUNT
    } else {
        128
    };
    let mut files = (0..file_count)
        .map(|index| {
            let mut source = format!("(ns calls-{index}");
            if matches!(workload, JavaWorkload::Fixed) {
                source.push_str(" (:import [java.time LocalDate])");
            } else if matches!(workload, JavaWorkload::Chains) {
                source.push_str(" (:import [java.io File])");
            } else if matches!(workload, JavaWorkload::Fields) {
                source.push_str(" (:import [java.awt Point])");
            } else if matches!(workload, JavaWorkload::Descriptors | JavaWorkload::DescriptorLocals) {
                source.push_str(" (:import [java.awt Point] [java.util Arrays] [java.nio.charset Charset])");
            }
            source.push_str(")\n");
            match workload {
              JavaWorkload::DescriptorArrays => java_arrays::write_functions(&mut source, index, functions, true),
              JavaWorkload::DescriptorBranches => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[boolean? :-> int?]} [flag] (Math/abs (if flag Integer/MAX_VALUE (Integer/parseInt \"17\"))))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let (domain, body) = match function % 6 {
                        0 => ("int?", "(Math/abs (if flag Integer/MAX_VALUE (Integer/parseInt \"-4\")))"),
                        1 => ("number?", "(Math/abs (if flag (Double/parseDouble \"-2.25\") Double/MAX_VALUE))"),
                        2 => ("string?", "(String. (if flag (.toCharArray \"abc\") (.toCharArray \"def\")))"),
                        3 => ("t/any", "(String/valueOf (if flag (.toCharArray \"abc\") nil))"),
                        4 => ("int?", "(Math/abs (do (identity :marker) Integer/MAX_VALUE))"),
                        _ => ("int?", "(let [n (if flag (Integer/parseInt \"-4\") Integer/MAX_VALUE)] (Math/abs n))"),
                    };
                    writeln!(source, "(defn call-{function} {{:t/sig '[boolean? :-> {domain}]}} [flag] {body})")?;
                }
              }
              JavaWorkload::DescriptorLoops => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[:-> int?]} [] (loop [n Integer/MAX_VALUE again true] (if again (recur n false) (Math/abs n))))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let (domain, body) = match function % 5 {
                        0 => ("int?", "(loop [n Integer/MAX_VALUE again true] (if again (recur n false) (Math/abs n)))"),
                        1 => ("int?", "(loop [n (Integer/parseInt \"-7\") alias n again true] (if again (recur (inc n) alias false) (Math/abs alias)))"),
                        2 => ("number?", "(loop [x Float/MAX_VALUE again true] (if again (recur x false) (Math/abs x)))"),
                        3 => ("number?", "(loop* [x (Float/parseFloat \"1.25\") again true] (if again (recur (dec x) false) (Math/abs x)))"),
                        _ => ("string?", "(loop [chars (.toCharArray \"abc\") again true] (if again (recur chars false) (String. chars)))"),
                    };
                    writeln!(source, "(defn call-{function} {{:t/sig '[:-> {domain}]}} [] {body})")?;
                }
              }
              JavaWorkload::DescriptorLocals => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[:-> int?]} [] (let [n Integer/MAX_VALUE y n] (Math/abs y)))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let (domain, body) = match function % 5 {
                        0 => ("t/any", "(let [n Integer/MAX_VALUE alias n] (String/valueOf alias))"),
                        1 => ("t/any", "(let [n (Integer/numberOfLeadingZeros (int 5)) y (Math/abs n)] (String/valueOf y))"),
                        2 => ("string?", "(let* [a (.toCharArray \"abc\") b a n (Integer/parseInt \"2\") copy (Arrays/copyOf b n)] (String. copy))"),
                        3 => ("t/any", "(let [c (Charset/defaultCharset) cs c] (String/valueOf cs))"),
                        _ => ("t/any", "(let [point (Point. 1 2) x (.-x point)] (String/valueOf x))"),
                    };
                    writeln!(source, "(defn call-{function} {{:t/sig '[:-> {domain}]}} [] {body})")?;
                }
              }
              JavaWorkload::Descriptors => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[:-> int?]} [] (Math/abs Integer/MAX_VALUE))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let (domain, body) = match function % 5 {
                        0 => ("t/any", "(String/valueOf Integer/MAX_VALUE)"),
                        1 => ("t/any", "(String/valueOf (Math/abs (Integer/numberOfLeadingZeros (int 5))))"),
                        2 => ("string?", "(String. (Arrays/copyOf (.toCharArray \"abc\") (int 2)))"),
                        3 => ("t/any", "(String/valueOf (Charset/defaultCharset))"),
                        _ => ("t/any", "(String/valueOf (.-x (Point. 1 2)))"),
                    };
                    writeln!(source, "(defn call-{function} {{:t/sig '[:-> {domain}]}} [] {body})")?;
                }
              }
              JavaWorkload::Fields => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[:-> int?]} [] Integer/MAX_VALUE)\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let body = if function % 2 == 0 { "Integer/MAX_VALUE" } else { "(.-x (Point. 1 2))" };
                    writeln!(source, "(defn call-{function} {{:t/sig '[:-> int?]}} [] {body})")?;
                }
              }
              JavaWorkload::Chains => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[:-> t/any]} [] (let [f (File. \"alpha.txt\")] (.getName f)))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let body = match function % 3 {
                        0 => "(.getName (File. \"a.txt\"))",
                        1 => "(let [f (File. \"a.txt\")] (.isAbsolute f))",
                        _ => "(when-some [path (.toPath (File. \"a.txt\"))] (.isAbsolute path))",
                    };
                    writeln!(source, "(defn call-{function} {{:t/sig '[:-> t/any]}} [] {body})")?;
                }
              }
              JavaWorkload::Values => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[:-> t/any]} [] (let [n ^[] String/.length] (n \"abc\")))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let body = match function % 3 {
                        0 => "(mapv ^[] String/.length [\"a\" \"bc\"])",
                        1 => "(mapv ^[String] Integer/parseInt [\"1\" \"2\"])",
                        _ => "(let [make ^[String] String/new] (make \"v\"))",
                    };
                    writeln!(source, "(defn call-{function} {{:t/sig '[:-> t/any]}} [] {body})")?;
                }
              }
              JavaWorkload::Constructors => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[t/any :-> t/any]} [^StringBuilder b] (^[int ] StringBuilder/.append b 1))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let body = match function % 3 {
                        0 => "[] (StringBuilder. \"v\")",
                        1 => "[] (^[String] String/new \"v\")",
                        _ => "[^StringBuilder b] (^[int] StringBuilder/.append b 1)",
                    };
                    let domain = if function % 3 == 2 { "t/any " } else { "" };
                    writeln!(source, "(defn call-{function} {{:t/sig '[{domain}:-> t/any]}} {body})")?;
                }
              }
              JavaWorkload::Overloads => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[t/any :-> t/any]} [^StringBuilder b] (.append b (int 1)))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    if function % 2 == 0 {
                        writeln!(source, "(defn call-{function} {{:t/sig '[t/any :-> t/any]}} [^StringBuilder b] (.append b 1))")?;
                    } else {
                        writeln!(source, "(defn call-{function} {{:t/sig '[:-> t/any]}} [] (String/format \"%s\" (object-array [\"v\"])))")?;
                    }
                }
              }
              JavaWorkload::Fixed => {
                if index == 0 {
                    source.push_str("(defn advance {:t/sig '[t/any :-> t/any]} [^LocalDate d] (.plusDays d 1234))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    writeln!(source, "(defn year-{function} {{:t/sig '[t/any :-> int?]}} [^LocalDate d] (.getYear d))")?;
                }
              }
            }
            Ok(Snapshot::new(format!("calls_{index}.clj"), source))
        })
        .collect::<Result<Vec<_>>>()?;
    let count = functions + 1;
    let mut cold = Vec::new();
    for _ in 0..iterations.min(30) {
        let report = check_project(&mut Session::default(), &files, &[]);
        assert_eq!(report.stats.checked_functions, count);
        cold.push(report.stats.elapsed_us as f64);
    }
    let mut session = Session::default();
    let report = check_project(&mut session, &files, &[]);
    let initial_diagnostics: usize = report.files.iter().map(|file| file.diagnostics.len()).sum();
    let good = files[0].source.clone();
    let edited = match workload {
        JavaWorkload::DescriptorArrays => good.replacen("[-5]", "[-7]", 1),
        JavaWorkload::Fields
        | JavaWorkload::Descriptors
        | JavaWorkload::DescriptorLocals
        | JavaWorkload::DescriptorLoops
        | JavaWorkload::DescriptorBranches => {
            good.replacen("Integer/MAX_VALUE", "Integer/MIN_VALUE", 1)
        }
        JavaWorkload::Chains => good.replace("\"alpha.txt\"", "\"omega.txt\""),
        JavaWorkload::Values => good.replace("\"abc\"", "\"def\""),
        JavaWorkload::Constructors => good.replace("^[int ]", "^[long]"),
        JavaWorkload::Overloads => good.replace("(int 1)", "\"first\""),
        JavaWorkload::Fixed => good.replace("1234", "\"22\""),
    };
    let mut warm = Vec::with_capacity(iterations);
    let mut edits = Vec::with_capacity(iterations);
    for index in 0..iterations {
        let report = check_project(&mut session, &files, &[]);
        assert_eq!(report.stats.reused_functions, count);
        warm.push(report.stats.elapsed_us as f64);
        files[0]
            .source
            .clone_from(if index % 2 == 0 { &edited } else { &good });
        let report = check_project(&mut session, &files, &[]);
        assert_eq!(report.stats.parsed_files, 1);
        assert_eq!(report.stats.checked_functions, 1);
        edits.push(report.stats.elapsed_us as f64);
    }
    Ok(json!({
        "scenario": match workload {
            JavaWorkload::DescriptorArrays => "Overloads selected from compiler-proven aget and alength results",
            JavaWorkload::DescriptorBranches => "Overloads selected from the result descriptor of if and do",
            JavaWorkload::DescriptorLoops => "Overloads selected from Java descriptors and widening through loop and recur",
            JavaWorkload::DescriptorLocals => "Overloads selected from Java descriptors carried through let and local aliases",
            JavaWorkload::Descriptors => "Overloads selected from exact Java field and return descriptors",
            JavaWorkload::Fields => "Repeated static and instance Java field reads",
            JavaWorkload::Chains => "Repeated Java constructor and method chains without hints",
            JavaWorkload::Values => "Repeated tagged Java methods and constructors as function values",
            JavaWorkload::Constructors => "Repeated Java constructors and explicit :param-tags",
            JavaWorkload::Overloads => "Repeated overloaded StringBuilder.append and varargs String.format",
            JavaWorkload::Fixed => "Repeated LocalDate calls from typed bodies",
        },
        "files": file_count,
        "calls": count,
        "iterations": iterations,
        "initial_diagnostics": initial_diagnostics,
        "cold": {"iterations": cold.len(), "timings": summarize(cold)},
        "warm": summarize(warm),
        "edit": summarize(edits),
        "scope": "Release Session check time; bytecode read at first use, no process startup or JSON transport.",
    }))
}

#[derive(Parser)]
#[command(about = "Measure Parenox edit and check scenarios")]
struct Options {
    /// Binary for the synthetic workload's cold CLI check.
    #[arg(long, value_name = "FILE")]
    binary: Option<PathBuf>,
    #[arg(long)]
    project: Option<String>,
    #[arg(long, value_name = "CONSUMERS", conflicts_with = "project")]
    wide_project: Option<usize>,
    #[arg(long, conflicts_with_all = ["project", "wide_project"])]
    java_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project"])]
    java_overload_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project"])]
    java_constructor_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project", "java_constructor_project"])]
    java_value_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project", "java_constructor_project", "java_value_project"])]
    java_chain_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project", "java_constructor_project", "java_value_project", "java_chain_project"])]
    java_field_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project", "java_constructor_project", "java_value_project", "java_chain_project", "java_field_project"])]
    java_descriptor_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project", "java_constructor_project", "java_value_project", "java_chain_project", "java_field_project", "java_descriptor_project"])]
    java_local_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project", "java_constructor_project", "java_value_project", "java_chain_project", "java_field_project", "java_descriptor_project", "java_local_project"])]
    java_loop_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project", "java_constructor_project", "java_value_project", "java_chain_project", "java_field_project", "java_descriptor_project", "java_local_project", "java_loop_project"])]
    java_branch_project: bool,
    #[arg(long, conflicts_with_all = ["project", "wide_project", "java_project", "java_overload_project", "java_constructor_project", "java_value_project", "java_chain_project", "java_field_project", "java_descriptor_project", "java_local_project", "java_loop_project", "java_branch_project"])]
    java_array_project: bool,
    #[arg(long, default_value_t = 100)]
    iterations: usize,
    #[arg(long, default_value_t = 1000)]
    functions: usize,
    #[arg(long, default_value_t = 0)]
    extra_externs: usize,
    #[arg(long, default_value_t = 0)]
    extra_extern_files: usize,
    #[arg(long, default_value_t = 0)]
    shifted_functions: usize,
    #[arg(long, default_value_t = 0)]
    extra_consumers: usize,
}

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Options {
        binary,
        project,
        wide_project: wide,
        java_project: java,
        java_overload_project: overloads,
        java_constructor_project: constructors,
        java_value_project: values,
        java_chain_project: chains,
        java_field_project: fields,
        java_descriptor_project: descriptors,
        java_local_project: descriptor_locals,
        java_loop_project: descriptor_loops,
        java_branch_project: descriptor_branches,
        java_array_project: descriptor_arrays,
        iterations,
        functions,
        extra_externs,
        extra_extern_files,
        shifted_functions,
        extra_consumers,
    } = Options::parse();
    if iterations == 0 || functions == 0 || wide == Some(0) {
        return Err("Iterations, functions and consumers must be positive".into());
    }
    if extra_extern_files > extra_externs {
        return Err("Extra extern files cannot exceed extra declarations".into());
    }
    if (extra_externs != 0 || shifted_functions != 0 || extra_consumers != 0) && project.is_none() {
        return Err("Project fixtures require --project".into());
    }
    let java_workload = [
        (java, JavaWorkload::Fixed),
        (overloads, JavaWorkload::Overloads),
        (constructors, JavaWorkload::Constructors),
        (values, JavaWorkload::Values),
        (chains, JavaWorkload::Chains),
        (fields, JavaWorkload::Fields),
        (descriptors, JavaWorkload::Descriptors),
        (descriptor_locals, JavaWorkload::DescriptorLocals),
        (descriptor_loops, JavaWorkload::DescriptorLoops),
        (descriptor_branches, JavaWorkload::DescriptorBranches),
        (descriptor_arrays, JavaWorkload::DescriptorArrays),
    ]
    .into_iter()
    .find_map(|(enabled, workload)| enabled.then_some(workload));
    if binary.is_some() && (java_workload.is_some() || wide.is_some() || project.is_some()) {
        return Err("--binary is only used for the synthetic workload's cold CLI check".into());
    }
    let mut report = if let Some(workload) = java_workload {
        java_project(iterations, functions, workload)?
    } else if let Some(consumers) = wide {
        wide_project(iterations, functions, consumers)?
    } else if let Some(project) = project {
        clinic(
            root,
            ClinicOptions {
                project: &project,
                iterations,
                extra_externs,
                extra_extern_files,
                shifted_functions,
                extra_consumers,
            },
        )?
    } else {
        let binary = root.join(binary.unwrap_or_else(|| PathBuf::from("target/release/parenox")));
        synthetic(root, &binary, iterations, functions)?
    };
    report["platform"] = json!({"os": std::env::consts::OS, "arch": std::env::consts::ARCH});
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
