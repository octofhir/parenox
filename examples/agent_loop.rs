//! End-to-end agent scenarios over the CLI's JSON Lines protocol.
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Instant;

use clap::{Parser, ValueEnum};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Agent {
    child: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
    sequence: u64,
}

impl Agent {
    fn start(binary: &Path, root: &Path) -> Result<Self> {
        let mut child = Command::new(binary)
            .arg("serve")
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        Ok(Self {
            input: BufWriter::new(child.stdin.take().unwrap()),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            sequence: 0,
        })
    }

    fn send(&mut self, payload: &mut Value) -> Result<(Value, f64)> {
        self.sequence += 1;
        payload["id"] = json!(self.sequence);
        let started = Instant::now();
        serde_json::to_writer(&mut self.input, payload)?;
        writeln!(self.input)?;
        self.input.flush()?;
        let mut line = String::new();
        if self.output.read_line(&mut line)? == 0 {
            return Err("Checker exited without a response".into());
        }
        let mut response: Value = serde_json::from_str(&line)?;
        let elapsed = started.elapsed().as_secs_f64() * 1_000_000.0;
        assert_eq!(response["id"], self.sequence, "{response}");
        assert!(response["result"].is_object(), "{response}");
        Ok((response["result"].take(), elapsed))
    }

    fn file(&mut self, path: &str, source: &str) -> Result<(Value, f64)> {
        self.send(&mut json!({"path": path, "source": source}))
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        // Reap the child on success, I/O failure and assertion panic alike.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ProjectTransport {
    Snapshot,
    Delta,
}

impl ProjectTransport {
    fn open(self, agent: &mut Agent, snapshot: &mut Value) -> Result<(Value, f64)> {
        if self == Self::Snapshot {
            return agent.send(snapshot);
        }
        snapshot["op"] = json!("open");
        let result = agent.send(snapshot);
        snapshot.as_object_mut().unwrap().remove("op");
        result
    }

    fn check(
        self,
        agent: &mut Agent,
        snapshot: &mut Value,
        changed: &[usize],
    ) -> Result<(Value, f64)> {
        match self {
            Self::Snapshot => agent.send(snapshot),
            Self::Delta => {
                let changes: Vec<_> = changed
                    .iter()
                    .map(|&index| &snapshot["files"][index])
                    .collect();
                agent.send(&mut json!({"op": "update", "changes": changes}))
            }
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Delta => "delta",
        }
    }
}

struct ClinicOptions<'a> {
    project: &'a str,
    iterations: usize,
    extra_externs: usize,
    extra_extern_files: usize,
    shifted_functions: usize,
    extra_consumers: usize,
    transport: ProjectTransport,
}

