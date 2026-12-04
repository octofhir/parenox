//! Compare complete body checks on the same snapshots across revisions.
use std::error::Error;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::Parser;
use parenox::reader::{Position, Span};
use parenox::{Diagnostic, ProjectReport, Report, Session, Source};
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
    /// Read the source paths from a Parenox JSON project report.
    #[arg(long, requires_all = ["edit_file", "edit_from", "edit_to"],
          conflicts_with_all = ["pilot_report", "typed_arrays", "contract_edit", "extra_edited_file_functions"])]
    project_report: Option<PathBuf>,
    /// Path of the edited source as written in the project report.
    #[arg(long, requires = "project_report")]
    edit_file: Option<String>,
    /// Text appearing exactly once in the edited source.
    #[arg(long, requires = "project_report")]
    edit_from: Option<String>,
    /// Replace that text for the edited snapshot.
    #[arg(long, requires = "project_report")]
    edit_to: Option<String>,
    /// Preserve annotations in the generated workload (control).
    #[arg(long, conflicts_with = "pilot_report")]
    typed_arrays: bool,
    /// Edit one source contract used from only one of the generated files.
    #[arg(long, conflicts_with_all = ["pilot_report", "typed_arrays"])]
    contract_edit: bool,
    /// Let the other generated namespaces read a separate contract from the same provider.
    #[arg(long, requires = "contract_edit")]
    shared_provider: bool,
    /// Add this many unchanged functions to the file that reads the edited contract.
    #[arg(long, requires = "contract_edit", default_value_t = 0)]
    extra_consumer_functions: usize,
    /// Add this many unchanged bodies to the file with the array edit.
    #[arg(long, conflicts_with_all = ["pilot_report", "typed_arrays", "contract_edit"], default_value_t = 0)]
    extra_edited_file_functions: usize,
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

fn report_sources(report: &Path) -> Result<Sources, Box<dyn Error>> {
    let report: Value = serde_json::from_slice(&fs::read(report)?)?;
    let Some(files) = report["files"].as_array() else {
        return Err("Expected a JSON project report".into());
    };
    let mut sources = Vec::new();
    for file in files {
        let path = file["path"].as_str().ok_or("Missing source path")?;
        sources.push((path.to_owned(), fs::read_to_string(path)?));
    }
    Ok(sources)
}

