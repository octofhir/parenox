//! Measure a long-lived session as files enter and leave a project snapshot.
use std::fmt::Write;

use clap::Parser;
use parenox::{Session, Source};
use serde_json::json;

#[derive(Parser)]
struct Options {
    /// Number of distinct temporary source files to check in sequence.
    #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u32).range(1..))]
    iterations: u32,
    /// Number of checked functions in each temporary source file.
    #[arg(long, default_value_t = 40, value_parser = clap::value_parser!(u32).range(1..))]
    functions: u32,
}

fn main() {
    let options = Options::parse();
    let stable = Source {
        path: "active/core.clj",
        source: "(ns active.core) (defn value {:t/sig '[:-> int?]} [] 7)",
    };
    let mut body = String::new();
    for index in 0..options.functions {
        writeln!(
            body,
            "(defn value-{index} {{:t/sig '[:-> int?]}} [] (inc (core/value)))"
        )
        .unwrap();
    }

    let mut session = Session::default();
    let initial = session.check_project(&[stable], None);
    assert!(initial.ok && initial.complete, "{initial:#?}");
    let mut samples = Vec::with_capacity(options.iterations as usize);
    for index in 0..options.iterations {
        let path = format!("scratch/file_{index}.clj");
        let source = format!("(ns scratch.file-{index} (:require [active.core :as core]))\n{body}");
        let scratch = Source {
            path: &path,
            source: &source,
        };
        let report = session.check_project(&[stable, scratch], None);
        assert!(report.ok && report.complete, "{report:#?}");
        assert_eq!(report.stats.checked_functions, options.functions as usize);
        assert_eq!(report.stats.reused_functions, 1);
        samples.push(report.stats.elapsed_us);
    }

    samples.sort_unstable();
    let n = samples.len();
    let results = json!({
        "iterations": options.iterations,
        "functions_per_temporary_file": options.functions,
        "files_per_snapshot": 2,
        "checked_functions": options.functions,
        "reused_functions": 1,
        "check_us": {
            "p50": u64::midpoint(samples[(n - 1) / 2], samples[n / 2]),
            "p95": samples[(n * 95).div_ceil(100) - 1],
        },
    });
    println!("{results:#}");
}
