//! Compare two Parenox CLI builds on the same pinned Clojure projects.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const CLOJURE_LSP: &str = "1e93ac58bede574786c5cc75b0fd3a51bc224f7a";
const MALLI: &str = "91d3c1bb81288d5b2e3d260fd9847da3b74c631c";

#[derive(Parser)]
struct Options {
    /// Path to the baseline Parenox executable.
    before: PathBuf,
    /// Path to the candidate Parenox executable.
    after: PathBuf,
    /// Clean Clojure LSP checkout at 1e93ac5.
    #[arg(long, default_value = "playground/clojure-lsp")]
    clojure_lsp: PathBuf,
    /// Clean Malli checkout at 91d3c1b.
    #[arg(long)]
    malli: PathBuf,
    /// Fresh processes to measure per build and project after one warm-up pair.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..))]
    iterations: u32,
    /// Check unannotated function bodies with both builds.
    #[arg(long)]
    check_unannotated: bool,
}

#[derive(Deserialize)]
struct ProjectReport {
    version: u32,
    ok: bool,
    complete: bool,
    files: Vec<FileReport>,
    stats: Stats,
}

#[derive(Deserialize)]
struct FileReport {
    path: String,
    #[serde(flatten)]
    state: FileState,
    diagnostics: Vec<Value>,
    #[serde(default)]
    suppressed: Vec<Value>,
}

#[derive(Deserialize)]
struct Stats {
    elapsed_us: u64,
    checked_functions: usize,
    reused_functions: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct FileState {
    ok: bool,
    complete: bool,
}

#[derive(Debug, PartialEq)]
struct File {
    state: FileState,
    findings: Findings,
}

// Key by canonical JSON, preserving diagnostic payloads and duplicate occurrences.
type Findings = BTreeMap<String, (Value, usize)>;

fn findings(diagnostics: Vec<Value>, suppressed: Vec<Value>) -> Result<Findings> {
    let without_id = |mut diagnostic: Value| -> Result<Value> {
        diagnostic
            .as_object_mut()
            .ok_or("Expected diagnostic object")?
            .remove("id");
        Ok(diagnostic)
    };
    let mut entries = Findings::new();
    let mut record = |finding: Value| {
        entries.entry(finding.to_string()).or_insert((finding, 0)).1 += 1;
    };
    for diagnostic in diagnostics {
        record(json!({"diagnostic": without_id(diagnostic)?}));
    }
    for mut finding in suppressed {
        let diagnostic = finding
            .as_object_mut()
            .and_then(|entry| entry.get_mut("diagnostic"))
            .ok_or("Expected suppressed diagnostic")?;
        *diagnostic = without_id(diagnostic.take())?;
        record(json!({"suppressed": finding}));
    }
    Ok(entries)
}

#[derive(Debug, PartialEq, Serialize)]
struct Summary {
    ok: bool,
    complete: bool,
    files: usize,
    incomplete_files: usize,
    diagnostics: usize,
    suppressed: usize,
    covered_functions: usize,
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    summary: Summary,
    files: BTreeMap<String, File>,
}

impl ProjectReport {
    fn snapshot(self, root: &Path) -> Result<Snapshot> {
        if self.version != 1 || self.files.is_empty() {
            return Err("Expected a nonempty version 1 project report".into());
        }
        let mut summary = Summary {
            ok: self.ok,
            complete: self.complete,
            files: self.files.len(),
            incomplete_files: 0,
            diagnostics: 0,
            suppressed: 0,
            covered_functions: self.stats.checked_functions + self.stats.reused_functions,
        };
        let mut files = BTreeMap::new();
        for file in self.files {
            summary.incomplete_files += usize::from(!file.state.complete);
            summary.diagnostics += file.diagnostics.len();
            summary.suppressed += file.suppressed.len();
            let path = Path::new(&file.path);
            let path = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
            let previous = files.insert(
                path.to_string(),
                File {
                    state: file.state,
                    findings: findings(file.diagnostics, file.suppressed)?,
                },
            );
            if previous.is_some() {
                return Err(format!("Duplicate report path {path}").into());
            }
        }
        Ok(Snapshot { summary, files })
    }
}

#[derive(Debug, PartialEq, Serialize)]
struct FindingChange<'a> {
    path: &'a str,
    finding: &'a Value,
    count: usize,
}