fn clinic(agent: &mut Agent, root: &Path, options: ClinicOptions<'_>) -> Result<Value> {
    let ClinicOptions {
        project,
        iterations,
        extra_externs,
        extra_extern_files,
        shifted_functions,
        extra_consumers,
        transport,
    } = options;
    let total_functions = 3 + shifted_functions + extra_consumers;
    let files: Vec<_> = ["http.clj", "model.clj", "service.clj", "store.clj"]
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
            Ok(json!({"path": path, "source": source}))
        })
        .collect::<Result<_>>()?;
    let extern_path = Path::new(project).join("externs.edn");
    let externs = fs::read_to_string(root.join(&extern_path))?;
    let externs = if extra_extern_files == 0 {
        let mut merged = externs;
        if extra_externs > 0 {
            let original = merged
                .trim_end()
                .strip_suffix('}')
                .ok_or("Expected an extern EDN map")?;
            merged.truncate(original.len());
            generate_externs(std::slice::from_mut(&mut merged), extra_externs)?;
        }
        json!({"path": extern_path, "source": merged})
    } else {
        let mut parts = vec!["{\n".to_owned(); extra_extern_files];
        generate_externs(&mut parts, extra_externs)?;
        let mut snapshots = vec![json!({"path": extern_path, "source": externs})];
        snapshots.extend(parts.into_iter().enumerate().map(|(index, source)| {
            json!({"path": format!("{project}/bench-externs-{index}.edn"), "source": source})
        }));
        json!(snapshots)
    };
    let mut payload = json!({"files": files, "externs": externs});
    let (initial, first_us) = transport.open(agent, &mut payload)?;
    let errors: Vec<_> = initial["files"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|file| {
            file["diagnostics"].as_array().unwrap().iter().map(|d| {
                json!({
                    "file": file["path"], "line": d["span"]["start"]["line"],
                    "code": d["code"], "message": d["message"],
                })
            })
        })
        .collect();
    assert_eq!(errors.len(), 3, "{initial}");
    assert_eq!(initial["complete"], true, "{initial}");
    let mut fixes = Vec::new();
    for (index, file) in payload["files"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        let source = file["source"].as_str().unwrap();
        let fixed = source
            .replace(
                "(str/upper-case (:name patient))",
                "(str/upper-case (or (:name patient) \"Unknown\"))",
            )
            .replace("(store/find-patient 42)", "(store/find-patient id)")
            .replace("(str/starts-with? 42", "(str/starts-with? id");
        if fixed != source {
            file["source"] = json!(fixed);
            fixes.push(index);
        }
    }
    let (fixed, fix_us) = transport.check(agent, &mut payload, &fixes)?;
    assert_eq!(fixed["ok"], true, "{fixed}");
    let checks = fixed["stats"]["checked_functions"].as_u64().unwrap() as usize;
    assert!((2..total_functions).contains(&checks), "{fixed}");
    let service = payload["files"]
        .as_array()
        .unwrap()
        .iter()
        .position(|f| f["path"].as_str().unwrap().ends_with("service.clj"))
        .unwrap();
    let mut warm_times = Vec::with_capacity(iterations);
    let mut edit_times = Vec::with_capacity(iterations);
    let mut edited = Value::Null;
    for index in 0..iterations {
        let (warm, elapsed) = transport.check(agent, &mut payload, &[])?;
        assert_eq!(warm["ok"], true, "{warm}");
        assert_eq!(warm["stats"]["checked_functions"], 0, "{warm}");
        assert_eq!(warm["stats"]["reused_functions"], total_functions, "{warm}");
        assert_eq!(warm["stats"]["parsed_files"], 0, "{warm}");
        warm_times.push(elapsed);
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
        let source = &mut payload["files"][service]["source"];
        *source = json!(source.as_str().unwrap().replace(old, new));
        let (report, elapsed) = transport.check(agent, &mut payload, &[service])?;
        assert_eq!(report["ok"], true, "{report}");
        let checks = report["stats"]["checked_functions"].as_u64().unwrap() as usize;
        let expected_checks = if extra_consumers == 0 {
            1..=1 + shifted_functions
        } else {
            0..=2 + shifted_functions + extra_consumers
        };
        assert!(expected_checks.contains(&checks), "{report}");
        assert_eq!(report["stats"]["parsed_files"], 1, "{report}");
        assert_eq!(
            report["stats"]["reused_functions"],
            total_functions - checks,
            "{report}"
        );
        edit_times.push(elapsed);
        edited = report;
    }
    let source = &mut payload["files"][service]["source"];
    *source = json!(source.as_str().unwrap().replacen(
        "'[::model/patient :-> string?]",
        "'[::model/patient :-> number?]",
        1,
    ));
    let (changed, change_us) = transport.check(agent, &mut payload, &[service])?;
    assert_eq!(changed["ok"], false, "{changed}");
    let checks = changed["stats"]["checked_functions"].as_u64().unwrap() as usize;
    assert!(
        (2 + extra_consumers..total_functions).contains(&checks),
        "{changed}"
    );
    assert!(
        changed["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["ok"] == false && f["path"].as_str().unwrap().ends_with("http.clj")),
        "{changed}"
    );
    let mut report = json!({
        "scenario": "clinic: 4 namespaces + 1 declared library contract",
        "transport": transport.name(),
        "extra_externs": extra_externs,
        "extra_extern_files": extra_extern_files,
        "shifted_functions": shifted_functions,
        "extra_consumers": extra_consumers,
        "iterations": iterations, "initial_errors": errors,
        "first_round_trip_us": first_us, "fix_round_trip_us": fix_us,
        "after_fix": fixed["stats"],
        "warm_round_trip": summarize(warm_times),
        "signature_change": {"round_trip_us": change_us, "stats": changed["stats"]},
        "scope": "Release CLI process; Rust JSON encoding, pipes and response decoding. Local fixture, not a production-scale benchmark.",
    });
    let edit = if extra_consumers == 0 {
        "body_edit"
    } else {
        "unused_export_edit"
    };
    report[format!("{edit}_round_trip")] = summarize(edit_times);
    report[edit] = edited["stats"].take();
    if extra_extern_files > 0 {
        let source = &mut payload["externs"][1]["source"];
        *source = json!(
            source
                .as_str()
                .unwrap()
                .replacen(":-> string?", ":-> number?", 1)
        );
        let (updated, elapsed) = match transport {
            ProjectTransport::Snapshot => agent.send(&mut payload)?,
            ProjectTransport::Delta => {
                agent.send(&mut json!({"op": "update", "externs": payload["externs"]}))?
            }
        };
        assert_eq!(updated["stats"]["parsed_files"], 1, "{updated}");
        assert_eq!(updated["stats"]["checked_functions"], 0, "{updated}");
        assert_eq!(
            updated["stats"]["reused_functions"], total_functions,
            "{updated}"
        );
        report["unused_extern_edit"] = json!({"round_trip_us": elapsed, "stats": updated["stats"]});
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

fn synthetic(
    agent: &mut Agent,
    root: &Path,
    binary: &Path,
    iterations: usize,
    functions: usize,
) -> Result<Value> {
    let bad = "(ns demo (:require [clojure.spec.alpha :as s] [clojure.string :as str]))\n\
               (defn label {:t/sig '[(s/nilable string?) :-> string?]} [name] (str/upper-case name))";
    let (report, _) = agent.file("edit.clj", bad)?;
    assert_eq!(report["ok"], false, "{report}");
    assert_eq!(report["complete"], true, "{report}");
    assert_eq!(report["diagnostics"][0]["code"], "PNX2322", "{report}");
    let fixed = bad.replace(
        "(str/upper-case name)",
        "(str/upper-case (or name \"Unknown\"))",
    );
    let (report, _) = agent.file("edit.clj", &fixed)?;
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["stats"]["checked_functions"], 1, "{report}");
    let (report, _) = agent.file("edit.clj", &fixed)?;
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["stats"]["reused_functions"], 1, "{report}");

    let small = fs::read_to_string(root.join("examples/good.clj"))?;
    let (report, small_first) = agent.file("small.clj", &small)?;
    assert_eq!(report["ok"], true, "{report}");
    let mut small_times = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let (report, elapsed) = agent.file("small.clj", &small)?;
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["stats"]["reused_functions"], 4, "{report}");
        small_times.push(elapsed);
    }
    let mut large = String::from("(ns generated)\n");
    for index in 0..functions {
        large.push_str(&format!(
            "(defn f{index} {{:t/sig '[number? :-> number?]}} [x] (+ x 1))\n"
        ));
    }
    let (report, large_first) = agent.file("large.clj", &large)?;
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["stats"]["checked_functions"], functions, "{report}");
    let mut warm_times = Vec::with_capacity(iterations);
    let mut edit_times = Vec::with_capacity(iterations);
    for index in 0..iterations {
        let (report, elapsed) = agent.file("large.clj", &large)?;
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["stats"]["reused_functions"], functions, "{report}");
        warm_times.push(elapsed);
        // A same-width edit in the last body preserves all other source ranges.
        let position = large.rfind("(+ x ").unwrap() + "(+ x ".len();
        large.replace_range(
            position..position + 1,
            if index % 2 == 0 { "2" } else { "1" },
        );
        let (report, elapsed) = agent.file("large.clj", &large)?;
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["stats"]["checked_functions"], 1, "{report}");
        assert_eq!(
            report["stats"]["reused_functions"],
            functions - 1,
            "{report}"
        );
        edit_times.push(elapsed);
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
        "small_file": {"bytes": small.len(), "functions": 4, "first_round_trip_us": small_first,
            "warm_round_trip": summarize(small_times)},
        "generated_file": {"bytes": large.len(), "functions": functions,
            "first_round_trip_us": large_first, "warm_round_trip": summarize(warm_times),
            "single_body_edit_round_trip": summarize(edit_times)},
        "fresh_cli_process": {"iterations": iterations.min(30), "timings": summarize(cold_times)},
        "scope": "Synthetic single-file fixtures. Rust JSON encoding, pipes, full source transfer and response decoding. Fresh CLI includes process startup and file I/O. No JVM or macro expansion.",
    }))
}