fn report_edit(sources: &Sources, edit_file: Option<&str>) -> Result<usize, Box<dyn Error>> {
    sources
        .iter()
        .position(|(path, _)| match edit_file {
            Some(edit_file) => path == edit_file,
            None => path.ends_with("/lib/src/clojure_lsp/shared.clj"),
        })
        .ok_or_else(|| {
            format!(
                "{} is missing from the project report",
                edit_file.unwrap_or("clojure-lsp shared.clj")
            )
            .into()
        })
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

const SETTING: &str = "(defn setting {:t/sig '[:-> int?]} [] 7)";

fn with_provider(sources: &mut [(String, String)], shared: bool, extra_consumer_functions: usize) {
    let (_, provider) = &mut sources[0];
    *provider = "(ns calls-0)\n".into();
    if shared || extra_consumer_functions > 0 {
        provider.push_str("(defn stable {:t/sig '[:-> int?]} [] 11)\n");
    }
    writeln!(provider, "{SETTING}").unwrap();

    let consumers = if shared {
        &mut sources[1..]
    } else {
        &mut sources[1..2]
    };
    for (index, (_, source)) in consumers.iter_mut().enumerate() {
        let namespace = format!("calls-{}", index + 1);
        *source = source.replacen(
            &format!("(ns {namespace})"),
            &format!("(ns {namespace} (:require [calls-0 :as p]))"),
            1,
        );
        let accessed = if index == 0 { "setting" } else { "stable" };
        writeln!(source, "(defn read-{accessed} [] (inc (p/{accessed})))").unwrap();
    }
    let source = &mut sources[1].1;
    for index in 0..extra_consumer_functions {
        writeln!(
            source,
            "(defn stable-{index} [] (Math/abs (aget (long-array [(p/stable)]) 0)))"
        )
        .unwrap();
    }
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
        "complete_files": report.files.iter().filter(|file| file.complete).count(),
        "parsed_files": report.stats.parsed_files,
        "reused_parses": report.stats.reused_parses,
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

struct SplitEdit<'a> {
    path: &'a str,
    start: Position,
}

impl SplitEdit<'_> {
    fn is_overflow(&self, finding: &Diagnostic) -> bool {
        finding.code == "PNX2801" && finding.span.start.offset == self.start.offset
    }

    fn overflow_span(&self) -> Span {
        Span {
            start: self.start,
            end: Position::new(
                self.start.offset + OVERFLOW_LIMIT.len(),
                self.start.line(),
                self.start.column() + OVERFLOW_LIMIT.len(),
            ),
        }
    }

    fn shift_span(&self, mut span: Span) -> Span {
        let growth = OVERFLOW_LIMIT.len() - 1;
        for point in [&mut span.start, &mut span.end] {
            if point.offset > self.start.offset {
                let column_growth = if point.line() == self.start.line() {
                    growth
                } else {
                    0
                };
                *point = Position::new(
                    point.offset + growth,
                    point.line(),
                    point.column() + column_growth,
                );
            }
        }
        span
    }

    fn comparable_finding(&self, finding: &Diagnostic, shift: bool) -> Diagnostic {
        let mut finding = finding.clone();
        // Occurrence IDs are valid within a snapshot. Checkpoints still compare them.
        finding.id = None;
        if shift {
            finding.span = self.shift_span(finding.span);
            for suggestion in &mut finding.suggestions {
                suggestion.span = self.shift_span(suggestion.span);
            }
        }
        finding
    }

    fn comparable_findings(&self, file: &Report, shift: bool) -> Value {
        let diagnostics: Vec<_> = file
            .diagnostics
            .iter()
            .filter(|finding| shift || !self.is_overflow(finding))
            .map(|finding| self.comparable_finding(finding, shift))
            .collect();
        let suppressed: Vec<_> = file
            .suppressed
            .iter()
            .map(|entry| {
                let directive = if shift && entry.config_path.is_none() {
                    self.shift_span(entry.directive)
                } else {
                    entry.directive
                };
                (
                    self.comparable_finding(&entry.diagnostic, shift),
                    &entry.reason,
                    directive,
                    &entry.config_path,
                )
            })
            .collect();
        json!([diagnostics, suppressed])
    }

    fn assert_only_overflow_changed(
        &self,
        (original, original_snapshot): (&ProjectReport, &Value),
        (overflow, overflow_snapshot): (&ProjectReport, &Value),
    ) {
        assert_eq!(original.complete, overflow.complete);
        assert!(!overflow.ok);
        assert_same_file_coverage(original, overflow);
        for (index, (before, after)) in original.files.iter().zip(&overflow.files).enumerate() {
            if before.path == self.path {
                assert_eq!(before.complete, after.complete);
                assert_ne!(before.source_hash, after.source_hash);
                assert!(!after.ok);
                assert_eq!(
                    self.comparable_findings(before, true),
                    self.comparable_findings(after, false),
                    "Unexpected finding delta in {}",
                    self.path
                );
            } else {
                assert!(
                    original_snapshot["files"][index] == overflow_snapshot["files"][index],
                    "Unrelated report changed: {}",
                    before.path
                );
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct SoakChecks {
    files: usize,
    covered: usize,
    errors: usize,
    range_errors: usize,
    new_split_errors: usize,
}

fn soak_checks(report: &ProjectReport, edit: &SplitEdit<'_>) -> SoakChecks {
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
                if file.path == edit.path && edit.is_overflow(finding) {
                    assert_eq!(finding.span, edit.overflow_span());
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

fn assert_same_file_coverage(expected: &ProjectReport, actual: &ProjectReport) {
    assert_eq!(expected.files.len(), actual.files.len());
    for (before, after) in expected.files.iter().zip(&actual.files) {
        assert_eq!(before.path, after.path);
        assert_eq!(
            before.stats.checked_functions + before.stats.reused_functions,
            after.stats.checked_functions + after.stats.reused_functions,
            "Coverage changed in {}",
            before.path
        );
    }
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
    let prefix = &source[..offset];
    let split_edit = SplitEdit {
        path,
        start: Position::new(
            offset,
            prefix.lines().count(),
            prefix.lines().last().unwrap().chars().count() + 1,
        ),
    };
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
        soak_checks(&overflow, &split_edit),
        soak_checks(&original, &split_edit),
    ];
    assert_eq!(expected[0].new_split_errors, 1, "{:?}", expected[0]);
    assert_eq!(expected[1].new_split_errors, 0, "{:?}", expected[1]);
    assert_eq!(expected[0].files, expected[1].files);
    assert_eq!(expected[0].covered, expected[1].covered);
    assert_eq!(expected[0].range_errors, expected[1].range_errors + 1);
    assert_eq!(expected[0].errors, expected[1].errors + 1);

    let references = [stable_report(&overflow), stable_report(&original)];
    split_edit
        .assert_only_overflow_changed((&original, &references[1]), (&overflow, &references[0]));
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
        assert_same_file_coverage(&original, &report);
        assert_eq!(
            soak_checks(&report, &split_edit),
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
    let (mut sources, index) = match options
        .pilot_report
        .as_ref()
        .or(options.project_report.as_ref())
    {
        Some(report) => {
            let sources = report_sources(report)?;
            let edit = report_edit(&sources, options.edit_file.as_deref())?;
            (sources, edit)
        }
        None => (generated(options.typed_arrays), 0),
    };
    if options.contract_edit {
        with_provider(
            &mut sources,
            options.shared_provider,
            options.extra_consumer_functions,
        );
    }
    for function in 0..options.extra_edited_file_functions {
        writeln!(
            sources[index].1,
            "(defn unchanged-{function} [] (Math/abs (aget (int-array [-12]) 0)))"
        )?;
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
    let edited = if let (Some(from), Some(to)) = (&options.edit_from, &options.edit_to) {
        if from.is_empty() || before.matches(from).count() != 1 || from == to {
            return Err("--edit-from must appear exactly once and differ from --edit-to".into());
        }
        before.replacen(from, to, 1)
    } else if is_pilot {
        before.replacen("\".cljd\"", "\".cljx\"", 1)
    } else if options.contract_edit {
        before.replacen(
            SETTING,
            "(defn setting {:t/sig '[:-> string?]} [] \"changed\")",
            1,
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soak_preserves_coverage_and_unrelated_findings_when_offsets_move() {
        let input = [
            Source {
                path: "pilot/lib/src/clojure_lsp/feature/rename.clj",
                source: r#"(ns pilot.rename (:require [clojure.string :as string]))
(defn ident-split [ident-conformed]
  (string/split ident-conformed #"/" 2)) (defn same-line [] (inc "same line"))
(defn other [] (inc "following line"))
"#,
            },
            Source {
                path: "pilot/lib/src/clojure_lsp/other.clj",
                source: "(ns pilot.other) (defn other [x] (inc x))",
            },
        ];
        soak(&input, 6, 2).unwrap();
    }
}