fn findings_only_in<'a>(
    path: &'a str,
    from: &'a Findings,
    other: Option<&Findings>,
) -> impl Iterator<Item = FindingChange<'a>> {
    from.iter().filter_map(move |(key, (finding, count))| {
        let shared = other
            .and_then(|findings| findings.get(key))
            .map_or(0, |entry| entry.1);
        (*count > shared).then(|| FindingChange {
            path,
            finding,
            count: *count - shared,
        })
    })
}

#[derive(Debug, PartialEq, Serialize)]
struct FileChange<'a> {
    path: &'a str,
    before: Option<FileState>,
    after: Option<FileState>,
}

#[derive(Default, Serialize)]
struct Changes<'a> {
    files: Vec<FileChange<'a>>,
    added: Vec<FindingChange<'a>>,
    removed: Vec<FindingChange<'a>>,
}

fn compare<'a>(before: &'a Snapshot, after: &'a Snapshot) -> Changes<'a> {
    let mut changes = Changes::default();
    let paths: BTreeSet<_> = before.files.keys().chain(after.files.keys()).collect();
    for path in paths {
        let old_file = before.files.get(path);
        let new_file = after.files.get(path);
        let old_state = old_file.map(|file| file.state);
        let new_state = new_file.map(|file| file.state);
        if old_state != new_state {
            changes.files.push(FileChange {
                path,
                before: old_state,
                after: new_state,
            });
        }
        if let Some(file) = old_file {
            changes.removed.extend(findings_only_in(
                path,
                &file.findings,
                new_file.map(|file| &file.findings),
            ));
        }
        if let Some(file) = new_file {
            changes.added.extend(findings_only_in(
                path,
                &file.findings,
                old_file.map(|file| &file.findings),
            ));
        }
    }
    changes
}

#[derive(Default)]
struct Samples {
    wall_us: Vec<u128>,
    analysis_us: Vec<u128>,
}

fn percentiles(samples: &mut [u128]) -> Value {
    samples.sort_unstable();
    let n = samples.len();
    json!({"p50": u128::midpoint(samples[(n - 1) / 2], samples[n / 2]), "p95": samples[(n * 95).div_ceil(100) - 1]})
}

impl Samples {
    fn timings(&mut self) -> Value {
        json!({"wall_us": percentiles(&mut self.wall_us), "analysis_us": percentiles(&mut self.analysis_us)})
    }
}