fn wide_project(
    root: &Path,
    binary: &Path,
    iterations: usize,
    functions: usize,
    consumers: usize,
) -> Result<Value> {
    const CALLS_PER_CONSUMER: usize = 64;

    let mut provider = String::from("(ns bench.provider)\n");
    for index in 0..functions {
        writeln!(
            provider,
            "(defn f{index} {{:t/sig '[number? :-> number?]}} [n] n)"
        )?;
    }
    let mut files = vec![json!({"path": "provider.clj", "source": provider})];
    for index in 0..consumers {
        let mut consumer = format!(
            "(ns bench.consumer-{index} (:require [bench.provider :as p]))\n(defn run []\n"
        );
        for call in 0..CALLS_PER_CONSUMER {
            let target = (index * CALLS_PER_CONSUMER + call) % functions;
            writeln!(consumer, "  (p/f{target} 1)")?;
        }
        consumer.push_str("  (p/f0))\n");
        files.push(json!({"path": format!("consumer_{index}.clj"), "source": consumer}));
    }
    let mut snapshot = json!({"files": files});
    let transport = ProjectTransport::Delta;
    let check_findings = |report: &Value, expected: usize| {
        let findings = report["files"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|file| file["diagnostics"].as_array().unwrap())
            .filter(|finding| finding["severity"] == "error")
            .collect::<Vec<_>>();
        assert_eq!(findings.len(), expected, "{findings:?}");
        assert!(findings.iter().all(|finding| finding["code"] == "PNX2554"));
        assert_eq!(report["complete"], false);
    };
    let mut cold_times = Vec::new();
    for _ in 0..iterations.min(30) {
        let mut agent = Agent::start(binary, root)?;
        let (report, elapsed) = transport.open(&mut agent, &mut snapshot)?;
        check_findings(&report, consumers);
        assert_eq!(report["stats"]["checked_functions"], functions);
        cold_times.push(elapsed);
    }
    let mut agent = Agent::start(binary, root)?;
    let (report, _) = transport.open(&mut agent, &mut snapshot)?;
    check_findings(&report, consumers);
    let mut warm_times = Vec::with_capacity(iterations);
    let mut edit_times = Vec::with_capacity(iterations);
    let bad = snapshot["files"][1]["source"].as_str().unwrap().to_owned();
    let fixed = bad.replace("(p/f0))", "(p/f0 1))");
    for index in 0..iterations {
        let (report, elapsed) = transport.check(&mut agent, &mut snapshot, &[])?;
        check_findings(&report, consumers - index % 2);
        assert_eq!(report["stats"]["parsed_files"], 0);
        assert_eq!(report["stats"]["reused_functions"], functions);
        warm_times.push(elapsed);

        snapshot["files"][1]["source"] = json!(if index % 2 == 0 { &fixed } else { &bad });
        let (report, elapsed) = transport.check(&mut agent, &mut snapshot, &[1])?;
        check_findings(&report, consumers - (index + 1) % 2);
        assert_eq!(report["stats"]["parsed_files"], 1);
        assert_eq!(report["stats"]["reused_functions"], functions);
        edit_times.push(elapsed);
    }
    Ok(json!({
        "scenario": "Generated shared provider with unannotated consumers",
        "sources": consumers + 1,
        "provider_functions": functions,
        "calls": consumers * (CALLS_PER_CONSUMER + 1),
        "iterations": iterations,
        "cold_round_trip": {"iterations": cold_times.len(), "timings": summarize(cold_times)},
        "warm_round_trip": summarize(warm_times),
        "single_consumer_edit_round_trip": summarize(edit_times),
        "scope": "Release CLI over JSON Lines; full open and delta updates. No disk source I/O, JVM or macro expansion.",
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

fn java_project(
    root: &Path,
    binary: &Path,
    iterations: usize,
    functions: usize,
    workload: JavaWorkload,
) -> Result<Value> {
    let file_count = if matches!(
        workload,
        JavaWorkload::Descriptors
            | JavaWorkload::DescriptorLocals
            | JavaWorkload::DescriptorLoops
            | JavaWorkload::DescriptorBranches
            | JavaWorkload::DescriptorArrays
    ) {
        512
    } else {
        128
    };
    let files = (0..file_count)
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
              JavaWorkload::DescriptorArrays => {
                if index == 0 {
                    source.push_str("(defn edit-call {:t/sig '[:-> int?]} [] (Math/abs (aget (int-array [-5]) 0)))\n");
                }
                for function in (index..functions).step_by(file_count) {
                    let (domain, body) = match function % 5 {
                        0 => ("int?", "(Math/abs (aget (int-array [-5]) 0))"),
                        1 => ("int?", "(Math/abs (alength (int-array [5])))"),
                        2 => ("t/any", "(String/valueOf (aget (char-array [\\a]) 0))"),
                        3 => ("t/any", "(String/valueOf (aget (object-array [\"a\"]) 0))"),
                        _ => ("int?", "(let [values (long-array [-20])] (Math/abs (aget values 0)))"),
                    };
                    writeln!(source, "(defn call-{function} {{:t/sig '[:-> {domain}]}} [] {body})")?;
                }
              }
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
            Ok(json!({"path": format!("calls_{index}.clj"), "source": source}))
        })
        .collect::<Result<Vec<_>>>()?;
    let count = functions + 1;
    let transport = ProjectTransport::Delta;
    let mut snapshot = json!({"files": files});
    let elapsed = |report: &Value| report["stats"]["elapsed_us"].as_u64().unwrap() as f64;
    let diagnostics = |report: &Value| {
        report["files"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|file| file["diagnostics"].as_array().unwrap())
            .count()
    };
    let mut cold = Vec::new();
    for _ in 0..iterations.min(30) {
        let mut agent = Agent::start(binary, root)?;
        let (report, _) = transport.open(&mut agent, &mut snapshot)?;
        assert_eq!(report["stats"]["checked_functions"], count);
        cold.push(elapsed(&report));
    }
    let mut agent = Agent::start(binary, root)?;
    let (report, _) = transport.open(&mut agent, &mut snapshot)?;
    let initial_diagnostics = diagnostics(&report);
    let good = snapshot["files"][0]["source"].as_str().unwrap().to_owned();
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
        let (report, _) = transport.check(&mut agent, &mut snapshot, &[])?;
        assert_eq!(report["stats"]["reused_functions"], count);
        warm.push(elapsed(&report));
        snapshot["files"][0]["source"] = json!(if index % 2 == 0 { &edited } else { &good });
        let (report, _) = transport.check(&mut agent, &mut snapshot, &[0])?;
        assert_eq!(report["stats"]["parsed_files"], 1);
        assert_eq!(report["stats"]["checked_functions"], 1);
        edits.push(elapsed(&report));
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
        "scope": "Release CLI internal check time; bytecode read at first use, no process startup or protocol overhead.",
    }))
}

