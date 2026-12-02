//! Compare complete body checks on the same snapshots across revisions.
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use clap::Parser;
use parenox::{ProjectReport, Session, Source};
use serde_json::{Value, json};

#[path = "support/java_arrays.rs"]
mod java_arrays;

type Sources = Vec<(String, String)>;

#[derive(Parser)]
struct Options {
    /// JSON from the CLI check of the pinned clojure-lsp project.
    /// Without it, use the generated 512-file Java array workload.
    #[arg(long)]
    pilot_report: Option<PathBuf>,
    /// Preserve annotations in the generated workload (control).
    #[arg(long, conflicts_with = "pilot_report")]
    typed_arrays: bool,
    /// Edit one source contract used from only one of the generated files.
    #[arg(long, conflicts_with_all = ["pilot_report", "typed_arrays"])]
    contract_edit: bool,
    /// Alternate a real split limit edit and its restoration in one Session.
    #[arg(long, requires = "pilot_report", conflicts_with = "reports")]
    soak: bool,
    /// Compare complete reports every N edit pairs in soak mode (default: 250).
    #[arg(long, requires = "soak")]
    checkpoint_every: Option<usize>,
    /// Number of samples per phase, or number of single edits in soak mode.
    #[arg(long, default_value_t = 12)]
    iterations: usize,
    /// Write diagnostic and coverage snapshots for an exact comparison.
    #[arg(long)]
    reports: Option<PathBuf>,
}

fn pilot(report: PathBuf) -> Result<(Sources, usize), Box<dyn Error>> {
    let report: Value = serde_json::from_slice(&fs::read(report)?)?;
    let Some(files) = report["files"].as_array() else {
        return Err("The pilot report must be a JSON project report".into());
    };
    let mut sources = Vec::new();
    for file in files {
        let path = file["path"].as_str().ok_or("Missing source path")?;
        sources.push((path.to_owned(), fs::read_to_string(path)?));
    }
    let edit = sources
        .iter()
        .position(|(path, _)| path.ends_with("/lib/src/clojure_lsp/shared.clj"))
        .ok_or("Missing clojure-lsp shared.clj")?;
    Ok((sources, edit))
}

const FUNCTIONS: usize = 16384;

fn generated(typed: bool) -> Sources {
    (0..java_arrays::FILE_COUNT)
        .map(|index| {
            let mut source = format!("(ns calls-{index})\n");
            java_arrays::write_functions(&mut source, index, FUNCTIONS, typed);
            (format!("calls_{index}.clj"), source)
        })
        .collect()
}

fn with_provider(sources: &mut [(String, String)]) {
    let (_, provider) = &mut sources[0];
    *provider = "(ns calls-0)\n(defn setting {:t/sig '[:-> int?]} [] 7)\n".into();
    let (_, consumer) = &mut sources[1];
    *consumer = consumer.replacen("(ns calls-1)", "(ns calls-1 (:require [calls-0 :as p]))", 1);
    consumer.push_str("(defn read-setting [] (inc (p/setting)))\n");
}

fn stable_report(report: &ProjectReport) -> Value {
    let mut value = serde_json::to_value(report).unwrap();
    let stable_stats = |stats: &mut Value| {
        let covered = stats["checked_functions"].as_u64().unwrap()
            + stats["reused_functions"].as_u64().unwrap();
        *stats = json!({"covered_functions": covered});
    };
    stable_stats(&mut value["stats"]);
    for file in value["files"].as_array_mut().unwrap() {
        stable_stats(&mut file["stats"]);
    }
    value
}

fn describe(report: &ProjectReport) -> Value {
    json!({
        "checked": report.stats.checked_functions,
        "reused": report.stats.reused_functions,
        "files": report.files.len(),
        "diagnostics": report.files.iter().map(|file| file.diagnostics.len()).sum::<usize>(),
    })
}

fn timings(samples: &mut [u64]) -> Value {
    samples.sort_unstable();
    let n = samples.len();
    json!({"p50_us": (samples[(n - 1) / 2] + samples[n / 2]) / 2, "p95_us": samples[(n * 95).div_ceil(100) - 1]})
}