fn run_check(binary: &Path, root: &Path, check_unannotated: bool) -> Result<(Snapshot, u128, u64)> {
    let start = Instant::now();
    let mut command = Command::new(binary);
    command.current_dir(root).args([
        "check",
        "--deps",
        "deps.edn",
        "--alias",
        "test",
        "--allow-incomplete",
        "--format",
        "json",
    ]);
    if check_unannotated {
        command.arg("--check-unannotated");
    }
    let output = command.output()?;
    let wall_us = start.elapsed().as_micros();
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(format!(
            "{} exited with {}: {}",
            binary.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    let report: ProjectReport = serde_json::from_slice(&output.stdout).map_err(|error| {
        format!(
            "{} did not return a project report in {}: {error}",
            binary.display(),
            root.display()
        )
    })?;
    if output.status.success() != report.ok {
        return Err(format!(
            "{} returned a status inconsistent with its report",
            binary.display()
        )
        .into());
    }
    let analysis_us = report.stats.elapsed_us;
    Ok((report.snapshot(root)?, wall_us, analysis_us))
}

fn check_pinned(root: &Path, revision: &str) -> Result<()> {
    let git = |args: &[&str]| -> Result<String> {
        let output = Command::new("git")
            .current_dir(root)
            .args(args)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "{}: {}",
                root.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        Ok(String::from_utf8(output.stdout)?)
    };
    if !root.join("deps.edn").is_file() || git(&["rev-parse", "HEAD"])?.trim() != revision {
        return Err(format!(
            "{} must be the pilot checkout at {revision}",
            root.display()
        )
        .into());
    }
    if !git(&[
        "status",
        "--porcelain",
        "--untracked-files=all",
        "--ignored=matching",
        "--",
        ".",
    ])?
    .is_empty()
    {
        return Err(format!(
            "{} has local or untracked files; use a clean pilot checkout",
            root.display()
        )
        .into());
    }
    Ok(())
}

fn compare_project(
    root: &Path,
    revision: &str,
    binaries: [&Path; 2],
    options: &Options,
) -> Result<Value> {
    let root = root.canonicalize()?;
    check_pinned(&root, revision)?;
    let (before, _, _) = run_check(binaries[0], &root, options.check_unannotated)?;
    let (after, _, _) = run_check(binaries[1], &root, options.check_unannotated)?;
    let mut samples = [Samples::default(), Samples::default()];
    for iteration in 0..options.iterations {
        let first = (iteration % 2) as usize;
        for index in [first, 1 - first] {
            let (snapshot, wall_us, analysis_us) =
                run_check(binaries[index], &root, options.check_unannotated)?;
            if &snapshot != [&before, &after][index] {
                return Err(format!(
                    "{} returned inconsistent results across runs in {}",
                    binaries[index].display(),
                    root.display()
                )
                .into());
            }
            samples[index].wall_us.push(wall_us);
            samples[index].analysis_us.push(analysis_us.into());
        }
    }
    check_pinned(&root, revision)?;
    Ok(json!({
        "revision": revision,
        "before": {"summary": before.summary, "timing": samples[0].timings()},
        "after": {"summary": after.summary, "timing": samples[1].timings()},
        "changes": compare(&before, &after),
    }))
}

fn main() -> Result<()> {
    let options = Options::parse();
    let before = options.before.canonicalize()?;
    let after = options.after.canonicalize()?;
    let binaries = [before.as_path(), after.as_path()];
    let clojure_lsp = compare_project(&options.clojure_lsp, CLOJURE_LSP, binaries, &options)?;
    let malli = compare_project(&options.malli, MALLI, binaries, &options)?;
    let result = json!({
        "before": before,
        "after": after,
        "iterations": options.iterations,
        "check_unannotated": options.check_unannotated,
        "projects": {"clojure-lsp": clojure_lsp, "malli": malli},
    });
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(diagnostics: Vec<Value>, suppressed: Vec<Value>, complete: bool) -> Snapshot {
        let report: ProjectReport = serde_json::from_value(json!({
            "version": 1,
            "ok": true,
            "complete": complete,
            "stats": {"elapsed_us": 50, "checked_functions": 2, "reused_functions": 0},
            "files": [{
                "path": "/pilot/src/example.clj",
                "ok": true,
                "complete": complete,
                "diagnostics": diagnostics,
                "suppressed": suppressed,
            }],
        }))
        .unwrap();
        report.snapshot(Path::new("/pilot")).unwrap()
    }

    fn diagnostic(id: &str, offset: usize) -> Value {
        json!({"id": id, "code": "PNX9002", "severity": "warning", "message": "Analysis gap", "span": {"start": {"offset": offset}, "end": {"offset": offset + 1}}})
    }

    #[test]
    fn compares_occurrences_without_diagnostic_ids_or_order() {
        let before = snapshot(
            vec![
                diagnostic("a", 10),
                diagnostic("b", 20),
                diagnostic("c", 10),
            ],
            vec![],
            false,
        );
        let after = snapshot(
            vec![diagnostic("d", 20), diagnostic("e", 10)],
            vec![],
            false,
        );
        let changes = compare(&before, &after);

        assert!(changes.files.is_empty());
        assert!(changes.added.is_empty());
        let [removed] = changes.removed.as_slice() else {
            panic!("expected one removal")
        };
        assert_eq!(removed.path, "src/example.clj");
        assert_eq!(removed.count, 1);
        assert_eq!(removed.finding["diagnostic"]["span"]["start"]["offset"], 10);
    }

    #[test]
    fn reports_suppressions_coverage_and_silent_file_removal() {
        let finding = json!({"diagnostic": diagnostic("a", 10), "reason": "fixture"});
        let mut before = snapshot(vec![], vec![finding], false);
        before.files.insert(
            "src/quiet.clj".into(),
            File {
                state: FileState {
                    ok: true,
                    complete: true,
                },
                findings: Findings::new(),
            },
        );
        let after = snapshot(vec![], vec![], true);
        let changes = compare(&before, &after);

        assert_eq!(changes.files.len(), 2);
        assert_eq!(
            changes.files[0].after.map(|state| state.complete),
            Some(true)
        );
        assert_eq!(changes.files[1].path, "src/quiet.clj");
        assert_eq!(changes.files[1].after, None);
        assert_eq!(
            changes.removed[0].finding["suppressed"]["reason"],
            "fixture"
        );
        assert!(
            changes.removed[0].finding["suppressed"]["diagnostic"]
                .get("id")
                .is_none()
        );
    }
}