#[derive(Parser)]
#[command(about = "Measure end-to-end Parenox edit and check scenarios")]
struct Options {
    #[arg(long, default_value = "target/release/parenox")]
    binary: PathBuf,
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
    #[arg(long, value_enum, default_value_t = ProjectTransport::Snapshot)]
    project_transport: ProjectTransport,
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
        project_transport,
    } = Options::parse();
    if iterations == 0 || functions == 0 || wide == Some(0) {
        return Err("Iterations, functions and consumers must be positive".into());
    }
    if extra_extern_files > extra_externs {
        return Err("Extra extern files cannot exceed extra declarations".into());
    }
    if (extra_externs != 0
        || shifted_functions != 0
        || project_transport == ProjectTransport::Delta)
        && project.is_none()
    {
        return Err("Project fixtures and delta transport require --project".into());
    }
    let binary = root.join(binary);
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
    let mut report = if let Some(workload) = java_workload {
        java_project(root, &binary, iterations, functions, workload)?
    } else if let Some(consumers) = wide {
        wide_project(root, &binary, iterations, functions, consumers)?
    } else if let Some(project) = project {
        clinic(
            &mut Agent::start(&binary, root)?,
            root,
            ClinicOptions {
                project: &project,
                iterations,
                extra_externs,
                extra_extern_files,
                shifted_functions,
                extra_consumers,
                transport: project_transport,
            },
        )?
    } else {
        synthetic(
            &mut Agent::start(&binary, root)?,
            root,
            &binary,
            iterations,
            functions,
        )?
    };
    report["platform"] = json!({"os": std::env::consts::OS, "arch": std::env::consts::ARCH});
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