const SPLIT_EXPR: &str = r#"(string/split ident-conformed #"/" 2)"#;
const OVERFLOW_LIMIT: &str = "2147483648";

#[derive(Debug, PartialEq, Eq)]
struct SoakChecks {
    files: usize,
    covered: usize,
    errors: usize,
    range_errors: usize,
    new_split_errors: usize,
}

fn soak_checks(report: &ProjectReport, path: &str, offset: usize) -> SoakChecks {
    let mut checks = SoakChecks {
        files: report.files.len(),
        covered: report.stats.checked_functions + report.stats.reused_functions,
        errors: 0,
        range_errors: 0,
        new_split_errors: 0,
    };
    for file in &report.files {
        for finding in &file.diagnostics {
            checks.errors += usize::from(finding.severity == "error");
            if finding.code == "PNX2801" {
                checks.range_errors += 1;
                if file.path == path && finding.span.start.offset == offset {
                    assert_eq!(finding.span.end.offset, offset + OVERFLOW_LIMIT.len());
                    assert_eq!(finding.severity, "error");
                    assert_eq!(
                        finding.contract.as_ref().map(|origin| origin.name.as_str()),
                        Some("clojure.string/split")
                    );
                    checks.new_split_errors += 1;
                }
            }
        }
    }
    checks
}

#[derive(Default)]
struct SoakPhase {
    micros: Vec<u64>,
    checked: Vec<usize>,
}

impl SoakPhase {
    fn record(&mut self, report: &ProjectReport) {
        self.micros.push(report.stats.elapsed_us);
        self.checked.push(report.stats.checked_functions);
    }

    fn summary(&mut self, checks: &SoakChecks) -> Value {
        let min = self.checked.iter().min().unwrap();
        let max = self.checked.iter().max().unwrap();
        json!({
            "samples": self.micros.len(),
            "timings": timings(&mut self.micros),
            "checked_range": [min, max],
            "reused_range": [checks.covered - max, checks.covered - min],
            "errors": checks.errors,
            "split_overflow_at_edit": checks.new_split_errors,
        })
    }
}

fn soak(
    input: &[Source<'_>],
    iterations: usize,
    checkpoint_every: usize,
) -> Result<(), Box<dyn Error>> {
    if iterations < 2 || checkpoint_every == 0 {
        return Err(
            "Soak requires at least two iterations and a positive checkpoint cadence".into(),
        );
    }
    let index = input
        .iter()
        .position(|file| {
            file.path
                .ends_with("/lib/src/clojure_lsp/feature/rename.clj")
        })
        .ok_or("Missing clojure-lsp feature/rename.clj")?;
    let Source { path, source } = input[index];
    let mut sites = source.match_indices(SPLIT_EXPR);
    let (call, _) = sites
        .next()
        .filter(|_| sites.next().is_none())
        .ok_or("Expected one stock split call in clojure-lsp feature/rename.clj")?;
    let offset = call + SPLIT_EXPR.len() - "2)".len();
    let mut edited = source.to_owned();
    edited.replace_range(offset..offset + 1, OVERFLOW_LIMIT);
    let mut changed = input.to_vec();
    changed[index].source = &edited;
    let snapshots = [changed.as_slice(), input];

    let start = Instant::now();
    let mut session = Session::default().with_unannotated_bodies(true);
    // The first check is both the fresh original and the seed for the live session.
    let original = session.check_project(input, None);
    let overflow = Session::default()
        .with_unannotated_bodies(true)
        .check_project(&changed, None);
    let expected = [
        soak_checks(&overflow, path, offset),
        soak_checks(&original, path, offset),
    ];
    assert_eq!(expected[0].new_split_errors, 1, "{:?}", expected[0]);
    assert_eq!(expected[1].new_split_errors, 0, "{:?}", expected[1]);
    assert_eq!(expected[0].files, expected[1].files);
    assert_eq!(expected[0].covered, expected[1].covered);
    assert_eq!(expected[0].range_errors, expected[1].range_errors + 1);
    assert_eq!(expected[0].errors, expected[1].errors + 1);

    let references = [stable_report(&overflow), stable_report(&original)];
    let cold_us = json!({
        "original": original.stats.elapsed_us,
        "overflow": overflow.stats.elapsed_us,
    });
    let mut phases: [SoakPhase; 2] = Default::default();
    let mut checkpoints = 0;
    for step in 0..iterations {
        let phase = step % 2;
        let report = session.check_project(snapshots[phase], None);
        phases[phase].record(&report);
        assert_eq!(
            soak_checks(&report, path, offset),
            expected[phase],
            "Soak checks changed at edit {}",
            step + 1
        );
        if (step / 2).is_multiple_of(checkpoint_every) || iterations - step <= 2 {
            assert!(
                stable_report(&report) == references[phase],
                "Soak report differs from the fresh snapshot at edit {}",
                step + 1
            );
            checkpoints += 1;
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "edits": iterations,
            "checkpoint_reports": checkpoints,
            "checkpoint_every_pairs": checkpoint_every,
            "files": expected[1].files,
            "covered_functions": expected[1].covered,
            "cold_us": cold_us,
            "overflow": phases[0].summary(&expected[0]),
            "restore": phases[1].summary(&expected[1]),
            "wall_us": start.elapsed().as_micros() as u64,
        }))?
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = Options::parse();
    assert!(options.iterations > 0);
    let is_pilot = options.pilot_report.is_some();
    let (mut sources, index) = match options.pilot_report {
        Some(report) => pilot(report)?,
        None => (generated(options.typed_arrays), 0),
    };
    if options.contract_edit {
        with_provider(&mut sources);
    }
    let input: Vec<_> = sources
        .iter()
        .map(|(path, source)| Source { path, source })
        .collect();
    if options.soak {
        return soak(
            &input,
            options.iterations,
            options.checkpoint_every.unwrap_or(250),
        );
    }
    // Apply edits in memory; neither case writes to the checkout.
    let before = &sources[index].1;
    let edited = if is_pilot {
        before.replacen("\".cljd\"", "\".cljx\"", 1)
    } else if options.contract_edit {
        "(ns calls-0)\n(defn setting {:t/sig '[:-> string?]} [] \"changed\")\n".into()
    } else {
        before.replacen("[-5]", "[-7]", 1)
    };
    assert_ne!(*before, edited);
    let mut changed = input.clone();
    changed[index].source = &edited;
    let mut cold = Vec::new();
    let mut warm = Vec::new();
    let mut edits = Vec::new();
    let mut stats = Value::Null;
    let mut original = Value::Null;
    let mut modified = Value::Null;
    for iteration in 0..options.iterations {
        let mut session = Session::default().with_unannotated_bodies(true);
        let fresh = session.check_project(&input, None);
        cold.push(fresh.stats.elapsed_us);
        let again = session.check_project(&input, None);
        warm.push(again.stats.elapsed_us);
        let after = session.check_project(&changed, None);
        edits.push(after.stats.elapsed_us);
        if iteration == 0 {
            stats = json!({"cold": describe(&fresh), "warm": describe(&again), "edit": describe(&after)});
            original = stable_report(&fresh);
            assert!(original == stable_report(&again), "Warm results changed");
            modified = stable_report(&after);
            assert!(
                modified
                    == stable_report(
                        &Session::default()
                            .with_unannotated_bodies(true)
                            .check_project(&changed, None)
                    ),
                "Edit results differ from a fresh check"
            );
        }
    }
    if let Some(output) = options.reports {
        fs::write(
            output,
            serde_json::to_vec(&json!({"original": original, "edited": modified}))?,
        )?;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "cold": timings(&mut cold), "warm": timings(&mut warm), "edit": timings(&mut edits),
            "stats": stats,
            "scope": "Release Session, unannotated bodies enabled; disk and serialization excluded."
        }))?
    );
    Ok(())
}
